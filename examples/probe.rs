//! Drives the real client code against a live backend, without a window.
//!
//! `cargo run --example probe -- <url> <token | pw:user:pass> [--access ID:SECRET] [--search WORD] [--write]`
//!
//! `--access` passes a Cloudflare Access service token, for a backend behind Access.
//!
//! Read-only by default: connects, lists chats, runs a full-text search and lists scheduled tasks.
//! `--write` also checks the reversible writes on the most recent titled desktop chat: renames it and puts the
//! title back, archives it and restores it. It never sends a prompt or touches scheduled tasks.

#[path = "../src/hermes.rs"]
mod hermes;
#[path = "../src/net.rs"]
mod net;

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use hermes::{Conn, Hermes};
use net::{Access, Auth, Inbound, Net, Target};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = args.first().cloned().unwrap_or_else(|| "http://127.0.0.1:9120".into());
    let cred = args.get(1).cloned().unwrap_or_default();
    let write = args.iter().any(|a| a == "--write");
    let access = args
        .iter()
        .position(|a| a == "--access")
        .and_then(|i| args.get(i + 1))
        .and_then(|v| v.split_once(':'))
        .map(|(id, secret)| Access { id: id.into(), secret: secret.into() });
    let word = args.iter().position(|a| a == "--search").and_then(|i| args.get(i + 1)).cloned().unwrap_or_else(|| "the".into());

    let (tx, rx) = mpsc::channel();
    let net = Net::start(move |ev| {
        let _ = tx.send(ev);
    });
    let mut h = Hermes::new(net.clone());
    let auth = match cred.strip_prefix("pw:").and_then(|r| r.split_once(':')) {
        Some((u, p)) => Auth::Password { username: u.into(), password: p.into() },
        None => Auth::Token(cred),
    };
    net.connect(Target { base, auth, access });

    // 1. Connect and list.
    if !pump(&mut h, &rx, 30, |h| h.listed_once || matches!(h.conn, Conn::Failed(_))) {
        return println!("timed out connecting: {:?}", h.conn);
    }
    if let Conn::Failed(e) = &h.conn {
        return println!("FAILED: {e}");
    }
    pump(&mut h, &rx, 3, |_| false); // the activity times that order the list
    println!("connected; {} chats listed (most recent first):", h.sessions.len());
    for r in h.sessions.iter().take(8) {
        println!("  [{}] {}", hermes::channel_label(&r.source), r.display_title());
    }

    // Opening chats (session.resume) must not reorder the list.
    let order = |h: &Hermes| h.sessions.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    let before = order(&h);
    for i in [12, 25] {
        if let Some(id) = h.sessions.get(i).map(|r| r.id.clone()) {
            h.select(Some(id));
            pump(&mut h, &rx, 8, |_| false);
        }
    }
    let after = order(&h);
    let moved = before.iter().zip(&after).filter(|(a, b)| a != b).count();
    println!("opened 2 older chats: {}", if moved == 0 { "list order unchanged".into() } else { format!("{moved} positions changed") });

    // 2. Full-text search (REST, authenticated like the socket).
    h.search(&word);
    pump(&mut h, &rx, 20, |h| !h.searching);
    match &h.toast {
        Some(t) if t.error => println!("search '{word}': {}", t.text),
        _ => println!("search '{word}': {} hits, e.g. {:?}", h.search_hits.len(), h.search_hits.first().map(|x| (&x.title, &x.snippet))),
    }

    // 3. Scheduled tasks.
    h.cron_refresh();
    pump(&mut h, &rx, 20, |h| h.cron.loaded);
    match &h.cron.error {
        Some(e) => println!("scheduled tasks: error {e}"),
        None => {
            println!("scheduled tasks: {}", h.cron.jobs.len());
            for j in &h.cron.jobs {
                println!("  {} [{}] {} next={} last={} {}", j.name, if j.enabled { "on" } else { "paused" }, j.schedule, j.next_run, j.last_status, j.deliver);
            }
        }
    }

    // 4. Models to pick from.
    h.load_models();
    pump(&mut h, &rx, 30, |h| h.models.loaded);
    match &h.models.error {
        Some(e) => println!("models: error {e}"),
        None => {
            println!("models: default {:?}", h.models.default);
            for p in &h.models.providers {
                println!("  {} ({}): {}", p.name, p.slug, p.models.join(", "));
            }
        }
    }

    if !write {
        return;
    }
    // 5. Reversible writes on the most recent chat.
    // A titled chat started from the desktop: a rename back restores it exactly (a title can't
    // be cleared to empty), and no messaging channel is attached to it.
    let pick = h.sessions.iter().find(|r| !r.title.trim().is_empty() && matches!(r.source.as_str(), "gui" | "desktop"))
        .or_else(|| h.sessions.iter().find(|r| !r.title.trim().is_empty()));
    let Some(row) = pick.cloned() else { return println!("no titled chat to test writes on") };
    println!("testing writes on [{}] {:?}", hermes::channel_label(&row.source), row.title);
    let original = row.title.clone();
    let probe_title = format!("{} (probe)", row.display_title());
    h.toast = None;
    h.rename(&row.id, &probe_title);
    pump(&mut h, &rx, 15, |_| false);
    h.refresh_list();
    pump(&mut h, &rx, 5, |_| false);
    println!("renamed: server now says {:?}; toast {:?}", h.row(&row.id).map(|r| &r.title), h.toast.as_ref().map(|t| &t.text));
    h.rename(&row.id, &original);
    pump(&mut h, &rx, 15, |_| false);
    h.refresh_list();
    pump(&mut h, &rx, 5, |_| false);
    println!("renamed back: server now says {:?}", h.row(&row.id).map(|r| &r.title));

    h.toast = None;
    h.set_archived(&row.id, true);
    pump(&mut h, &rx, 6, |_| false);
    println!("archived: still listed = {}; toast {:?}", h.row(&row.id).is_some(), h.toast.as_ref().map(|t| (&t.text, t.error)));
    h.set_archived(&row.id, false);
    pump(&mut h, &rx, 6, |_| false);
    println!("restored: listed again = {}; toast {:?}", h.row(&row.id).is_some(), h.toast.as_ref().map(|t| (&t.text, t.error)));
}

/// Applies network events until `done` or `secs` pass. Returns whether `done` held.
fn pump(h: &mut Hermes, rx: &Receiver<Inbound>, secs: u64, done: impl Fn(&Hermes) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if done(h) {
            return true;
        }
        if let Ok(ev) = rx.recv_timeout(Duration::from_millis(100)) {
            h.on_inbound(ev);
        }
    }
    done(h)
}
