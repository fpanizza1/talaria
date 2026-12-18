//! The connection to a remote Hermes backend: the gateway's Webapp (`hermes webapp`), or the
//! deprecated `hermes serve` / `hermes dashboard`, which speak the same protocol.
//!
//! One background thread owns the WebSocket to `/api/ws` (JSON-RPC 2.0). It forwards every
//! inbound frame to the UI thread untouched and writes whatever the UI queues. It reconnects
//! with backoff until told to stop. All protocol meaning lives in `hermes.rs`.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

/// How the client proves itself to the backend.
#[derive(Clone, Debug, PartialEq)]
pub enum Auth {
    /// The deployment session token (`HERMES_DASHBOARD_SESSION_TOKEN`), sent as `?token=`.
    Token(String),
    /// The built-in username/password provider: sign in once, then mint a one-use ticket
    /// for every socket.
    Password { username: String, password: String },
}

#[derive(Clone, Debug)]
pub struct Target {
    /// Base URL, e.g. `http://homelab.lan:9120` (a reverse-proxy path prefix is fine).
    pub base: String,
    pub auth: Auth,
    /// A Cloudflare Access service token, when the backend sits behind Access.
    pub access: Option<Access>,
}

/// A Cloudflare Access service token (Zero Trust › Access › Service auth): sent as the
/// `CF-Access-Client-Id` / `CF-Access-Client-Secret` headers on every request and the socket
/// upgrade, it passes Access without the browser sign-in an app can't do.
#[derive(Clone, Debug, PartialEq)]
pub struct Access {
    pub id: String,
    pub secret: String,
}

/// Adds the Access service token's headers to a request.
fn with_access<B>(req: ureq::RequestBuilder<B>, access: Option<&Access>) -> ureq::RequestBuilder<B> {
    match access {
        Some(a) => req.header("CF-Access-Client-Id", &a.id).header("CF-Access-Client-Secret", &a.secret),
        None => req,
    }
}

/// The response headers that show who answered.
struct Answer<'a> {
    www_authenticate: Option<&'a str>,
    location: Option<&'a str>,
    /// `Cf-Access-Domain`: set on Access's own answers.
    access_domain: bool,
    html: bool,
}

/// Whether a response is Cloudflare Access turning the request away, and what to tell the user.
/// Without a token it redirects to its sign-in page (and says so in `WWW-Authenticate`); with one
/// it doesn't accept, it answers 401 with its own HTML error page (where Hermes answers JSON).
fn access_refusal(status: u16, a: &Answer, has_token: bool) -> Option<String> {
    let by_access = a.www_authenticate.is_some_and(|v| v.starts_with("Cloudflare-Access"))
        || a.location.is_some_and(|l| l.contains(".cloudflareaccess.com/"))
        || (a.access_domain && a.html);
    if !by_access || (200..300).contains(&status) {
        return None;
    }
    Some(if has_token {
        "Cloudflare Access refused the service token: check its client ID and secret, and that the application has a Service Auth policy that includes it".into()
    } else {
        "blocked by Cloudflare Access: add a service token under Cloudflare Access in Connection".into()
    })
}

/// The refusal for a ureq response, if Access refused it.
fn refused(resp: &ureq::http::Response<ureq::Body>, access: Option<&Access>) -> Option<String> {
    let h = |n| resp.headers().get(n).and_then(|v: &ureq::http::HeaderValue| v.to_str().ok());
    let answer = Answer {
        www_authenticate: h("www-authenticate"),
        location: h("location"),
        access_domain: h("cf-access-domain").is_some(),
        html: h("content-type").is_some_and(|t| t.starts_with("text/html")),
    };
    access_refusal(resp.status().as_u16(), &answer, access.is_some())
}

/// Metadata returned after streaming a file download to disk.
#[derive(Clone, Debug)]
pub struct DownloadMeta {
    pub filename: String,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub mime: String,
    pub bytes: u64,
}

/// What the network thread tells the UI.
pub enum Inbound {
    Connecting { attempt: u32 },
    Connected,
    Frame(Value),
    /// The socket dropped; `retry_in` is `None` when the thread will not retry.
    Disconnected { reason: String, retry_in: Option<Duration> },
    /// The answer to [`Net::http`] request `id`. `None` when a newer request superseded it.
    Http { id: u64, result: Option<Result<Value, String>> },
}

enum Cmd {
    Connect(Target),
    Send(String),
    Stop,
}

type Deliver = Arc<dyn Fn(Inbound) + Send + Sync>;

