//! The real client (`src/hermes.rs`) on a wire to a minimal backend. The wire is two FIFO queues,
//! as a WebSocket is; a step moves one frame, so user actions land between a request and its reply.
use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::hermes::{Attachment, Conn, Hermes, Item};
use crate::net::{Inbound, Net};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Act {
    /// Enter in the composer: message `m<n>`, or `m<n>+file` with a file `f<n>` attached.
    Send { file: bool },
    NewChat,
    Open(String),
    Pick(String),
    Rewind { keep: usize },
    Edit { turn: usize },
    AddTask,
    Search(String),
    /// A search call's debounce ends: it is sent.
    HttpFire,
    /// HTTP call `i` is answered (each runs on its own thread: any order).
    HttpDone(usize),
    /// The backend handles one request.
    Serve,
    /// The client gets one frame.
    Receive,
    /// Everything on the wire goes through.
    Settle,
    Drop,
    Reconnect,
}

#[derive(Default)]
pub struct Session {
    /// Each turn's message and the files it ran with.
    pub turns: Vec<(String, usize)>,
    staged: usize,
    pub model: String,
    /// Each turn's stored row (its reply's is the next one), and the session's revision.
    rows: Vec<i64>,
    next_row: i64,
    revision: i64,
}

pub struct App {
    pub h: Hermes,
    /// The backend speaks Hermes 1.0's session socket, not the older sidecar's.
    v1: bool,
    net: Net,
    up: VecDeque<Value>,
    down: VecDeque<Value>,
    pub sessions: BTreeMap<String, Session>,
    /// How many messages the user sent (edits too).
    pub sent: usize,
    /// The search field's text.
    pub typed: String,
}

impl App {
    /// A connected client, on an empty new chat; the backend has `s1` with one turn.
    pub fn new(v1: bool) -> App {
        let net = Net::default();
        let mut a = App { h: Hermes::new(net.clone()), v1, net, up: VecDeque::new(), down: VecDeque::new(), sessions: BTreeMap::new(), sent: 0, typed: String::new() };
        a.sessions.insert("s1".into(), Session { turns: vec![("old".into(), 0)], model: "m0".into(), rows: vec![1], next_row: 3, ..Default::default() });
        a.h.select(None);
        a.h.on_inbound(Inbound::Connected);
        a.settle();
        a
    }

    pub fn connected(&self) -> bool { self.h.conn == Conn::Connected }
    pub fn http(&self) -> (bool, usize) {
        let w = self.net.0.lock().unwrap();
        (w.http.iter().any(|c| c.waiting), w.http.iter().filter(|c| !c.waiting).count())
    }
    pub fn up(&self) -> usize { self.up.len() }
    pub fn down(&self) -> usize { self.down.len() }
    /// Connected, with nothing on the wire.
    pub fn at_rest(&self) -> bool { self.connected() && self.up.is_empty() && self.down.is_empty() && self.http() == (false, 0) }