/// The UI's handle on the network thread.
#[derive(Clone)]
pub struct Net {
    tx: Sender<Cmd>,
    deliver: Deliver,
    http: Http,
    /// The newest debounced request; an older one still waiting is dropped.
    latest: Arc<AtomicU64>,
}

impl Net {
    /// Starts the network thread. `deliver` runs on a network thread for each event; it should
    /// hand the event to the UI (`AppHandle::update`).
    pub fn start(deliver: impl Fn(Inbound) + Send + Sync + 'static) -> Net {
        let (tx, rx) = mpsc::channel();
        let deliver: Deliver = Arc::new(deliver);
        let http = Http::default();
        let (d, h) = (deliver.clone(), http.clone());
        std::thread::Builder::new()
            .name("hermes-net".into())
            .spawn(move || run(rx, h, move |ev| (*d)(ev)))
            .expect("spawn network thread");
        Net { tx, deliver, http, latest: Arc::new(AtomicU64::new(0)) }
    }

    pub fn connect(&self, target: Target) {
        self.http.set(Some(target.clone()));
        let _ = self.tx.send(Cmd::Connect(target));
    }
    pub fn stop(&self) {
        self.http.set(None);
        let _ = self.tx.send(Cmd::Stop);
    }
    pub fn send(&self, frame: &Value) { let _ = self.tx.send(Cmd::Send(frame.to_string())); }

    /// An authenticated REST call to the backend, off the UI thread; the answer comes back as
    /// [`Inbound::Http`]. With `debounce`, it waits that long first and is dropped if another
    /// debounced request was made meanwhile (typing in a search field).
    pub fn http(&self, id: u64, method: &'static str, path: String, body: Option<Value>, debounce: Option<Duration>) {
        let (deliver, http, latest) = (self.deliver.clone(), self.http.clone(), self.latest.clone());
        if debounce.is_some() {
            latest.store(id, Ordering::SeqCst);
        }
        let _ = std::thread::Builder::new().name("hermes-http".into()).spawn(move || {
            if let Some(wait) = debounce {
                std::thread::sleep(wait);
                if latest.load(Ordering::SeqCst) != id {
                    return (*deliver)(Inbound::Http { id, result: None });
                }
            }
            let result = http.request(method, &path, body);
            (*deliver)(Inbound::Http { id, result: Some(result) });
        });
    }

    /// A REST call made after `wait`, never dropped (polling a background action's status).
    pub fn http_after(&self, id: u64, method: &'static str, path: String, wait: Duration) {
        let (deliver, http) = (self.deliver.clone(), self.http.clone());
        let _ = std::thread::Builder::new().name("hermes-http".into()).spawn(move || {
            std::thread::sleep(wait);
            let result = http.request(method, &path, None);
            (*deliver)(Inbound::Http { id, result: Some(result) });
        });
    }

    /// Streams `remote_path` from the Talaria plugin's `/api/plugins/talaria/file` endpoint into
    /// `dest` (blocking — call from a worker thread), reusing the connection's auth and Cloudflare
    /// Access headers.
    pub fn download_file(&self, remote_path: &str, dest: &Path, progress: impl FnMut(u8)) -> Result<DownloadMeta, String> {
        self.http.download_file(remote_path, dest, progress)
    }
}

/// REST calls with the connection's credential: the session token as `X-Hermes-Session-Token`,
/// or the cookie of a password sign-in (signing in again once when it has expired).
#[derive(Clone, Default)]
struct Http {
    target: Arc<Mutex<Option<Target>>>,
    cookie: Arc<Mutex<Option<String>>>,
}

fn agent() -> ureq::Agent {
    // No redirects: the API answers in place, and Cloudflare Access's redirect to its sign-in
    // page has to surface as a refusal rather than be followed to an HTML page.
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(15))).http_status_as_error(false).max_redirects(0).build().into()
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .into()
}