    /// The messages chat `id` shows.
    pub fn shown(&self, id: &str) -> Vec<String> {
        self.h.chats.get(id).map(|c| c.items.iter().filter_map(|i| match i { Item::User { text, .. } => Some(text.clone()), _ => None }).collect()).unwrap_or_default()
    }

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Send { file } => {
                self.sent += 1;
                let n = self.sent;
                if file {
                    self.h.send_with(format!("m{n}+file"), vec![Attachment::new(format!("f{n}"), b"GIF89a".to_vec())]);
                } else {
                    self.h.send(format!("m{n}"));
                }
            }
            Act::NewChat => self.h.select(None),
            Act::Open(id) => self.h.select(Some(id)),
            Act::Pick(m) => self.h.pick_model("p", &m),
            Act::Rewind { keep } => {
                let id = self.h.selected.clone().unwrap_or_default();
                self.h.rewind(&id, keep);
            }
            Act::Edit { turn } => {
                self.sent += 1;
                let id = self.h.selected.clone().unwrap_or_default();
                let at = self.h.chats.get(&id).and_then(|c| c.items.iter().enumerate().filter(|(_, i)| i.is_turn()).nth(turn).map(|(i, _)| i));
                if let Some(i) = at {
                    self.h.edit(&id, i, &format!("m{}", self.sent));
                }
            }
            Act::AddTask => self.h.cron_add("t", "daily", "p", ""),
            Act::Search(q) => {
                self.typed = q.clone();
                self.h.search(&q);
            }
            Act::HttpFire => self.net.0.lock().unwrap().http.iter_mut().for_each(|c| c.waiting = false),
            Act::HttpDone(i) => {
                let call = {
                    let mut w = self.net.0.lock().unwrap();
                    let at: Vec<usize> = (0..w.http.len()).filter(|&j| !w.http[j].waiting).collect();
                    at.get(i).copied().map(|j| w.http.remove(j))
                };
                if let Some(c) = call {
                    let q = c.path.split("q=").nth(1).map(|q| q.split('&').next().unwrap().to_owned());
                    let r = q.map_or(json!({}), |q| json!({"results": [{"id": format!("hit-{q}")}]}));
                    self.h.on_inbound(Inbound::Http { id: c.id, result: Some(Ok(r)) });
                }
            }
            Act::Serve => self.serve(),
            Act::Receive => self.receive(),
            Act::Settle => return self.settle(),
            Act::Drop => {
                self.up.clear();
                self.down.clear();
                self.h.on_inbound(Inbound::Disconnected { reason: "dropped".into(), retry_in: Some(std::time::Duration::ZERO) });
            }
            Act::Reconnect => {
                self.h.on_inbound(Inbound::Connected);
            }
        }
        self.flush();
    }

    /// Moves what the client just sent onto the wire (offline, the network thread discards it).
    fn flush(&mut self) {
        let (frames, dropped) = {
            let mut w = self.net.0.lock().unwrap();
            (std::mem::take(&mut w.frames), std::mem::take(&mut w.dropped))
        };
        if self.connected() {
            self.up.extend(frames);
        }
        for id in dropped {
            self.h.on_inbound(Inbound::Http { id, result: None });
        }
    }

    fn settle(&mut self) {
        loop {
            self.flush();
            if !self.down.is_empty() {
                self.receive();
            } else if !self.up.is_empty() {
                self.serve();
            } else if self.http() != (false, 0) {
                self.act(Act::HttpFire);
                self.act(Act::HttpDone(0));
            } else {
                return;
            }
        }
    }

    fn receive(&mut self) {
        if let Some(f) = self.down.pop_front() {
            self.h.on_inbound(Inbound::Frame(f));
        }
    }

    fn serve(&mut self) {
        let Some(f) = self.up.pop_front() else { return };
        let p = &f["params"];
        let sid = p["session_id"].as_str().unwrap_or("").trim_start_matches("rt-").to_owned();
        let mut events = Vec::new();
        let v1 = self.v1;
        // What a 1.0 snapshot adds.
        let snapshot = |mut r: Value, s: &Session| {
            if v1 {
                r["subscription_id"] = json!("sub");
                r["revision"] = json!(s.revision);
                r["execution_generation"] = json!(0);
            }
            Ok(r)
        };
        let result = match f["method"].as_str().unwrap_or("") {
            "session.create" => {
                let id = format!("s{}", self.sessions.len() + 1);
                self.sessions.insert(id.clone(), Session { model: "m0".into(), ..Default::default() });
                snapshot(json!({"session_id": format!("rt-{id}"), "stored_session_id": id, "info": {"provider": "p", "model": "m0"}}), &self.sessions[&id])
            }
            "session.resume" => {
                let s = &self.sessions[&sid];
                let messages: Vec<Value> = s.turns.iter().zip(&s.rows).flat_map(|((t, _), row)| [json!({"role": "user", "text": t, "row_id": v1.then_some(row)}), json!({"role": "assistant", "text": "ok", "row_id": v1.then_some(row + 1)})]).collect();
                snapshot(json!({"session_id": format!("rt-{sid}"), "messages": messages, "running": false, "info": {"provider": "p", "model": s.model}}), s)
            }
            "session.list" => Ok(json!({"sessions": self.sessions.keys().map(|id| json!({"id": id, "title": id})).collect::<Vec<_>>()})),
            "image.attach_bytes" => {
                self.sessions.get_mut(&sid).unwrap().staged += 1;
                Ok(json!({"attached": true}))
            }
            "prompt.submit" => {
                let s = self.sessions.get_mut(&sid).unwrap();
                if let Some(n) = p["truncate_before_user_ordinal"].as_u64() {
                    s.turns.truncate(n as usize);
                    s.rows.truncate(n as usize);
                }
                s.rows.push(s.next_row);
                s.next_row += 2;
                s.revision += 1;
                let files = std::mem::take(&mut s.staged);
                s.turns.push((p["text"].as_str().unwrap().to_owned(), files));
                for (kind, payload) in [("message.start", json!({})), ("message.complete", json!({"text": "ok"}))] {
                    events.push(json!({"method": "event", "params": {"type": kind, "session_id": format!("rt-{sid}"), "payload": payload}}));
                }
                Ok(json!({}))
            }
            "session.undo" => {
                let s = self.sessions.get_mut(&sid).unwrap();
                s.rows.pop();
                Ok(json!({"removed": s.turns.pop().map_or(0, |_| 2)}))
            }
            "session.mutate" => {
                let s = self.sessions.get_mut(&sid).unwrap();
                let payload = &p["payload"];
                if p["expected_revision"] != json!(s.revision) {
                    Err(json!({"code": 4001, "message": "revision_conflict", "data": {"revision": s.revision, "execution_generation": 0}}))
                } else if p["operation"] == "model" && payload["model"].as_str().unwrap().starts_with("no") {
                    Err(json!({"code": 4000, "message": "unknown model"}))
                } else {
                    s.revision += 1;
                    if p["operation"] == "model" {
                        s.model = payload["model"].as_str().unwrap().to_owned();
                    } else if let Some(i) = s.rows.iter().position(|r| payload["target_message_id"] == json!(r)) {
                        s.turns.truncate(i);
                        s.rows.truncate(i);
                    }
                    Ok(json!({"revision": s.revision}))
                }
            }
            "config.set" => {
                let model = p["value"].as_str().unwrap().split(' ').next().unwrap().to_owned();
                if model.starts_with("no") {
                    Err(json!({"code": 4000, "message": "unknown model"}))
                } else {
                    self.sessions.get_mut(&sid).unwrap().model = model;
                    Ok(json!({}))
                }
            }
            "cron.manage" if p["action"] == "list" => Ok(json!({"jobs": []})),
            _ => Ok(json!({})),
        };
        self.down.push_back(match result {
            Ok(r) => json!({"id": f["id"], "result": r}),
            Err(e) => json!({"id": f["id"], "error": e}),
        });
        self.down.extend(events);
    }
}