fn header_filename(cd: &str) -> Option<String> {
    // Prefer RFC 5987 `filename*=UTF-8''...` over `filename="..."`.
    for part in cd.split(';').map(str::trim) {
        if let Some(rest) = part.strip_prefix("filename*=") {
            let val = rest.trim().trim_matches('"');
            let encoded = val.split_once("''").map_or(val, |(_, e)| e).replace('+', "%2B");
            if let Ok(decoded) = url::form_urlencoded::parse(format!("f={encoded}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .ok_or(())
                && !decoded.is_empty()
            {
                return Some(decoded);
            }
        }
    }
    for part in cd.split(';').map(str::trim) {
        if let Some(rest) = part.strip_prefix("filename=") {
            let val = rest.trim().trim_matches('"');
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

fn fallback_filename(remote_path: &str) -> String {
    remote_path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("download")
        .to_owned()
}

/// Strips path separators and control characters so a server-supplied filename can never escape
/// the destination directory.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "download".into() } else { trimmed.to_owned() }
}

impl Http {
    fn set(&self, t: Option<Target>) {
        *self.target.lock().unwrap() = t;
        *self.cookie.lock().unwrap() = None;
    }

    /// The password sign-in cookie, signing in when there is none (or `fresh`).
    fn cookie(&self, base: &str, access: Option<&Access>, username: &str, password: &str, fresh: bool) -> Result<String, String> {
        if !fresh {
            if let Some(c) = self.cookie.lock().unwrap().clone() {
                return Ok(c);
            }
        }
        let c = sign_in(base, access, username, password)?;
        *self.cookie.lock().unwrap() = Some(c.clone());
        Ok(c)
    }

    fn request(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
        let t = self.target.lock().unwrap().clone().ok_or("not connected")?;
        let base = t.base.trim().trim_end_matches('/').to_owned();
        let url = format!("{base}{path}");
        let access = t.access.as_ref();
        for attempt in 0..2 {
            let (name, value) = match &t.auth {
                Auth::Token(token) => ("X-Hermes-Session-Token", token.clone()),
                Auth::Password { username, password } => ("Cookie", self.cookie(&base, access, username, password, attempt > 0)?),
            };
            let a = agent();
            let resp = match (method, &body) {
                ("GET", _) => with_access(a.get(&url), access).header(name, &value).call(),
                ("PUT", Some(b)) => with_access(a.put(&url), access).header(name, &value).send_json(b),
                (_, Some(b)) => with_access(a.post(&url), access).header(name, &value).send_json(b),
                (_, None) => with_access(a.post(&url), access).header(name, &value).send_empty(),
            };
            let mut resp = resp.map_err(|e| e.to_string())?;
            if let Some(e) = refused(&resp, access) {
                return Err(e);
            }
            let status = resp.status().as_u16();
            if status == 401 && attempt == 0 && matches!(t.auth, Auth::Password { .. }) {
                continue; // the sign-in expired: sign in again once
            }
            let text = resp.body_mut().read_to_string().unwrap_or_default();
            if !(200..300).contains(&status) {
                let detail = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("detail").map(|d| d.as_str().map(str::to_owned).unwrap_or_else(|| d.to_string())))
                    .unwrap_or_default();
                return Err(if detail.is_empty() { format!("HTTP {status}") } else { format!("HTTP {status}: {detail}") });
            }
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
        }
        Err("sign-in expired".into())
    }

    fn download_file(&self, remote_path: &str, dest: &Path, mut progress: impl FnMut(u8)) -> Result<DownloadMeta, String> {
        let t = self.target.lock().unwrap().clone().ok_or("Not connected to Hermes")?;
        let base = t.base.trim().trim_end_matches('/').to_owned();
        let mut url = url::Url::parse(&format!("{base}/api/plugins/talaria/file"))
            .map_err(|e| format!("bad backend URL: {e}"))?;
        url.query_pairs_mut().append_pair("path", remote_path);
        let access = t.access.as_ref();
        for attempt in 0..2 {
            let (name, value) = match &t.auth {
                Auth::Token(token) => ("X-Hermes-Session-Token", token.clone()),
                Auth::Password { username, password } => ("Cookie", self.cookie(&base, access, username, password, attempt > 0)?),
            };
            let mut resp = with_access(download_agent().get(url.as_str()), access)
                .header(name, &value)
                .call()
                .map_err(|e| e.to_string())?;
            if let Some(e) = refused(&resp, access) {
                return Err(e);
            }
            let status = resp.status().as_u16();
            if status == 401 && attempt == 0 && matches!(t.auth, Auth::Password { .. }) {
                continue;
            }
            if !(200..300).contains(&status) {
                let mut err_buf = Vec::new();
                let _ = resp.body_mut().as_reader().take(4096).read_to_end(&mut err_buf);
                let text = String::from_utf8_lossy(&err_buf);
                let detail = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("detail").map(|d| d.as_str().map(str::to_owned).unwrap_or_else(|| d.to_string())))
                    .unwrap_or_default();
                if status == 404 && (detail.is_empty() || detail.eq_ignore_ascii_case("Not Found")) {
                    return Err("Update or install the Talaria plugin on Hermes to download files".into());
                }
                return Err(if detail.is_empty() { format!("HTTP {status}") } else { detail });
            }

            let filename = resp
                .headers()
                .get("content-disposition")
                .and_then(|v| v.to_str().ok())
                .and_then(header_filename)
                .unwrap_or_else(|| fallback_filename(remote_path));
            let filename = sanitize_filename(&filename);
            let mime = resp
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("application/octet-stream")
                .to_owned();
            let total = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(0);

            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create download folder: {e}"))?;
            }
            let mut out = std::fs::File::create(dest).map_err(|e| format!("Couldn't create file: {e}"))?;
            let mut reader = resp.body_mut().as_reader();
            let mut buf = [0u8; 32 * 1024];
            let (mut done, mut last_pct) = (0u64, 0u8);
            let copy = loop {
                match reader.read(&mut buf) {
                    Ok(0) => break Ok(()),
                    Ok(n) => {
                        if let Err(e) = out.write_all(&buf[..n]) {
                            break Err(format!("Write failed: {e}"));
                        }
                        done += n as u64;
                        if total > 0 {
                            let pct = ((done.saturating_mul(100)) / total).min(100) as u8;
                            if pct != last_pct {
                                last_pct = pct;
                                progress(pct);
                            }
                        }
                    }
                    Err(e) => break Err(format!("Download interrupted: {e}")),
                }
            };
            let flush = out.flush().map_err(|e| format!("Write failed: {e}"));
            drop(out);
            if let Err(e) = copy.and(flush) {
                let _ = std::fs::remove_file(dest);
                return Err(e);
            }
            return Ok(DownloadMeta { filename, mime, bytes: done });
        }
        Err("Sign-in expired".into())
    }
}

/// What the socket loop ended with.
enum Ended {
    /// The UI asked for another target or to stop: pick up this command next.
    Command(Option<Cmd>),
    Dropped(String),
}

fn run(rx: Receiver<Cmd>, http: Http, deliver: impl Fn(Inbound)) {
    let mut target: Option<Target> = None;
    let mut attempt: u32 = 0;
    let mut next: Option<Cmd> = None;
    loop {
        // Wait for something to do: a queued command, or a target to (re)connect to.
        let cmd = match next.take() {
            Some(c) => Some(c),
            None if target.is_none() => match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => return,
            },
            None => None,
        };
        match cmd {
            Some(Cmd::Connect(t)) => {
                target = Some(t);
                attempt = 0;
            }
            Some(Cmd::Stop) => {
                target = None;
                continue;
            }
            Some(Cmd::Send(_)) => continue, // nothing to send it on: the UI resyncs on connect
            None => {}
        }
        let Some(t) = target.clone() else { continue };

        attempt += 1;
        deliver(Inbound::Connecting { attempt });
        let reason = match open(&t, &http) {
            Ok(mut ws) => {
                attempt = 0;
                deliver(Inbound::Connected);
                match pump(&mut ws, &rx, &deliver) {
                    Ended::Command(c) => {
                        let _ = ws.close(None);
                        let _ = ws.flush();
                        if c.is_none() {
                            return; // the UI is gone
                        }
                        next = c;
                        continue;
                    }
                    Ended::Dropped(reason) => reason,
                }
            }
            Err(e) => e,
        };

        // Back off: 0.5s, 1s, 2s, 4s … capped at 15s. A wrong credential will not fix itself,
        // so stop retrying on an auth refusal.
        let fatal = reason.contains("401") || reason.contains("4401") || reason.contains("403") || reason.contains("4403");
        let wait = Duration::from_millis((500u64 << attempt.min(5).saturating_sub(1)).min(15_000));
        deliver(Inbound::Disconnected { reason, retry_in: (!fatal).then_some(wait) });
        if fatal {
            target = None;
            continue;
        }
        // Sleep, but wake for a new command.
        match rx.recv_timeout(wait) {
            Ok(c) => next = Some(c),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

type Socket = WebSocket<MaybeTlsStream<TcpStream>>;

/// Reads and writes until the socket drops or a new command takes over.
fn pump(ws: &mut Socket, rx: &Receiver<Cmd>, deliver: &impl Fn(Inbound)) -> Ended {
    // A short read timeout lets one thread both read the socket and drain the send queue.
    set_read_timeout(ws, Some(Duration::from_millis(15)));
    // Liveness, as Hermes Desktop does it: ping every 15s, and give the socket up when nothing at
    // all has arrived for 45s (a half-open TCP connection otherwise looks healthy forever).
    let (mut last_inbound, mut last_ping, mut pings) = (Instant::now(), Instant::now(), 0u64);
    loop {
        if last_inbound.elapsed() > Duration::from_secs(45) {
            return Ended::Dropped("no reply from the backend for 45s".into());
        }
        if last_ping.elapsed() > Duration::from_secs(15) {
            pings += 1;
            last_ping = Instant::now();
            let ping = serde_json::json!({"jsonrpc": "2.0", "id": format!("hb-{pings}"), "method": "gateway.ping", "params": {}});
            if let Err(e) = ws.send(Message::text(ping.to_string())) {
                return Ended::Dropped(format!("send failed: {e}"));
            }
        }
        loop {
            match rx.try_recv() {
                Ok(Cmd::Send(text)) => {
                    if let Err(e) = ws.send(Message::text(text)) {
                        return Ended::Dropped(format!("send failed: {e}"));
                    }
                }
                Ok(other) => return Ended::Command(Some(other)),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ended::Command(None),
            }
        }
        let read = ws.read();
        if read.is_ok() {
            last_inbound = Instant::now();
        }
        match read {
            Ok(Message::Text(text)) => {
                if let Ok(v) = serde_json::from_str::<Value>(text.as_str()) {
                    let heartbeat = v.get("id").and_then(Value::as_str).is_some_and(|id| id.starts_with("hb-"));
                    if !heartbeat {
                        deliver(Inbound::Frame(v));
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                let why = frame.map(|f| format!("closed ({} {})", u16::from(f.code), f.reason)).unwrap_or_else(|| "closed".into());
                return Ended::Dropped(why);
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(e) => return Ended::Dropped(e.to_string()),
        }
    }
}

fn set_read_timeout(ws: &Socket, d: Option<Duration>) {
    let tcp = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s,
        MaybeTlsStream::Rustls(s) => s.get_ref(),
        _ => return,
    };
    let _ = tcp.set_read_timeout(d);
}

/// Opens an authenticated socket to `{base}/api/ws`.
fn open(t: &Target, http: &Http) -> Result<Socket, String> {
    let base = t.base.trim().trim_end_matches('/');
    let mut url = url::Url::parse(base).map_err(|e| format!("bad URL: {e}"))?;
    let ws_scheme = match url.scheme() {
        "https" | "wss" => "wss",
        _ => "ws",
    };
    let (name, value) = match &t.auth {
        Auth::Token(token) => ("token", token.clone()),
        Auth::Password { username, password } => ("ticket", mint_ticket(http, base, t.access.as_ref(), username, password)?),
    };
    url.set_scheme(ws_scheme).map_err(|_| "bad URL scheme".to_string())?;
    let path = format!("{}/api/ws", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.query_pairs_mut().clear().append_pair(name, &value);

    let mut req = url.as_str().into_client_request().map_err(|e| e.to_string())?;
    if let Some(a) = &t.access {
        let value = |v: &str| tungstenite::http::HeaderValue::from_str(v.trim()).map_err(|_| "the Cloudflare Access token has characters a header can't carry".to_string());
        req.headers_mut().insert("CF-Access-Client-Id", value(&a.id)?);
        req.headers_mut().insert("CF-Access-Client-Secret", value(&a.secret)?);
    }
    // No redirects: tungstenite would follow Cloudflare Access's to its https:// sign-in page and
    // fail there with "URL scheme not supported"; the 302 itself says what happened.
    let (ws, _resp) = tungstenite::client::connect_with_config(req, None, 0).map_err(|e| match e {
        tungstenite::Error::Http(r) => {
            let h = |n| r.headers().get(n).and_then(|v: &tungstenite::http::HeaderValue| v.to_str().ok());
            let answer = Answer {
                www_authenticate: h("www-authenticate"),
                location: h("location"),
                access_domain: h("cf-access-domain").is_some(),
                html: h("content-type").is_some_and(|t| t.starts_with("text/html")),
            };
            access_refusal(r.status().as_u16(), &answer, t.access.is_some())
                .unwrap_or_else(|| format!("HTTP {}", r.status()))
        }
        e => e.to_string(),
    })?;
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_nodelay(true);
    }
    Ok(ws)
}

/// Password sign-in: `POST /auth/password-login` answers with the session cookies.
fn sign_in(base: &str, access: Option<&Access>, username: &str, password: &str) -> Result<String, String> {
    let login = with_access(agent().post(&format!("{base}/auth/password-login")), access)
        .send_json(serde_json::json!({"provider": "basic", "username": username, "password": password}))
        .map_err(|e| format!("sign-in failed: {e}"))?;
    if let Some(e) = refused(&login, access) {
        return Err(e);
    }
    match login.status().as_u16() {
        200 => {}
        401 => return Err("sign-in refused (401): wrong username or password".into()),
        404 => return Err("sign-in refused (404): this backend has no password provider".into()),
        429 => return Err("sign-in rate limited (429): wait a moment".into()),
        s => return Err(format!("sign-in failed: HTTP {s}")),
    }
    Ok(login
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split(';').next())
        .collect::<Vec<_>>()
        .join("; "))
}

/// A 30-second one-use ticket for the socket upgrade (`POST /api/auth/ws-ticket`), minted
/// with the sign-in cookie (signing in again once if it has expired).
fn mint_ticket(http: &Http, base: &str, access: Option<&Access>, username: &str, password: &str) -> Result<String, String> {
    for attempt in 0..2 {
        let cookie = http.cookie(base, access, username, password, attempt > 0)?;
        let mut resp = with_access(agent().post(&format!("{base}/api/auth/ws-ticket")), access)
            .header("Cookie", &cookie)
            .send_empty()
            .map_err(|e| format!("ticket request failed: {e}"))?;
        if let Some(e) = refused(&resp, access) {
            return Err(e);
        }
        match resp.status().as_u16() {
            200 => {
                let v: Value = resp.body_mut().read_json().map_err(|e| format!("bad ticket reply: {e}"))?;
                return v.get("ticket").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| "no ticket in reply".into());
            }
            401 if attempt == 0 => continue,
            // Signed in, yet no session: the backend runs without its sign-in gate (a loopback bind).
            401 => return Err("signed in, but this backend doesn't use password sign-in here (HTTP 401): use its session token".into()),
            s => return Err(format!("ticket refused: HTTP {s}")),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[test]
    fn sanitize_and_parse_filenames() {
        assert_eq!(header_filename(r#"attachment; filename="my report.pdf""#).as_deref(), Some("my report.pdf"));
        assert_eq!(
            header_filename(r#"attachment; filename="fallback.pdf"; filename*=UTF-8''a%2Bb%20c.pdf"#).as_deref(),
            Some("a+b c.pdf")
        );
        assert_eq!(sanitize_filename("../evil/../../secret:name?.txt"), "secret_name_.txt");
        assert_eq!(sanitize_filename("..."), "download");
    }

    #[test]
    fn download_file_streams_with_auth_and_handles_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                reader.read_line(&mut req_line).unwrap();
                let mut token = String::new();
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':')
                        && k.eq_ignore_ascii_case("x-hermes-session-token")
                    {
                        token = v.trim().to_owned();
                    }
                }
                assert_eq!(token, "tok-123");
                if req_line.contains("missing.txt") {
                    let body = br#"{"detail":"Not Found"}"#;
                    write!(
                        stream,
                        "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                } else {
                    assert!(req_line.starts_with("GET /api/plugins/talaria/file?path=%2Ftmp%2Fmy+report.pdf HTTP/1.1"));
                    let body = b"PDF-BYTES-12345";
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"my report.pdf\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                }
            }
        });

        let http = Http::default();
        http.set(Some(Target {
            base: format!("http://{addr}"),
            auth: Auth::Token("tok-123".into()),
            access: None,
        }));
        let dest = std::env::temp_dir().join(format!("talaria-dl-test-{}.part", std::process::id()));
        let mut saw_pct = Vec::new();
        let meta = http.download_file("/tmp/my report.pdf", &dest, |p| saw_pct.push(p)).unwrap();
        assert_eq!(meta.filename, "my report.pdf");
        assert_eq!(meta.mime, "application/pdf");
        assert_eq!(meta.bytes, 15);
        assert_eq!(std::fs::read(&dest).unwrap(), b"PDF-BYTES-12345");
        assert_eq!(saw_pct.last().copied(), Some(100));
        let _ = std::fs::remove_file(&dest);

        let err = http.download_file("/tmp/missing.txt", &dest, |_| {}).unwrap_err();
        assert!(err.contains("Talaria plugin"), "expected plugin update hint, got: {err}");
        assert!(!dest.exists());
        server.join().unwrap();
    }
}
