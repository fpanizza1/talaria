//! Headless scenes (`--scene demo`, `--scene archive`, `--scene settings`, `--scene list` with
//! `--size 390x844` for the phone layout) for checking the UI
//! without a backend: `cargo run -- --snap target/demo.png --scene demo`.
//!
//! They drive the real protocol code by feeding it the frames a backend would send.

use serde_json::{Value, json};

use crate::State;
use crate::net::Inbound;

pub const SCENES: &[(&str, fn(&mut State))] =
    &[("demo", demo), ("archive", archive), ("settings", settings), ("search", search), ("rename", rename), ("cron", cron), ("skills", skills), ("market", market), ("progress", progress), ("attach", attach), ("models", models), ("idle", idle), ("list", list), ("draft", draft), ("edit", edit), ("rewind", rewind), ("menu", menu), ("fork", fork), ("ask", ask), ("table", table), ("slash", slash), ("system", system_messages), ("update", update), ("updating", updating), ("hermes-update", hermes_update), ("hermes-updating", hermes_updating)];

fn feed(s: &mut State, v: Value) { s.h.on_inbound(Inbound::Frame(v)); }

fn event(s: &mut State, kind: &str, sid: &str, payload: Value) {
    feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {"type": kind, "session_id": sid, "payload": payload}}));
}

fn connected(s: &mut State) {
    s.cfg.url = "http://homelab.lan:9120".into();
    // Sends client.capabilities (1), session.list (2), the activity listing (3), model.options (4) and hermes update check (5).
    s.h.on_inbound(Inbound::Connected);
    let rows = [
        ("s1", "Refactor the backup script", "can you clean up backup.sh", "cli"),
        ("s2", "Grocery list for the week", "what should I cook this week", "telegram"),
        ("s3", "", "summarise today's #general", "discord"),
        ("s4", "Fix flaky CI on main", "ci keeps failing on windows", "gui"),
        ("s5", "Flight options to Lisbon", "find me flights", "telegram"),
        ("s6", "Nightly digest", "daily digest", "slack"),
        ("s7", "Home Assistant automations", "lights off at midnight", "gui"),
        ("c1", "Morning briefing · Dec 06 08:00", "[scheduled]", "cron"),
        ("t1", "Train times to Porto", "next train", "telegram"),
        ("c2", "Backup check · Dec 06 06:00", "[scheduled]", "cron"),
        ("t2", "Pasta recipe", "carbonara", "telegram"),
        ("t3", "Gift ideas for mum", "birthday", "telegram"),
        ("c3", "Morning briefing · Dec 05 08:00", "[scheduled]", "cron"),
        ("t4", "Rent reminder", "pay rent", "telegram"),
        ("t5", "Gym schedule", "workouts", "telegram"),
        ("c4", "Morning briefing · Dec 04 08:00", "[scheduled]", "cron"),
        ("t6", "Book club notes", "chapter 4", "telegram"),
        ("c5", "Old cleanup task · Nov 30 03:00", "[scheduled]", "cron"),
    ];
    let sessions: Vec<Value> =
        rows.iter().map(|(id, t, p, src)| json!({"id": id, "title": t, "preview": p, "source": src, "started_at": 0, "message_count": 4})).collect();
    feed(s, json!({"jsonrpc": "2.0", "id": 2, "result": {"sessions": []}})); // the live chats; asks for the stored ones
    let id = s.h.last_id();
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"sessions": sessions}}));
    feed(s, json!({"jsonrpc": "2.0", "id": 4, "result": {"provider": "anthropic", "model": "claude-sonnet-5-5", "providers": [
        {"slug": "anthropic", "name": "Anthropic", "authenticated": true, "models": ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"]},
        {"slug": "deepseek", "name": "DeepSeek", "authenticated": true, "models": ["deepseek-flash", "deepseek-reasoner"]},
        {"slug": "openrouter", "name": "OpenRouter", "authenticated": false, "models": ["some/model"]},
    ]}}));
}

/// A finished two-exchange chat: what edit, rewind and fork act on.
fn exchanges(s: &mut State) {
    connected(s);
    s.open(Some("s1".into()));
    let id = s.h.last_id(); // session.resume
    feed(
        s,
        json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "rt-1", "messages": [
            {"role": "user", "text": "can you clean up backup.sh? it's gotten messy", "row_id": 11},
            {"role": "tool", "name": "read_file", "context": "~/scripts/backup.sh"},
            {"role": "assistant", "text": "Done: the paths are variables now, and it starts with `set -euo pipefail`.", "row_id": 13},
            {"role": "user", "text": "also make it log to /var/log/backup.log", "row_id": 14},
            {"role": "assistant", "text": "Added `exec >>/var/log/backup.log 2>&1` after the shebang.", "row_id": 15},
        ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}}),
    );
}

/// Editing the first message in place (`--size 390x844` for a phone).
fn edit(s: &mut State) {
    exchanges(s);
    s.start_edit("s1", 0);
    s.edit = rune::TextEdit::new("can you clean up backup.sh and add logging?");
}

/// The first message's actions under the pointer, then a rewind to the first reply: one
/// `session.undo` drops the second exchange.
fn rewind(s: &mut State) {
    exchanges(s);
    s.rewind_to("s1", 2);
    let undo = s.h.last_id();
    assert!(s.h.chats["s1"].rewinding);
    feed(s, json!({"jsonrpc": "2.0", "id": undo, "result": {"removed": 2}}));
    assert!(!s.h.chats["s1"].rewinding);
    assert_eq!(s.h.chats["s1"].turns(), 1);
    s.hover_msg = Some(("s1".into(), 0));
}

/// The right-click / long-press menu on the first reply.
fn menu(s: &mut State) {
    exchanges(s);
    s.msg_menu = Some(("s1".into(), 2, rune::PointerPress { x: 300.0, y: 200.0 }));
}

/// A fork from the first reply: `session.branch` copies both exchanges, then one `session.undo`
/// takes the new chat back to the first.
fn fork(s: &mut State) {
    exchanges(s);
    s.fork_at("s1", 2);
    let branch = s.h.last_id();
    s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": branch, "result": {"session_id": "rt-2", "stored_session_id": "s1b", "title": "Refactor the backup script #2",
        "parent": "s1", "message_count": 4, "messages": [
            {"role": "user", "text": "can you clean up backup.sh? it's gotten messy"},
            {"role": "assistant", "text": "Done: the paths are variables now, and it starts with `set -euo pipefail`."},
            {"role": "user", "text": "also make it log to /var/log/backup.log"},
            {"role": "assistant", "text": "Added `exec >>/var/log/backup.log 2>&1` after the shebang."},
        ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}})));
    let undo = s.h.last_id();
    assert_ne!(undo, branch, "the fork rewinds past the reply");
    s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": undo, "result": {"removed": 2}})));
    assert_eq!(s.h.selected.as_deref(), Some("s1b"));
    assert!(!s.h.chats["s1b"].rewinding);
    assert_eq!(s.h.chats["s1b"].turns(), 1);
}

fn demo(s: &mut State) {
    connected(s);
    s.open(Some("s1".into()));
    let id = s.h.last_id(); // session.resume
    feed(
        s,
        json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "rt-1", "message_count": 2, "messages": [
            {"role": "user", "text": "can you clean up backup.sh? it's gotten messy"},
            {"role": "assistant", "text": "Sure. I'll read it first and then propose a tidier version.\n\n- keep the **rsync** flags as they are\n- move the paths into variables\n- add `set -euo pipefail`"},
            {"role": "tool", "name": "read_file", "context": "~/scripts/backup.sh"},
        ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}}),
    );
    event(s, "message.start", "rt-1", json!({}));
    event(s, "tool.start", "rt-1", json!({"tool_id": "t1", "name": "terminal", "context": "bash -n ~/scripts/backup.sh"}));
    event(s, "tool.complete", "rt-1", json!({"tool_id": "t1", "name": "terminal", "summary": "syntax OK"}));
    event(s, "message.delta", "rt-1", json!({"text": "Here's the cleaned-up script:\n\n```bash\n#!/usr/bin/env bash\nset -euo pipefail\nSRC=\"$HOME/data\"\nDST=\"/mnt/backup\"\nrsync -a --delete \"$SRC/\" \"$DST/\"\n```\n"}));
    event(s, "message.delta", "rt-1", json!({"text": null}));
    feed(
        s,
        json!({"jsonrpc": "2.0", "id": "srq-1", "method": "approval", "params": {
            "session_id": "rt-1", "request_id": "r1", "command": "cp ~/scripts/backup.sh ~/scripts/backup.sh.bak && mv /tmp/backup.sh ~/scripts/backup.sh",
            "description": "Overwrite ~/scripts/backup.sh", "choices": ["once", "session", "deny"]}}),
    );
    // A turn finishing in another chat marks it unread; a running one shows busy.
    s.h.chats.entry("s2".into()).or_default().unread = true;
    s.h.chats.entry("s4".into()).or_default().running = true;
}

/// A run of tool calls folded to one line, a long status line, and a question whose choices are
/// whole sentences (`--size 390x844` for a phone).
fn ask(s: &mut State) {
    connected(s);
    s.list_open = false;
    s.open(Some("s5".into()));
    let id = s.h.last_id();
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "rt-5", "message_count": 1, "messages": [
        {"role": "user", "text": "find me flights to Lisbon next month"},
    ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}}));
    event(s, "message.start", "rt-5", json!({}));
    for (n, (name, ctx)) in [("web_search", "flights to Lisbon in January from Montevideo"), ("browser_navigate", "https://www.example-airline.com/booking/search?from=MVD&to=LIS"), ("browser_snapshot", "")].iter().enumerate() {
        let tid = format!("t{n}");
        event(s, "tool.start", "rt-5", json!({"tool_id": tid, "name": name, "context": ctx}));
        event(s, "tool.complete", "rt-5", json!({"tool_id": tid, "name": name, "summary": ""}));
    }
    feed(s, json!({"jsonrpc": "2.0", "id": "srq-2", "method": "clarify", "params": {"session_id": "rt-5", "questions": [{"qid": "q1",
        "question": "Which of these itineraries should I look at more closely?",
        "choices": ["The cheapest one, with a 9 hour layover in São Paulo and a late-night arrival", "The fastest one, direct with TAP on the 14th, about 40% more expensive", "Something in between: one short layover in Madrid, arriving in the afternoon"]}]}}));
    event(s, "status.update", "rt-5", json!({"text": "Iteration budget reached (60/60) — asking Hermes to summarize what it found so far"}));
}

/// A reply with a table wider than a phone, which scrolls sideways (`--size 390x844`).
fn table(s: &mut State) {
    connected(s);
    s.list_open = false;
    s.open(Some("s5".into()));
    let id = s.h.last_id();
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "rt-5", "message_count": 2, "messages": [
        {"role": "user", "text": "compare the flights"},
        {"role": "assistant", "text": "Here are the options:

| Airline | Departure | Arrival | Layovers | Duration | Price (USD) | Baggage |
|---|---|---|---|---|---|---|
| TAP Air Portugal | 2027-01-14 22:05 | 2027-01-15 13:40 | none | 11h 35m | $1,480 | 1 × 23 kg |
| LATAM | 2027-01-14 06:10 | 2027-01-15 07:55 | São Paulo (GRU), 9h 20m | 21h 45m | $890 | carry-on only |
| Iberia | 2027-01-14 13:30 | 2027-01-15 12:15 | Madrid (MAD), 2h 05m | 18h 45m | $1,120 | 1 × 23 kg |

The Iberia one is the best balance."},
    ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}}));
}

/// A scheduled job run with a collapsed cron prompt, tool run, and background-process notice.
fn system_messages(s: &mut State) {
    connected(s);
    s.list_open = false;
    s.open(Some("c1".into()));
    let id = s.h.last_id();
    feed(
        s,
        json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "rt-c1", "messages": [
            {"role": "user", "text": "[IMPORTANT: You are running as a scheduled cron job. There is no user present to answer questions.\n\nCheck disk space, run the nightly release build in /home/admin/Projects/talaria, and report the summary.]", "row_id": 1},
            {"role": "tool", "name": "terminal", "context": "bash release.sh build"},
            {"role": "tool", "name": "terminal", "context": "gh release view desktop-v0.4.20"},
            {"role": "assistant", "text": "The build session is running in /home/admin/Projects/talaria. I will report the release URLs when it finishes.", "row_id": 2},
            {"role": "user", "text": "[IMPORTANT: Background process proc_f0d9ea4279f2 completed normally (exit code 0).\nCommand: cd /home/admin/Projects/talaria && agy --dangerously-skip-permissions --effort high -p=\"Pull the latest changes from GitHub into this checkout (git pull --ff-only on main). Then build and publish the latest release, following release.sh in this repo.\"]", "row_id": 3},
            {"role": "assistant", "text": "The background build finished cleanly and the release artifacts are ready.", "row_id": 4},
        ], "info": {"model": "deepseek-flash", "provider": "deepseek"}}}),
    );
}

fn archive(s: &mut State) {
    demo(s);
    s.h.archived_loaded = true;
    s.h.archived_sessions = vec![
        crate::hermes::SessionRow { id: "a1".into(), title: "Old server migration".into(), preview: "moved nginx".into(), source: "gui".into(), started_at: 1_760_000_000.0, message_count: 8 },
        crate::hermes::SessionRow { id: "a2".into(), title: "Tax receipts 2025".into(), preview: "pdf summary".into(), source: "telegram".into(), started_at: 1_759_000_000.0, message_count: 4 },
    ];
    s.archive_open = true;
}

fn settings(s: &mut State) {
    connected(s);
    s.cfg.set_model_visible("anthropic", "claude-haiku-5-5", false);
    s.open_settings();
}

/// The chat list as a phone shows it, full screen (`--size 390x844`); wide windows show the demo.
fn list(s: &mut State) {
    demo(s);
    s.list_open = true;
}

/// A long draft in the composer, with a word wider than the box: it wraps and grows (`--size 390x844` for a phone).
fn draft(s: &mut State) {
    demo(s);
    // A word longer than the box (a URL, a token): it has to break mid-word.
    let text = "Can you check this token: hhhkjjjjjkzkdkfkkddnjdkdkdjdjskdkdndhhhkjjjjjkzkdkfkkddnjdkdkdjdjskdkdnd and tell me what it is?";
    s.composer = rune::TextEdit::new(text);
    s.composer.focused = true;
}

fn search(s: &mut State) {
    demo(s);
    s.filter = rune::TextEdit::new("lisbon");
    s.h.search("lisbon");
    let id = s.h.pending_ids().into_iter().max().unwrap();
    s.h.on_inbound(Inbound::Http { id, result: Some(Ok(json!({"results": [
        {"id": "s5", "title": "Flight options to Lisbon", "snippet": "…cheapest >>>Lisbon<<< flight is…", "source": "telegram"},
        {"id": "s9", "title": "Weekend plans", "snippet": "maybe a trip to >>>Lisbon<<< in March", "source": "whatsapp"},
    ]}))) });
    s.h.set_archived("s3", true); // shows the Undo banner
}

fn rename(s: &mut State) {
    demo(s);
    s.start_rename("s2");
}

fn cron(s: &mut State) {
    connected(s);
    s.open_cron();
    let id = s.h.last_id(); // cron.manage list
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"success": true, "count": 3, "jobs": [
        {"job_id": "a1", "name": "Morning briefing", "schedule": "0 8 * * *", "prompt_preview": "Summarise my calendar, the weather and unread email for today.",
         "deliver": "whatsapp", "enabled": true, "next_run_at": "2026-12-07T08:00:00+00:00", "last_run_at": "2026-12-06T08:00:01+00:00", "last_status": "ok"},
        {"job_id": "b2", "name": "Backup check", "schedule": "every 6h", "prompt_preview": "Check the last restic snapshot is under 6 hours old.",
         "deliver": "local", "enabled": true, "next_run_at": "2026-12-06T12:00:00+00:00", "last_status": "error", "last_error": "restic: repository locked"},
        {"job_id": "c3", "name": "Weekly digest", "schedule": "0 18 * * 5", "prompt_preview": "Digest of this week's GitHub notifications.", "deliver": "telegram", "enabled": false, "state": "paused"},
    ]}}));
    // Runs of a deleted task: one that never got a message (hidden), and one with no title whose
    // preview is Hermes' cron preamble (named by its time instead).
    let row = |id: &str, preview: &str, count| crate::hermes::SessionRow {
        id: id.into(), title: String::new(), preview: preview.into(), source: "cron".into(), started_at: 1_765_000_000.0, message_count: count,
    };
    s.h.sessions.push(row("c6", "", 0));
    s.h.sessions.push(row("c7", "[IMPORTANT: You are running as a scheduled cron job. There is no user present", 4));
    s.cron_form.open = true;
    s.cron_form.name = rune::TextEdit::new("Plant watering reminder");
    s.cron_form.schedule = rune::TextEdit::new("0 19 * * 2,5");
}

fn skills(s: &mut State) {
    connected(s);
    s.open_skills();
    let id = s.h.last_id(); // GET /api/skills
    let skill = |name: &str, desc: &str, cat: &str, on: bool, prov: &str, usage: u64| {
        json!({"name": name, "description": desc, "category": cat, "enabled": on, "locked": false, "usage": usage, "provenance": prov})
    };
    s.h.on_inbound(Inbound::Http { id, result: Some(Ok(json!([
        skill("claude-code", "Delegate coding to Claude Code CLI (features, PRs).", "autonomous-ai-agents", true, "bundled", 4),
        skill("codex", "Delegate coding to OpenAI Codex CLI (features, PRs).", "autonomous-ai-agents", false, "bundled", 0),
        skill("homelab-health-watchdog", "Check disks, containers and backups on the homelab and report anything off.", "devops", true, "agent", 12),
        skill("tailscale-funnel-public-service", "Expose a local service publicly through Tailscale Funnel.", "devops", true, "agent", 1),
        skill("email-inbox-triage", "Sort unread mail into act / read / archive and draft replies.", "email", true, "hub", 7),
        skill("himalaya", "Read and send email from the terminal with himalaya.", "email", true, "bundled", 0),
        skill("obsidian", "Read and write notes in an Obsidian vault.", "note-taking", false, "bundled", 0),
        skill("docx", "Create and edit Word documents.", "productivity", true, "bundled", 3),
        skill("notion", "Search and update Notion pages and databases.", "productivity", false, "bundled", 0),
        skill("pdf", "Read, merge, split and fill PDFs.", "productivity", true, "bundled", 9),
        skill("arxiv", "Search arXiv and summarise papers.", "research", true, "bundled", 2),
        skill("sheerid-verification-triage", "", "", true, "external", 0),
    ]))) });
}

/// A turn in progress: the agent's task list (open), two workers (one done), context at 72%.
fn progress(s: &mut State) {
    exchanges(s);
    s.h.send("tidy the whole scripts folder".into());
    event(s, "message.start", "rt-1", json!({}));
    event(s, "todo.updated", "rt-1", json!({"revision": 3, "todos": [
        {"id": "1", "content": "List the scripts and what each does", "status": "completed"},
        {"id": "2", "content": "Make every script start with set -euo pipefail", "status": "in_progress"},
        {"id": "2a", "content": "backup.sh", "status": "completed", "parent": "2"},
        {"id": "2b", "content": "rotate-logs.sh", "status": "in_progress", "parent": "2"},
        {"id": "3", "content": "Run shellcheck on all of them", "status": "pending"},
    ]}));
    event(s, "subagent.start", "rt-1", json!({"subagent_id": "sa-1", "goal": "Check rotate-logs.sh with shellcheck", "task_index": 0, "task_count": 2}));
    event(s, "subagent.tool", "rt-1", json!({"subagent_id": "sa-1", "goal": "Check rotate-logs.sh with shellcheck", "tool_name": "terminal", "text": "shellcheck rotate-logs.sh"}));
    event(s, "subagent.start", "rt-1", json!({"subagent_id": "sa-2", "goal": "Summarise what deploy.sh does", "task_index": 1, "task_count": 2}));
    event(s, "subagent.complete", "rt-1", json!({"subagent_id": "sa-2", "goal": "Summarise what deploy.sh does", "status": "completed", "summary": "It rsyncs build/ to the web host", "duration_seconds": 14.2}));
    event(s, "session.usage", "rt-1", json!({"usage": {"context_used": 92000, "context_max": 128000, "context_percent": 72}}));
    s.todos_open = true;
}

/// Two files picked for the next message.
fn attach(s: &mut State) {
    exchanges(s);
    s.attachments = vec![
        crate::hermes::Attachment::new("rack-photo.jpg", b"\xff\xd8\xff\xe0 fake jpeg".to_vec()),
        crate::hermes::Attachment::new("disk-report.txt", vec![b'x'; 34_000]),
    ];
    s.composer = rune::TextEdit::new("which of these disks should I replace first?");
}

/// The Hermes Marketplace: featured skills, the official catalog (one installed from the hub,
/// one installing).
fn market(s: &mut State) {
    skills(s);
    s.open_market();
    let sources = s.h.last_id(); // GET /api/skills/hub/sources
    let official = sources - 1; // GET /api/skills/hub/official
    let hub = |name: &str, desc: &str, ident: &str, source: &str, trust: &str, cat: &str, installed: bool| {
        json!({"name": name, "description": desc, "identifier": ident, "source": source, "trust_level": trust, "repo": null, "tags": [], "category": cat, "installed": installed})
    };
    s.h.on_inbound(Inbound::Http { id: official, result: Some(Ok(json!({"skills": [
        hub("1password", "Read secrets from 1Password vaults with the op CLI, without pasting them into chat.", "official/security/1password", "official", "builtin", "security", false),
        hub("bitwarden", "Look up logins and notes in a Bitwarden vault.", "official/security/bitwarden", "official", "builtin", "security", false),
        hub("email-inbox-triage", "Sort unread mail into act / read / archive and draft replies.", "official/email/email-inbox-triage", "official", "builtin", "email", true),
        hub("home-assistant", "Control lights, scenes and sensors through Home Assistant.", "official/smart-home/home-assistant", "official", "builtin", "smart-home", false),
        hub("lambda-labs", "Rent GPUs on Lambda Labs and run training jobs there.", "official/mlops/lambda-labs", "official", "builtin", "mlops", false),
        hub("modal", "Run Python functions and batch jobs on Modal.", "official/mlops/modal", "official", "builtin", "mlops", false),
    ]}))) });
    s.h.on_inbound(Inbound::Http { id: sources, result: Some(Ok(json!({"sources": [], "index_available": true, "featured": [
        hub("home-assistant", "Control lights, scenes and sensors through Home Assistant.", "official/smart-home/home-assistant", "official", "builtin", "smart-home", false),
        hub("youtube-digest", "Summarise a YouTube video or a whole channel's week of uploads.", "skills-sh/acme/youtube-digest", "skills-sh", "community", "", false),
    ], "installed": {"official/email/email-inbox-triage": {"name": "email-inbox-triage", "trust_level": "builtin", "scan_verdict": "safe"}}}))) });
    let x = s.h.market.official.iter().find(|x| x.name == "1password").unwrap().clone();
    s.h.market_install(&x);
}

fn models(s: &mut State) {
    demo(s);
    s.model_menu = true;
}

/// A finished chat with a draft in the composer: the arrow is live.
fn idle(s: &mut State) {
    demo(s);
    event(s, "message.delta", "rt-1", json!({"text": "Done. Link: https://www.example.com/calendar/event?eid=MmFjOTRnZWttOXEwaDcwOGduNXBmb2cwaTAgNzI5NDgxZjVkYzBhNzQ3N2NlMjc3YTcyOWEyODkxZjZmE4NjkyNGQ
"}));
    s.h.chats.get_mut("s1").unwrap().running = false;
    s.composer = rune::TextEdit::new("looks good, ship it");
}

/// A newer release is out: the sidebar's update card.
fn update(s: &mut State) {
    demo(s);
    s.update = crate::Update::Available(release());
}

/// An update downloading.
fn updating(s: &mut State) {
    demo(s);
    s.update = crate::Update::Downloading(release(), 42);
}

fn release() -> crate::update::Release {
    crate::update::Release { version: "0.5.0".into(), page: "https://github.com/fpanizza1/talaria/releases".into(), asset: None }
}

/// A newer Hermes release is out on the connected backend: the sidebar's Hermes update card.
fn hermes_update(s: &mut State) {
    demo(s);
    s.h.hermes_update = crate::hermes::HermesUpdate::Available(hermes_release());
}

/// Hermes is installing its update on the backend.
fn hermes_updating(s: &mut State) {
    demo(s);
    s.h.hermes_update = crate::hermes::HermesUpdate::Updating {
        release: hermes_release(),
        action_id: Some("demo-act".into()),
        detail: "Installing update…".into(),
    };
}

fn hermes_release() -> crate::hermes::HermesRelease {
    crate::hermes::HermesRelease {
        key: "1.0.3".into(),
        current: "1.0.2".into(),
        target: Some("1.0.3".into()),
        behind: Some(4),
        channel: Some("stable".into()),
        branch: None,
        can_apply: true,
        command: "hermes update".into(),
        message: None,
    }
}

/// Slash commands: two that ran (one printed, one failed) and the completions for `/mo`.
fn slash(s: &mut State) {
    exchanges(s);
    s.h.send("/usage".into());
    let id = s.h.last_id(); // slash.exec
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"output": "Session tokens: 18,402 in · 2,117 out
Cost so far: $0.071
Context: 9% of 200k"}}));
    s.h.send("/frobnicate".into());
    let id = s.h.last_id();
    feed(s, json!({"jsonrpc": "2.0", "id": id, "error": {"code": 4018, "message": "unknown command: /frobnicate"}}));
    s.composer = rune::TextEdit::new("/mo");
    s.composer.focused = true;
    s.composer_changed();
    let id = s.h.last_id(); // complete.slash
    feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"replace_from": 1, "items": [
        {"text": "model", "display": "/model", "meta": "Switch model for this session", "kind": "command"},
        {"text": "moa", "display": "/moa", "meta": "Mixture-of-agents answer", "kind": "command"},
        {"text": "morning-brief", "display": "/morning-brief", "meta": "Summarise calendar, mail and news", "kind": "skill"},
    ]}}));
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime, TouchPhase};

    /// A phone: its size and density, system bars, and a scene.
    fn phone_on(scene: fn(&mut State)) -> Runtime<State> {
        let net = crate::net::Net::start(|_| {});
        let mut rt = Runtime::new(crate::new_state(net, crate::config::Config::default()), crate::view, (393.0, 873.0), Env::new(true, 2.75));
        rt.set_touch_controls(true);
        rt.set_safe_area([28.0, 0.0, 24.0, 0.0]);
        scene(&mut rt.state);
        settle(&mut rt);
        rt
    }

    /// A phone: its size and density, system bars, and a finished chat.
    fn phone() -> Runtime<State> { phone_on(exchanges) }

    fn settle(rt: &mut Runtime<State>) {
        for _ in 0..5 {
            rt.frame(0.016);
        }
    }

    fn hold(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.touch(1, TouchPhase::Started, x, y, 0.0);
        for _ in 0..50 {
            rt.frame(0.016);
        }
        rt.touch(1, TouchPhase::Ended, x, y, 0.81);
        settle(rt);
    }

    fn tap(rt: &mut Runtime<State>, (x, y): (f32, f32)) {
        rt.touch(2, TouchPhase::Started, x, y, 1.0);
        rt.frame(0.016);
        rt.touch(2, TouchPhase::Ended, x, y, 1.05);
        settle(rt);
    }

    fn escape(rt: &mut Runtime<State>) {
        rt.key(rune::KeyEvent { key: rune::Key::Escape, mods: rune::Mods::default() });
        settle(rt);
    }

    fn at(rt: &Runtime<State>, key: &str) -> (f32, f32) {
        rt.find(key).unwrap_or_else(|| panic!("no {key} on screen"))
    }

    #[test]
    fn long_press_menu_closes_on_tap_outside_and_back() {
        for msg in ["msg/s1/0", "msg/s1/2", "msg/s1/4"] {
            let mut rt = phone();
            let p = at(&rt, msg);
            hold(&mut rt, p);
            assert!(rt.state.msg_menu.is_some(), "a long press on {msg} opens its menu");
            tap(&mut rt, (20.0, 820.0));
            assert!(rt.state.msg_menu.is_none(), "a tap outside closes {msg}'s menu");

            hold(&mut rt, p);
            assert!(rt.state.msg_menu.is_some());
            escape(&mut rt);
            assert!(rt.state.msg_menu.is_none(), "Back closes {msg}'s menu");
        }
    }

    #[test]
    fn long_press_menu_item_runs() {
        let mut rt = phone();
        let p = at(&rt, "msg/s1/0");
        hold(&mut rt, p);
        // Copy, then Edit.
        let edit = at(&rt, "chat-menu-item1");
        tap(&mut rt, edit);
        assert!(rt.state.msg_menu.is_none(), "picking an item closes the menu");
        assert_eq!(rt.state.editing, Some(("s1".to_owned(), 0)), "Edit opens the message for editing");
    }

    /// Typing `/mo` lists the completions over the composer; a tap on one puts it in.
    #[test]
    fn slash_completion_tap_fills_the_composer() {
        let mut rt = phone_on(slash);
        let (_, list_y) = at(&rt, "slash/0");
        let (_, composer_y) = at(&rt, "composer");
        assert!(list_y < composer_y, "the list sits above the composer");
        let p = at(&rt, "slash/0");
        tap(&mut rt, p);
        assert_eq!(rt.state.composer.text, "/model ");
        // The commands that ran show as lines, the failure with its error.
        let items = &rt.state.h.chats["s1"].items;
        assert!(items.iter().any(|i| matches!(i, crate::hermes::Item::Command { text, done: true, error: false, .. } if text == "/usage")));
        assert!(items.iter().any(|i| matches!(i, crate::hermes::Item::Command { text, error: true, .. } if text == "/frobnicate")));
    }

    /// A tap on a link in a reply asks the system to open it, a bare `www.` one too.
    #[test]
    fn tapping_a_link_opens_it() {
        for (reply, want) in [("[Docs](https://example.com/docs)", "https://example.com/docs"), ("www.example.org", "http://www.example.org")] {
            let mut rt = phone();
            let items = &mut rt.state.h.chats.get_mut("s1").unwrap().items;
            items.push(crate::hermes::Item::User { text: "link?".into(), row_id: None, files: Vec::new() });
            items.push(crate::hermes::Item::Assistant { text: reply.into(), streaming: false });
            rt.invalidate();
            settle(&mut rt);
            let ([x, y, _, h], _) = rt.presented("item/s1/6").expect("the reply is on screen");
            tap(&mut rt, (x + 12.0, y + h / 2.0));
            assert_eq!(rt.take_url_requests(), vec![want.to_owned()], "tapping {reply:?}");
        }
    }

    /// `MEDIA:<path>` in an assistant reply renders as an inline clickable file chip (icon + name)
    /// that starts a download on press; inline code stays literal.
    #[test]
    fn inline_media_chips_render_and_start_downloads() {
        let mut rt = desktop(demo);
        let items = &mut rt.state.h.chats.get_mut("s1").unwrap().items;
        items.push(crate::hermes::Item::User { text: "send the report".into(), row_id: None, files: Vec::new() });
        items.push(crate::hermes::Item::Assistant {
            text: r#"Here is MEDIA:/home/user/quarterly-report.pdf and MEDIA:"/tmp/rack photo.png" (not `MEDIA:/tmp/code.txt`)."#.into(),
            streaming: false,
        });
        rt.invalidate();
        settle(&mut rt);

        let chips: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("media/")))
            .collect();
        assert_eq!(chips.len(), 2, "two inline MEDIA chips, skipping inline code");
        assert_eq!(chips[0].role, "button");
        assert_eq!(chips[0].label.as_deref(), Some("Download quarterly-report.pdf"));
        assert_eq!(chips[1].label.as_deref(), Some("Download rack photo.png"));

        let r = chips[0].rect;
        tap(&mut rt, (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5));
        assert_eq!(
            rt.state.downloads.get("/home/user/quarterly-report.pdf"),
            Some(&crate::FileDownload::Active(0)),
            "clicking the inline chip starts downloading its remote path"
        );
    }

    /// A scene on a desktop-sized window.
    fn desktop(scene: fn(&mut State)) -> Runtime<State> {
        let net = crate::net::Net::start(|_| {});
        let mut rt = Runtime::new(crate::new_state(net, crate::config::Config::default()), crate::view, (1200.0, 800.0), Env::new(false, 1.0));
        scene(&mut rt.state);
        settle(&mut rt);
        rt
    }

    /// The calls sent since `from`, as (id, method, params).
    fn calls(rt: &Runtime<State>, from: usize) -> Vec<(u64, String, Value)> {
        rt.state.h.sent[from..]
            .iter()
            .map(|f| (f["id"].as_u64().unwrap(), f["method"].as_str().unwrap().to_owned(), f["params"].clone()))
            .collect()
    }

    fn answer(rt: &mut Runtime<State>, id: u64, result: Value) {
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": id, "result": result})));
        });
        settle(rt);
    }

    /// Enter in the composer sends, Shift+Enter breaks the line, and offline the draft stays.
    #[test]
    fn enter_sends_and_shift_enter_breaks_the_line() {
        let enter = |rt: &mut Runtime<State>, shift: bool| {
            let mut ev = rune::KeyEvent::from(rune::Key::Enter);
            ev.mods.shift = shift;
            rt.key(ev);
            settle(rt);
        };
        // A live chat, so the message goes straight out.
        let mut rt = desktop(attach);
        rt.state.attachments.clear();
        rt.update(|s, _| s.set_composer("Hola".into()));
        rt.state.composer.focused = true;
        rt.invalidate();
        settle(&mut rt);
        let from = rt.state.h.sent.len();

        enter(&mut rt, true);
        assert_eq!(rt.state.composer.text, "Hola\n");
        assert_eq!(rt.state.h.sent.len(), from, "Shift+Enter doesn't send");

        let conn = std::mem::replace(&mut rt.state.h.conn, crate::hermes::Conn::Idle);
        enter(&mut rt, false);
        assert_eq!(rt.state.composer.text, "Hola\n", "offline, the draft stays");
        rt.state.h.conn = conn;

        enter(&mut rt, false);
        assert_eq!(rt.state.composer.text, "");
        let sent = calls(&rt, from);
        assert_eq!(sent.len(), 1);
        assert_eq!((sent[0].1.as_str(), &sent[0].2["text"]), ("prompt.submit", &json!("Hola")));
    }

    #[test]
    fn attachments_go_up_before_the_message() {
        let mut rt = desktop(attach);
        for key in ["attachments", "att/0", "att/1", "attach"] {
            assert!(rt.find(key).is_some(), "{key} on screen");
        }
        assert!(rt.state.attachments[0].image && !rt.state.attachments[1].image, "a JPEG is an image, a text file isn't");
        let from = rt.state.h.sent.len();
        rt.update(|s, tx| s.send(tx));
        settle(&mut rt);
        assert!(rt.state.attachments.is_empty(), "sent with the message");
        let sent = calls(&rt, from);
        assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["image.attach_bytes", "file.attach"], "uploads first, no submit yet");
        assert_eq!(sent[0].2["session_id"], "rt-1");
        assert_eq!(sent[0].2["filename"], "rack-photo.jpg");
        assert!(sent[1].2["data_url"].as_str().unwrap().starts_with("data:application/octet-stream;base64,"));
        let user = rt.state.h.chats["s1"].items.iter().rev().find_map(|i| match i {
            crate::hermes::Item::User { files, .. } => Some(files.clone()),
            _ => None,
        });
        assert_eq!(user.unwrap(), ["rack-photo.jpg", "disk-report.txt"], "the bubble lists them");

        answer(&mut rt, sent[1].0, json!({"attached": true, "name": "disk-report.txt", "path": "/x", "ref_path": "uploads/disk-report.txt", "ref_text": "@file:uploads/disk-report.txt", "uploaded": true}));
        assert_eq!(rt.state.h.sent.len(), from + 2, "waits for the image too");
        answer(&mut rt, sent[0].0, json!({"attached": true, "path": "/img.jpg", "count": 1}));
        let submit = calls(&rt, from + 2);
        assert_eq!(submit.len(), 1);
        assert_eq!(submit[0].1, "prompt.submit");
        assert_eq!(submit[0].2["text"], "which of these disks should I replace first?\n\n@file:uploads/disk-report.txt");
    }

    #[test]
    fn a_failed_upload_fails_the_turn_without_sending() {
        let mut rt = desktop(attach);
        let from = rt.state.h.sent.len();
        rt.update(|s, tx| s.send(tx));
        settle(&mut rt);
        let sent = calls(&rt, from);
        answer(&mut rt, sent[0].0, json!({"attached": true}));
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": sent[1].0, "error": {"code": 5028, "message": "disk full"}})));
        });
        settle(&mut rt);
        assert_eq!(rt.state.h.sent.len(), from + 2, "no prompt.submit");
        let chat = &rt.state.h.chats["s1"];
        assert!(!chat.running);
        assert!(matches!(chat.items.last(), Some(crate::hermes::Item::Error(e)) if e.contains("disk full")));
    }

    #[test]
    fn a_new_chat_uploads_once_it_exists() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.attachments = vec![crate::hermes::Attachment::new("a.png", b"\x89PNG\r\n\x1a\n....".to_vec())];
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").expect("a session is created")["id"].as_u64().unwrap();
        let from = rt.state.h.sent.len();
        answer(&mut rt, create, json!({"session_id": "rt-9", "stored_session_id": "s9", "info": {}}));
        let sent = calls(&rt, from);
        assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["image.attach_bytes"]);
        assert_eq!(sent[0].2["session_id"], "rt-9");
        answer(&mut rt, sent[0].0, json!({"attached": true}));
        let submit = calls(&rt, from + 1);
        assert_eq!(submit[0].1, "prompt.submit");
        assert_eq!(submit[0].2["text"], "(image attached)", "an image alone still makes a turn");
    }

    #[test]
    fn the_session_socket_gets_a_submission_id_and_the_sidecar_does_not() {
        for (canonical, snapshot) in [
            (false, json!({"session_id": "rt-9", "stored_session_id": "s9", "info": {}})),
            (true, json!({"session_id": "rt-9", "stored_session_id": "s9", "subscription_id": "sub-1", "execution_generation": 0, "info": {}})),
        ] {
            let mut rt = desktop(connected);
            rt.update(|s, tx| {
                s.open(None);
                s.composer = rune::TextEdit::new("Hola");
                s.send(tx);
            });
            settle(&mut rt);
            let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").expect("a session is created")["id"].as_u64().unwrap();
            let from = rt.state.h.sent.len();
            answer(&mut rt, create, snapshot);
            let submit = calls(&rt, from);
            assert_eq!(submit[0].1, "prompt.submit");
            let id = submit[0].2.get("submission_id").and_then(Value::as_str);
            assert_eq!(id.is_some_and(|i| !i.is_empty()), canonical, "{:?}", submit[0].2);
        }
    }

    #[test]
    fn a_session_socket_turn_queues_a_notice() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.composer = rune::TextEdit::new("Hola");
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").unwrap()["id"].as_u64().unwrap();
        answer(&mut rt, create, json!({"session_id": "rt-9", "stored_session_id": "s9",
            "subscription_id": "sub-1", "execution_generation": 3, "info": {}}));
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "message.complete", "session_id": "s9", "execution_generation": 4,
            "payload": {"text": "Listo.", "status": "complete"}}})));
        assert_eq!(rt.state.h.notices, vec![("s9".into(), String::new(), "Listo.".into())]);
    }

    #[test]
    fn a_new_chat_is_created_with_the_apps_launch_label() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.composer = rune::TextEdit::new("Hola");
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").expect("a session is created");
        assert_eq!(create["params"], json!({"source": "tui"}));
    }

    #[test]
    fn a_turn_in_a_listed_chat_queues_a_notice_even_before_it_is_opened() {
        let mut rt = desktop(connected);
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "message.complete", "session_id": "s2", "payload": {"text": "Dinner is planned."}}})));
        assert_eq!(rt.state.h.notices, vec![("s2".into(), String::new(), "Dinner is planned.".into())]);
    }

    #[test]
    fn a_scheduled_run_still_queues_a_notice() {
        let mut rt = desktop(connected);
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "message.complete", "session_id": "c1", "payload": {"text": "Your briefing."}}})));
        assert_eq!(rt.state.h.notices, vec![("c1".into(), String::new(), "Your briefing.".into())]);
    }

    #[test]
    fn an_approval_request_event_queues_a_notice_and_answers_on_the_session_socket() {
        let mut rt = desktop(exchanges_1_0);
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "approval.request", "session_id": "s1", "execution_generation": 5,
            "payload": {"prompt_id": "p-1", "command": "rm -rf build", "description": "Delete build",
                "choices": ["once", "deny"]}}})));
        assert_eq!(rt.state.h.notices, vec![("s1".into(), "Approval needed".into(), "Delete build".into())]);
        let last = rt.state.h.chats["s1"].items.len() - 1;
        assert!(matches!(&rt.state.h.chats["s1"].items[last], crate::hermes::Item::Approval(a)
            if a.prompt_id.as_deref() == Some("p-1")));
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.answer_approval("s1", last, "once"));
        let sent = calls(&rt, from);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "approval.respond");
        assert_eq!(sent[0].2, json!({"session_id": "s1", "execution_generation": 5,
            "prompt_id": "p-1", "choice": "once"}));
        // The settled event closes the card once, wherever its answer came from.
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "approval.settled", "session_id": "s1",
            "payload": {"prompt_id": "p-1", "execution_generation": 5}}})));
        assert!(matches!(&rt.state.h.chats["s1"].items[last], crate::hermes::Item::Approval(a)
            if a.outcome.as_deref() == Some("once")));
    }

    #[test]
    fn a_clarify_request_event_queues_a_notice_and_answers_on_the_session_socket() {
        let mut rt = desktop(exchanges_1_0);
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {
            "type": "clarify.request", "session_id": "s1", "execution_generation": 6,
            "payload": {"prompt_id": "q-1", "question": "Which environment?",
                "choices": ["staging", "production"]}}})));
        assert_eq!(rt.state.h.notices, vec![("s1".into(), "Hermes has a question".into(), "Which environment?".into())]);
        let last = rt.state.h.chats["s1"].items.len() - 1;
        rt.update(|s, _| {
            if let crate::hermes::Item::Clarify(c) = &mut s.h.chats.get_mut("s1").unwrap().items[last] {
                c.questions[0].answer = rune::TextEdit::new("staging");
            }
        });
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.answer_clarify("s1", last, false));
        let sent = calls(&rt, from);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1, "clarify.respond");
        assert_eq!(sent[0].2, json!({"session_id": "s1", "execution_generation": 6,
            "prompt_id": "q-1", "answer": "staging"}));
    }

    #[test]
    fn a_focused_window_drops_its_notices() {
        let mut rt = desktop(connected);
        rt.state.h.notices.push(("s1".into(), "Done".into(), "All clear.".into()));
        rt.state.post_notices_when_focused(true);
        assert!(rt.state.take_notices(false).is_empty(), "what was read in the app never posts on leaving it");
        rt.state.h.notices.push(("s1".into(), "Done".into(), "All clear.".into()));
        let posted = rt.state.take_notices(false);
        assert_eq!(posted, vec![("s1".into(), "Done".into(), "All clear.".into())]);
        assert!(rt.state.h.notices.is_empty());
    }

    #[test]
    fn stop_names_the_running_generation_on_the_session_socket() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.composer = rune::TextEdit::new("Hola");
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").unwrap()["id"].as_u64().unwrap();
        answer(&mut rt, create, json!({"session_id": "rt-9", "stored_session_id": "s9", "subscription_id": "sub-1", "execution_generation": 3, "info": {}}));
        // The turn started: events name its generation.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "method": "event",
                "params": {"type": "message.start", "session_id": "rt-9", "execution_generation": 4, "payload": {}}})));
        });
        settle(&mut rt);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.stop());
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.interrupt");
        assert_eq!(sent[0].2["execution_generation"], 4);
    }

    fn last_command(rt: &Runtime<State>) -> (String, bool, bool) {
        rt.state.h.chats["s1"].items.iter().rev().find_map(|i| match i {
            crate::hermes::Item::Command { output, error, done, .. } => Some((output.clone(), *error, *done)),
            _ => None,
        }).expect("a command line")
    }

    fn refuse(rt: &mut Runtime<State>, id: u64, error: Value) {
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": id, "error": error})));
        });
        settle(rt);
    }

    fn stored_rows() -> Value {
        json!([
            {"role": "user", "text": "one", "row_id": 11},
            {"role": "assistant", "text": "first", "row_id": 13},
            {"role": "user", "text": "two", "row_id": 14},
            {"role": "assistant", "text": "second", "row_id": 15},
        ])
    }

    /// The two-exchange chat on Hermes 1.0's session socket.
    fn exchanges_1_0(s: &mut State) {
        connected(s);
        s.open(Some("s1".into()));
        let id = s.h.last_id(); // session.resume
        feed(s, json!({"jsonrpc": "2.0", "id": id, "result": {"session_id": "s1", "subscription_id": "sub-1", "revision": 2,
            "execution_generation": 1, "messages": stored_rows(), "info": {}}}));
    }

    #[test]
    fn fork_and_branch_commands_fork_the_chat_here() {
        for (typed, name) in [("/fork", None), ("/branch", None), ("/branch --here", None), ("/branch side quest", Some("side quest"))] {
            let mut rt = desktop(exchanges);
            let from = rt.state.h.sent.len();
            rt.update(|s, _| s.h.send(typed.into()));
            let sent = calls(&rt, from);
            assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["session.branch"], "{typed} never goes to slash.exec");
            assert_eq!(sent[0].2["session_id"], "rt-1");
            assert_eq!(sent[0].2.get("name").and_then(Value::as_str), name);
            assert!(!last_command(&rt).2, "still forking");
            // More turns than are shown (a skill's): the fork keeps them all.
            let mut rows = stored_rows().as_array().unwrap().clone();
            rows.extend([json!({"role": "user", "text": "a skill's prompt"}), json!({"role": "assistant", "text": "its reply"})]);
            let from = rt.state.h.sent.len();
            answer(&mut rt, sent[0].0, json!({"session_id": "rt-2", "stored_session_id": "s1b", "title": "t", "messages": rows}));
            assert!(calls(&rt, from).iter().all(|c| c.1 != "session.undo"));
            assert_eq!(rt.state.h.chats["s1b"].turns(), 3);
            assert_eq!(rt.state.h.selected.as_deref(), Some("s1b"));
            assert_eq!(last_command(&rt), ("Forked into a new chat".into(), false, true));
        }
    }

    #[test]
    fn a_refused_fork_command_says_so_on_its_line() {
        let mut rt = desktop(exchanges);
        rt.update(|s, _| s.h.send("/fork".into()));
        let id = rt.state.h.last_id();
        refuse(&mut rt, id, json!({"code": 5000, "message": "no room"}));
        assert_eq!(last_command(&rt), ("Couldn't fork the chat: no room".into(), true, true));
        assert!(!rt.state.h.forking);
    }

    #[test]
    fn the_session_socket_forks_with_a_fenced_mutation() {
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.send("/fork side quest".into()));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.mutate");
        let p = &sent[0].2;
        assert_eq!((p["operation"].as_str(), p["expected_revision"].as_i64(), p["expected_generation"].as_i64()), (Some("branch"), Some(2), Some(1)));
        assert_eq!(p["payload"], json!({"title": "side quest"}));
        // A stale fence: resent once, then the refusal stands.
        let stale = json!({"code": 4001, "message": "revision_conflict", "data": {"reason": "revision_conflict", "revision": 5, "execution_generation": 3}});
        refuse(&mut rt, sent[0].0, stale);
        let again = calls(&rt, from + 1);
        assert_eq!((again[0].2["expected_revision"].as_i64(), again[0].2["expected_generation"].as_i64()), (Some(5), Some(3)));
        assert_ne!(again[0].2["request_id"], p["request_id"]);
        let from = rt.state.h.sent.len();
        answer(&mut rt, again[0].0, json!({"session_id": "s1", "operation": "branch", "revision": 6, "branched_session_id": "s1b", "copied_messages": 4}));
        assert_eq!(last_command(&rt), ("Forked into a new chat".into(), false, true));
        assert_eq!(rt.state.h.selected.as_deref(), Some("s1b"));
        assert!(!rt.state.h.forking);
        assert!(calls(&rt, from).iter().any(|c| c.1 == "session.resume" && c.2["session_id"] == "s1b"), "the new chat loads");
    }

    #[test]
    fn the_session_socket_forks_part_way_at_a_stored_row() {
        let mut rt = desktop(exchanges_1_0);
        for (keep, payload) in [(1, json!({"through_message_id": 13})), (2, json!({}))] {
            let from = rt.state.h.sent.len();
            rt.update(|s, _| s.h.fork("s1", keep));
            let read = calls(&rt, from);
            assert_eq!(read[0].1, "session.resume");
            answer(&mut rt, read[0].0, json!({"session_id": "s1", "subscription_id": "sub-1", "revision": 8, "execution_generation": 4, "messages": stored_rows()}));
            let sent = calls(&rt, from + 1);
            assert_eq!((sent[0].1.as_str(), &sent[0].2["payload"], sent[0].2["expected_revision"].as_i64()), ("session.mutate", &payload, Some(8)));
            refuse(&mut rt, sent[0].0, json!({"code": 4001, "message": "session_busy"}));
            assert!(!rt.state.h.forking);
        }
    }

    fn snapshot(rows: Value) -> Value {
        json!({"session_id": "s1", "subscription_id": "sub-1", "revision": 8, "execution_generation": 4, "messages": rows, "info": {}})
    }

    #[test]
    fn the_session_socket_rewinds_to_a_stored_row() {
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.rewind_to("s1", 1)); // after the first reply
        assert!(rt.state.h.chats["s1"].rewinding);
        let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, snapshot(stored_rows()));
        let sent = calls(&rt, from);
        assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["session.resume", "session.mutate"]);
        let p = &sent[1].2;
        assert_eq!((p["operation"].as_str(), &p["payload"], p["expected_revision"].as_i64()), (Some("rewind"), &json!({"target_message_id": 14}), Some(8)));
        answer(&mut rt, sent[1].0, json!({"session_id": "s1", "operation": "rewind", "revision": 9, "execution_generation": 5, "rewound_count": 2}));
        let chat = &rt.state.h.chats["s1"];
        assert_eq!((chat.turns(), chat.rewinding), (1, false));
    }

    #[test]
    fn the_session_socket_edits_with_a_rewind_then_a_plain_send() {
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.edit("s1", 2, "two, again"));
        let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, snapshot(stored_rows()));
        let rewind = calls(&rt, from + 1);
        assert_eq!(rewind[0].2["payload"], json!({"target_message_id": 14}));
        assert!(rewind.iter().all(|c| c.1 != "prompt.submit"), "the send waits for the cut");
        let from = rt.state.h.sent.len();
        answer(&mut rt, rewind[0].0, json!({"session_id": "s1", "operation": "rewind", "revision": 9, "execution_generation": 5}));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "prompt.submit");
        let mut keys: Vec<&str> = sent[0].2.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, ["session_id", "submission_id", "text"], "no truncation keys there");
        assert_eq!(sent[0].2["text"], "two, again");
    }

    #[test]
    fn a_cut_of_a_chat_that_changed_elsewhere_is_refused() {
        let mut rows = stored_rows().as_array().unwrap().clone();
        rows.push(json!({"role": "user", "text": "from another device", "row_id": 16}));
        for act in [|s: &mut State| s.rewind_to("s1", 1), |s: &mut State| s.h.edit("s1", 2, "mine"), |s: &mut State| s.fork_at("s1", 1)] {
            let mut rt = desktop(exchanges_1_0);
            let from = rt.state.h.sent.len();
            rt.update(move |s, _| act(s));
            let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, snapshot(json!(rows)));
            let sent = calls(&rt, from);
            assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["session.resume", "session.resume"], "nothing is cut; the chat reloads");
            answer(&mut rt, sent[1].0, snapshot(json!(rows)));
            let chat = &rt.state.h.chats["s1"];
            assert_eq!((chat.turns(), chat.rewinding, chat.running, rt.state.h.forking), (3, false, false, false));
        }
    }

    fn methods(rt: &Runtime<State>, from: usize) -> Vec<String> { calls(rt, from).into_iter().map(|c| c.1).collect() }

    /// A message sent while a rewind is on the wire goes after it, or the rewind would drop it.
    #[test]
    fn a_message_waits_for_the_rewind() {
        let mut rt = desktop(exchanges);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| {
            s.h.rewind("s1", 0);
            s.h.send("instead".into());
        });
        assert_eq!(methods(&rt, from), ["session.undo"]);
        let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, json!({"removed": 2}));
        assert_eq!(methods(&rt, from), ["session.undo", "session.undo"]);
        let id = calls(&rt, from)[1].0;
        answer(&mut rt, id, json!({"removed": 2}));
        let last = calls(&rt, from).pop().unwrap();
        assert_eq!((last.1.as_str(), &last.2["text"]), ("prompt.submit", &json!("instead")));

        // Hermes 1.0: an edit reads the chat, rewinds it, then sends; the next message follows.
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| {
            s.h.edit("s1", 0, "one, again");
            s.h.send("and two".into());
        });
        assert_eq!(methods(&rt, from), ["session.resume"]);
        let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, snapshot(stored_rows()));
        assert_eq!(methods(&rt, from), ["session.resume", "session.mutate"]);
        let id = calls(&rt, from)[1].0;
        answer(&mut rt, id, json!({"revision": 9}));
        let texts: Vec<Value> = calls(&rt, from)[2..].iter().map(|c| c.2["text"].clone()).collect();
        assert_eq!(texts, [json!("one, again"), json!("and two")]);
    }

    /// Reconnecting reloads the chat: a message the backend never got goes back in the composer
    /// and is named in the chat; one it did get isn't.
    #[test]
    fn a_message_the_connection_dropped_under_is_kept() {
        for arrived in [false, true] {
            let mut rt = desktop(exchanges);
            rt.update(|s, _| {
                s.h.send("precious".into());
                s.on_inbound(Inbound::Disconnected { reason: "gone".into(), retry_in: Some(std::time::Duration::ZERO) });
                s.on_inbound(Inbound::Connected);
            });
            let resume = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.resume").unwrap()["id"].as_u64().unwrap();
            let mut rows = stored_rows().as_array().unwrap().clone();
            if arrived {
                rows.push(json!({"role": "user", "text": "precious"}));
            }
            answer(&mut rt, resume, json!({"session_id": "rt-2", "messages": rows}));
            assert_eq!(rt.state.composer.text, if arrived { "" } else { "precious" });
            let named = rt.state.h.chats["s1"].items.iter().any(|i| matches!(i, crate::hermes::Item::Error(e) if e.ends_with("precious")));
            assert_eq!(named, !arrived);
        }
    }

    #[test]
    fn a_dropped_connection_unlocks_the_task_form() {
        let mut rt = desktop(connected);
        rt.update(|s, _| {
            s.h.cron_add("t", "daily", "p", "");
            s.on_inbound(Inbound::Disconnected { reason: "gone".into(), retry_in: Some(std::time::Duration::ZERO) });
        });
        assert!(!rt.state.h.cron.adding && rt.state.h.cron.add_error.is_some());
    }

    #[test]
    fn a_refused_edit_gives_the_text_back() {
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.edit("s1", 0, "one, again"));
        let id = calls(&rt, from)[0].0;
        answer(&mut rt, id, snapshot(stored_rows()));
        let id = calls(&rt, from + 1)[0].0;
        refuse(&mut rt, id, json!({"code": 4001, "message": "invalid_params", "data": {"field": "target_message_id", "detail": "compacted: summarized"}}));
        assert_eq!(rt.state.composer.text, "one, again");
        assert_eq!(rt.state.h.toast.as_ref().unwrap().text, "Couldn't edit the message: Hermes has summarized that part of the chat");
    }

    #[test]
    fn a_skill_counts_as_a_turn() {
        let mut rt = desktop(exchanges);
        rt.update(|s, _| s.h.send("/someskill".into()));
        let id = rt.state.h.last_id();
        answer(&mut rt, id, json!({"type": "skill", "message": "expanded skill prompt"}));
        assert_eq!(rt.state.h.chats["s1"].turns(), 3);
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "method": "event",
                "params": {"type": "message.complete", "session_id": "rt-1", "payload": {"text": "skill reply"}}})));
        });
        settle(&mut rt);
        let last = rt.state.h.chats["s1"].items.len() - 1;
        assert!(matches!(&rt.state.h.chats["s1"].items[last], crate::hermes::Item::Assistant { text, .. } if text == "skill reply"));
        rt.update(move |s, _| s.fork_at("s1", last));
        let id = rt.state.h.last_id();
        let mut rows = stored_rows().as_array().unwrap().clone();
        rows.extend([json!({"role": "user", "text": "expanded skill prompt"}), json!({"role": "assistant", "text": "skill reply"})]);
        let from = rt.state.h.sent.len();
        answer(&mut rt, id, json!({"session_id": "rt-2", "stored_session_id": "s1b", "title": "t", "messages": rows}));
        assert!(calls(&rt, from).iter().all(|c| c.1 != "session.undo"), "the fork keeps the skill's turn");
    }

    #[test]
    fn stop_command_stops_the_reply_and_the_background_work() {
        let mut rt = desktop(exchanges_1_0);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.send("/stop".into()));
        let sent = calls(&rt, from);
        assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["process.stop"], "an idle chat has no reply to interrupt");
        assert_eq!(sent[0].2, json!({"session_id": "s1"}));
        answer(&mut rt, sent[0].0, json!({"killed": 0, "delegations": 0}));
        assert_eq!(last_command(&rt).0, "Nothing was running");

        rt.update(|s, _| s.h.send("hello".into()));
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.send("/stop".into()));
        let sent = calls(&rt, from);
        assert_eq!(sent.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["session.interrupt", "process.stop"]);
        assert_eq!(sent[0].2["execution_generation"], 1);
        answer(&mut rt, sent[1].0, json!({"killed": 2, "delegations": 1}));
        assert_eq!(last_command(&rt).0, "Stopped the reply, 2 background processes, 1 worker");
    }

    #[test]
    fn stop_command_on_the_sidecar_never_reaches_other_chats() {
        let mut rt = desktop(exchanges);
        rt.update(|s, _| s.h.send("hello".into()));
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.send("/stop".into()));
        assert_eq!(calls(&rt, from).iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), ["session.interrupt"]);
        assert_eq!(last_command(&rt), ("Stopped the reply".into(), false, true));
    }

    #[test]
    fn an_unsupported_command_reads_as_a_sentence() {
        let mut rt = desktop(exchanges);
        rt.update(|s, _| s.h.send("/mcp".into()));
        let id = rt.state.h.last_id();
        refuse(&mut rt, id, json!({"code": 4000, "message": "unsupported_command"}));
        assert_eq!(last_command(&rt), ("/mcp isn't available in this app".into(), true, true));
        rt.update(|s, _| s.h.send("/worktree".into()));
        let id = rt.state.h.last_id();
        refuse(&mut rt, id, json!({"code": 4000, "message": "unsupported_command", "data": {"detail": "Start in a fresh worktree with `hermes -w`."}}));
        assert_eq!(last_command(&rt).0, "/worktree isn't available in this app. Start in a fresh worktree with `hermes -w`.");
    }

    #[test]
    fn a_long_model_name_leaves_the_send_button_on_screen() {
        let mut rt = phone();
        rt.update(|s, _| s.h.chats.get_mut("s1").unwrap().model = Some(("openrouter".into(), "deepseek/deepseek-v4.1-flash-1017-preview-extended-context".into())));
        settle(&mut rt);
        let ([bx, _, bw, _], _) = rt.presented("composer-action").expect("the send button is drawn");
        let ([cx, _, cw, _], _) = rt.presented("composer").unwrap();
        assert!(bx + bw <= cx + cw + 14.0, "send button ends at {}, past the message box ({})", bx + bw, cx + cw + 14.0);
        assert!(bw >= 24.0, "send button keeps its size ({bw})");
    }

    #[test]
    fn the_session_socket_switches_models_with_a_fenced_mutation() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.composer = rune::TextEdit::new("Hola");
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").unwrap()["id"].as_u64().unwrap();
        answer(&mut rt, create, json!({"session_id": "rt-9", "stored_session_id": "s9", "subscription_id": "sub-1",
            "revision": 2, "execution_generation": 1, "info": {"model": "deepseek-flash", "provider": "deepseek"}}));
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.pick_model("openrouter", "anthropic/claude-sonnet-5.5"));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.mutate");
        let p = &sent[0].2;
        assert_eq!((p["operation"].as_str(), p["expected_revision"].as_i64(), p["expected_generation"].as_i64()), (Some("model"), Some(2), Some(1)));
        assert_eq!(p["payload"], json!({"model": "anthropic/claude-sonnet-5.5", "provider": "openrouter"}));
        assert!(p["request_id"].as_str().is_some_and(|r| !r.is_empty()));
        // A stale revision: resent once with the fresh fences the refusal carries.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": sent[0].0,
                "error": {"code": 4001, "message": "revision_conflict", "data": {"reason": "revision_conflict", "revision": 5, "execution_generation": 3}}})));
        });
        settle(&mut rt);
        let again = calls(&rt, from + 1);
        assert_eq!(again[0].1, "session.mutate");
        assert_eq!((again[0].2["expected_revision"].as_i64(), again[0].2["expected_generation"].as_i64()), (Some(5), Some(3)));
        answer(&mut rt, again[0].0, json!({"session_id": "rt-9", "operation": "model", "revision": 6}));
        assert_eq!(rt.state.h.current_model(), Some(("openrouter".into(), "anthropic/claude-sonnet-5.5".into())));
    }

    #[test]
    fn an_error_names_the_refused_fields() {
        let mut rt = desktop(connected);
        rt.update(|s, tx| {
            s.open(None);
            s.composer = rune::TextEdit::new("Hola");
            s.send(tx);
        });
        settle(&mut rt);
        let create = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.create").unwrap()["id"].as_u64().unwrap();
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": create,
                "error": {"code": 4001, "message": "invalid_params", "data": {"reason": "invalid_params", "fields": ["submission_id"]}}})));
        });
        settle(&mut rt);
        let chat = &rt.state.h.chats[crate::hermes::DRAFT];
        assert!(matches!(chat.items.last(), Some(crate::hermes::Item::Error(e)) if e.ends_with("invalid_params (submission_id)")));
    }

    #[test]
    fn progress_shows_tasks_workers_and_context() {
        let mut rt = desktop(progress);
        let chat = &rt.state.h.chats["s1"];
        assert_eq!(chat.todos.len(), 5);
        assert_eq!(chat.subagents.len(), 2);
        assert!(chat.subagents[0].running() && !chat.subagents[1].running());
        assert_eq!(chat.context, Some((92000, 128000, 72)));
        for key in ["progress", "todos-head", "todos", "todo/2b", "workers-head", "worker/sa-1", "worker/sa-2", "context"] {
            assert!(rt.find(key).is_some(), "{key} on screen");
        }
        // An older snapshot doesn't replace a newer one.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "method": "event", "params": {"type": "todo.updated", "session_id": "rt-1", "payload": {"revision": 2, "todos": []}}})));
        });
        assert_eq!(rt.state.h.chats["s1"].todos.len(), 5);
        // Folding the list shows the current step in its header.
        rt.click("todos-head");
        settle(&mut rt);
        assert!(!rt.state.todos_open);
        assert!(rt.find("todos").is_none());
        // Stop on the running worker.
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.subagent_stop("s1", "sa-1"));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "subagent.interrupt");
        assert_eq!(sent[0].2, json!({"session_id": "rt-1", "subagent_id": "sa-1"}));
        // The turn ends: the panel goes once no step is left.
        rt.update(|s, _| {
            for ev in [
                json!({"type": "todo.updated", "session_id": "rt-1", "payload": {"revision": 4, "todos": [{"id": "1", "content": "x", "status": "completed"}]}}),
                json!({"type": "subagent.complete", "session_id": "rt-1", "payload": {"subagent_id": "sa-1", "status": "interrupted"}}),
                json!({"type": "message.complete", "session_id": "rt-1", "payload": {"text": "Done.", "usage": {"context_used": 64000, "context_max": 128000}}}),
            ] {
                s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "method": "event", "params": ev})));
            }
        });
        settle(&mut rt);
        assert!(rt.find("progress").is_none(), "nothing left to show");
        assert_eq!(rt.state.h.chats["s1"].context, Some((64000, 128000, 50)));
        assert_eq!(rt.state.h.chats["s1"].subagents[0].status, "interrupted");
    }

    #[test]
    fn the_phone_composer_fits_attach_progress_and_context() {
        for scene in [progress as fn(&mut State), attach] {
            let net = crate::net::Net::start(|_| {});
            let mut rt = Runtime::new(crate::new_state(net, crate::config::Config::default()), crate::view, (393.0, 873.0), Env::new(true, 2.75));
            rt.set_touch_controls(true);
            scene(&mut rt.state);
            rt.state.list_open = false;
            settle(&mut rt);
            for key in ["attach", "composer"] {
                let (x, _) = rt.find(key).unwrap_or_else(|| panic!("{key} on the phone"));
                assert!((0.0..393.0).contains(&x), "{key} inside the screen");
            }
        }
    }

    /// The marketplace scene on a phone or a desktop window.
    fn market_rt(size: (f32, f32), touch: bool) -> Runtime<State> {
        let net = crate::net::Net::start(|_| {});
        let mut rt = Runtime::new(crate::new_state(net, crate::config::Config::default()), crate::view, size, Env::new(touch, if touch { 2.75 } else { 1.0 }));
        rt.set_touch_controls(touch);
        market(&mut rt.state);
        settle(&mut rt);
        rt
    }

    fn http(rt: &mut Runtime<State>, id: u64, v: Value) {
        rt.update(|s, _| {
            s.on_inbound(Inbound::Http { id, result: Some(Ok(v)) });
        });
        settle(rt);
    }

    #[test]
    fn market_shows_featured_and_the_catalog_by_category() {
        for (size, touch) in [((393.0, 873.0), true), ((1200.0, 800.0), false)] {
            let rt = market_rt(size, touch);
            assert!(rt.state.page == crate::Page::Market);
            for key in ["market-filter", "head/Featured", "mgroup/Security", "hub/official/security/bitwarden", "hub/skills-sh/acme/youtube-digest"] {
                assert!(rt.find(key).is_some(), "{key} on screen at {size:?}");
            }
            let m = &rt.state.h.market;
            let by = |n: &str| m.official.iter().find(|x| x.name == n).unwrap();
            assert!(m.is_installed(by("email-inbox-triage")), "the hub lock marks it installed");
            assert!(!m.is_installed(by("bitwarden")));
        }
    }

    #[test]
    fn market_install_polls_until_it_finishes() {
        let mut rt = market_rt((1200.0, 800.0), false);
        let ident = "official/security/1password";
        assert!(rt.state.h.market.job(ident).is_some(), "the scene's install is running");
        let start = rt.state.h.last_id(); // POST /api/skills/hub/install
        http(&mut rt, start, json!({"ok": true, "pid": 42, "name": "skills-install-1password-1a2b3c4d"}));
        let poll = rt.state.h.last_id();
        assert!(poll > start, "a status poll is on the wire");
        http(&mut rt, poll, json!({"name": "skills-install-1password-1a2b3c4d", "running": true, "exit_code": null, "lines": ["Fetching…"]}));
        let poll2 = rt.state.h.last_id();
        assert!(poll2 > poll, "still running: polled again");
        assert!(rt.state.h.market.job(ident).is_some());
        http(&mut rt, poll2, json!({"running": false, "exit_code": 0, "lines": ["Installed 1password"]}));
        assert!(rt.state.h.market.job(ident).is_none(), "done");
        let p = rt.state.popup.as_ref().expect("a popup says so");
        assert_eq!(p.title, "Installed 1password");
        assert!(rt.state.h.market.loading, "the catalog reloads");
    }

    #[test]
    fn market_install_failure_says_why() {
        let mut rt = market_rt((1200.0, 800.0), false);
        let start = rt.state.h.last_id();
        http(&mut rt, start, json!({"ok": true, "pid": 42, "name": "skills-install-1password-1a2b3c4d"}));
        let poll = rt.state.h.last_id();
        http(&mut rt, poll, json!({"running": false, "exit_code": 1, "lines": ["Scanning…", "Blocked: the security scan found a dangerous pattern", ""]}));
        assert!(rt.state.h.market.jobs.is_empty());
        let p = rt.state.popup.as_ref().expect("a popup");
        assert_eq!(p.title, "Couldn't install 1password");
        assert_eq!(p.detail, "Blocked: the security scan found a dangerous pattern");
    }

    #[test]
    fn market_search_lists_community_hits_and_marks_installed() {
        let mut rt = market_rt((1200.0, 800.0), false);
        rt.update(|s, _| {
            s.market_filter = rune::TextEdit::new("notion");
            s.h.market_search("notion");
        });
        let id = rt.state.h.last_id();
        http(&mut rt, id, json!({"results": [
            {"name": "notion-sync", "description": "Sync pages", "identifier": "notion-sync", "source": "clawhub", "trust_level": "community", "repo": null, "tags": []},
            {"name": "notion-db", "description": "Query databases", "identifier": "skills-sh/x/notion-db", "source": "skills-sh", "trust_level": "community", "repo": null, "tags": []},
        ], "source_counts": {}, "timed_out": ["github"], "installed": {"clawhub/notion-sync": {"name": "notion-sync"}}}));
        let m = &rt.state.h.market;
        assert_eq!(m.results.len(), 2);
        assert_eq!(m.installed_name(&m.results[0]), Some("notion-sync"), "a ClawHub hit answers to clawhub/<slug>");
        assert!(!m.is_installed(&m.results[1]));
        for key in ["head/Community", "hub/notion-sync", "hub/skills-sh/x/notion-db", "market-timeouts"] {
            assert!(rt.find(key).is_some(), "{key} on screen");
        }
    }

    /// Hermes 1.0 leaves a running chat out of its stored listing: a refresh keeps it all the same.
    #[test]
    fn a_running_chat_stays_listed() {
        let mut rt = desktop(connected);
        let row = |id: &str, title: &str| json!({"id": id, "title": title, "source": "cli", "started_at": 1, "message_count": 2});
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.refresh_list());
        let sent = calls(&rt, from);
        assert_eq!((sent.len(), &sent[0].2["scope"]), (1, &json!("live")));
        answer(&mut rt, sent[0].0, json!({"sessions": [row("run", "Running"), row("s1", "Just ended")]}));
        let sent = calls(&rt, from);
        assert_eq!((sent.len(), &sent[1].2["scope"]), (2, &json!("stored")));
        answer(&mut rt, sent[1].0, json!({"sessions": [row("s1", "Just ended"), row("s2", "Old")]}));
        let mut ids: Vec<&str> = rt.state.h.sessions.iter().map(|r| r.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["run", "s1", "s2"], "both listings, a chat in both once");
        assert!(rt.find("s:run").is_some(), "the running chat is in the sidebar");
    }

    /// A backend older than 1.0 refuses `scope`: one listing, in its own format.
    #[test]
    fn an_older_backend_lists_once() {
        let mut rt = desktop(connected);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.refresh_list());
        let id = calls(&rt, from)[0].0;
        rt.update(|s, _| feed(s, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "invalid_params"}})));
        let sent = calls(&rt, from);
        assert_eq!((sent.len(), &sent[1].2), (2, &json!({"limit": 300})));
        answer(&mut rt, sent[1].0, json!({"sessions": [{"id": "old", "title": "Old", "message_count": 1}]}));
        assert_eq!(rt.state.h.sessions.len(), 1);
        assert_eq!(rt.state.h.sent.len(), from + 2);
    }

    #[test]
    fn hermes_update_check_shows_card_and_dismisses() {
        let mut rt = desktop(connected);
        // Request 5 is the GET /api/hermes/update/check issued on connect.
        http(&mut rt, 5, json!({
            "install_method": "git",
            "current_version": "1.0.2",
            "source_version": "1.0.3",
            "behind": 4,
            "channel": "stable",
            "update_available": true,
            "can_apply": true,
            "update_command": "hermes update",
            "message": null
        }));
        assert!(rt.find("hermes-update").is_some(), "Hermes update card is shown");
        let r = rt.state.h.hermes_update.release().expect("release stored");
        assert_eq!(r.detail(), "Hermes 1.0.3 · running 1.0.2");
        assert_eq!(r.page(), crate::hermes::HERMES_RELEASES_URL);

        // Dismissing hides this version until a newer one arrives.
        rt.update(|s, _| s.hermes_update_hidden = Some("1.0.3".into()));
        settle(&mut rt);
        assert!(rt.find("hermes-update").is_none(), "dismissed version stays hidden");

        rt.update(|s, _| s.h.check_hermes_update());
        let id = rt.state.h.last_id();
        http(&mut rt, id, json!({
            "current_version": "1.0.2",
            "source_version": "1.0.4",
            "behind": 7,
            "update_available": true,
            "can_apply": true,
            "update_command": "hermes update"
        }));
        assert!(rt.find("hermes-update").is_some(), "a newer version reappears");

        // A rollback (current build newer than configured release) is not offered as an update.
        rt.update(|s, _| s.h.check_hermes_update());
        let id = rt.state.h.last_id();
        http(&mut rt, id, json!({
            "current_version": "1.1.0",
            "source_version": "1.0.4",
            "behind": -1,
            "rollback_to": "1.0.4",
            "update_available": true,
            "can_apply": true
        }));
        assert!(rt.find("hermes-update").is_none());
        assert_eq!(rt.state.h.hermes_update, crate::hermes::HermesUpdate::None);
    }

    #[test]
    fn hermes_update_branch_commits_and_non_applyable() {
        let mut rt = desktop(connected);
        http(&mut rt, 5, json!({
            "install_method": "docker",
            "current_version": "1.0.2",
            "source_version": null,
            "branch": "main",
            "behind": 3,
            "update_available": true,
            "can_apply": false,
            "update_command": "docker pull nousresearch/hermes-agent:latest",
            "commits": [{"sha": "abc1234", "summary": "fix", "author": "a", "at": 1}]
        }));
        let r = rt.state.h.hermes_update.release().expect("release stored");
        assert_eq!(r.key, "abc1234");
        assert_eq!(r.detail(), "3 new commits · running 1.0.2\nRun: docker pull nousresearch/hermes-agent:latest");
        assert_eq!(r.page(), "https://github.com/NousResearch/hermes-agent/commits/main");
        assert!(rt.find("hermes-update").is_some());
    }

    #[test]
    fn hermes_update_applies_across_restart_and_reads_receipt() {
        let mut rt = desktop(connected);
        http(&mut rt, 5, json!({
            "current_version": "1.0.2",
            "source_version": "1.0.3",
            "behind": 2,
            "update_available": true,
            "can_apply": true,
            "update_command": "hermes update"
        }));

        rt.update(|s, _| s.h.start_hermes_update());
        assert!(rt.state.h.hermes_update.busy());
        let start = rt.state.h.last_id();
        http(&mut rt, start, json!({"ok": true, "pid": 99, "name": "hermes-update", "action_id": "act-1"}));
        let poll1 = rt.state.h.last_id();
        assert!(poll1 > start);
        http(&mut rt, poll1, json!({"running": true, "waiting_for_idle": true, "lines": []}));
        assert!(matches!(&rt.state.h.hermes_update, crate::hermes::HermesUpdate::Updating { detail, .. } if detail == "Waiting for active work…"));

        // Hermes restarts itself mid-update: socket drops and reconnects.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Disconnected { reason: "eof".into(), retry_in: Some(std::time::Duration::from_secs(1)) });
        });
        assert!(matches!(&rt.state.h.hermes_update, crate::hermes::HermesUpdate::Updating { detail, .. } if detail == "Restarting Hermes…"));

        rt.update(|s, _| {
            s.on_inbound(Inbound::Connected);
        });
        assert!(rt.state.h.hermes_update.busy(), "still updating on reconnect");
        let poll_after = rt.state.h.last_id();
        http(&mut rt, poll_after, json!({
            "running": false,
            "exit_code": 0,
            "receipt": {"action_id": "act-1", "outcome": "success", "post_version": "1.0.3"}
        }));
        assert_eq!(rt.state.h.hermes_update, crate::hermes::HermesUpdate::None);
        assert!(rt.find("hermes-update").is_none());
        let p = rt.state.popup.as_ref().expect("completion popup");
        assert_eq!(p.title, "Hermes updated");
        assert_eq!(p.detail, "Now on Hermes 1.0.3.");
    }

    #[test]
    fn hermes_update_failure_shows_error() {
        let mut rt = desktop(connected);
        http(&mut rt, 5, json!({
            "current_version": "1.0.2",
            "source_version": "1.0.3",
            "update_available": true,
            "can_apply": true
        }));
        rt.update(|s, _| s.h.start_hermes_update());
        let start = rt.state.h.last_id();
        http(&mut rt, start, json!({"ok": false, "error": "commit-build", "message": "Managed externally"}));
        assert!(matches!(&rt.state.h.hermes_update, crate::hermes::HermesUpdate::Failed(_, e) if e == "Managed externally"));
        assert!(rt.find("hermes-update").is_some());
    }

    #[test]
    fn hermes_update_and_talaria_update_both_display() {
        let mut rt = desktop(update);
        rt.update(|s, _| s.h.hermes_update = crate::hermes::HermesUpdate::Available(hermes_release()));
        settle(&mut rt);
        assert!(rt.find("update").is_some(), "Talaria update card on screen");
        assert!(rt.find("hermes-update").is_some(), "Hermes update card on screen");
    }

    #[test]
    fn the_session_socket_archives_with_a_fenced_mutation_and_learns_from_unknown_method() {
        let mut rt = desktop(connected);
        // Before any chat is opened (`canonical` is still false): falls back from `session.archive`
        // to `session.mutate`, then retries once with the revision named on `revision_conflict`.
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.set_archived("s2", true));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.archive");
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": sent[0].0,
                "error": {"code": -32601, "message": "unknown method session.archive", "data": {"reason": "unknown_method"}}})));
        });
        let after_fallback = calls(&rt, from + 1);
        assert_eq!(after_fallback[0].1, "session.mutate");
        assert_eq!(after_fallback[0].2["session_id"], "s2");
        assert_eq!(after_fallback[0].2["operation"], "archive");
        assert_eq!(after_fallback[0].2["payload"], json!({"archived": true}));
        assert_eq!(after_fallback[0].2["expected_revision"], 0);
        assert!(after_fallback[0].2.get("expected_generation").is_none());
        let first_req = after_fallback[0].2["request_id"].as_str().unwrap().to_owned();
        assert!(!first_req.is_empty());

        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": after_fallback[0].0,
                "error": {"code": 4001, "message": "revision_conflict", "data": {"reason": "revision_conflict", "revision": 4}}})));
        });
        let retry = calls(&rt, from + 2);
        assert_eq!(retry[0].1, "session.mutate");
        assert_eq!(retry[0].2["expected_revision"], 4);
        assert_ne!(retry[0].2["request_id"].as_str().unwrap(), first_req);
        answer(&mut rt, retry[0].0, json!({"session_id": "s2", "operation": "archive", "revision": 5, "archived": true}));
        assert!(rt.state.h.toast.as_ref().is_some_and(|t| !t.error), "no error toast after fallback and retry");

        // Now that the socket is known to be canonical, restoring goes straight to `session.mutate`.
        let from2 = rt.state.h.sent.len();
        rt.update(|s, _| s.h.set_archived("s2", false));
        let restore = calls(&rt, from2);
        assert_eq!(restore[0].1, "session.mutate");
        assert_eq!(restore[0].2["payload"], json!({"archived": false}));
    }

    #[test]
    fn archiving_open_chat_on_session_socket_tracks_revision_and_surfaces_real_errors() {
        let mut rt = desktop(connected);
        rt.update(|s, _| s.open(Some("s1".into())));
        let resume = rt.state.h.sent.iter().rev().find(|f| f["method"] == "session.resume").unwrap()["id"].as_u64().unwrap();
        answer(&mut rt, resume, json!({"session_id": "s1", "subscription_id": "sub-1", "revision": 3, "execution_generation": 1, "messages": []}));

        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.set_archived("s1", true));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.mutate");
        assert_eq!(sent[0].2["expected_revision"], 3);
        answer(&mut rt, sent[0].0, json!({"session_id": "s1", "operation": "archive", "revision": 4, "archived": true}));

        // Restoring uses the updated revision (4) right away.
        let from2 = rt.state.h.sent.len();
        rt.update(|s, _| s.h.set_archived("s1", false));
        let restore = calls(&rt, from2);
        assert_eq!(restore[0].1, "session.mutate");
        assert_eq!(restore[0].2["expected_revision"], 4);

        // A genuine refusal surfaces an error toast instead of retrying.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": restore[0].0,
                "error": {"code": 4003, "message": "permission_denied", "data": {"reason": "permission_denied"}}})));
        });
        let toast = rt.state.h.toast.as_ref().expect("error toast");
        assert!(toast.error && toast.text.contains("permission_denied"), "toast: {:?}", toast.text);
    }

    #[test]
    fn the_session_socket_renames_with_a_fenced_mutation_and_learns_from_lazy_refusal() {
        let mut rt = desktop(connected);
        // Before any chat is opened (`canonical` is still false): `session.resume` with `lazy` is
        // refused by Hermes 1.0 -> falls back to `session.mutate` operation `rename`, then retries
        // once with the revision named on `revision_conflict`.
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.h.rename("s2", "Weekly groceries"));
        let sent = calls(&rt, from);
        assert_eq!(sent[0].1, "session.resume");
        assert_eq!(sent[0].2["lazy"], true);
        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": sent[0].0,
                "error": {"code": 4001, "message": "invalid_params", "data": {"reason": "invalid_params", "fields": ["lazy"]}}})));
        });
        let mutate = calls(&rt, from + 1);
        assert_eq!(mutate[0].1, "session.mutate");
        assert_eq!(mutate[0].2["session_id"], "s2");
        assert_eq!(mutate[0].2["operation"], "rename");
        assert_eq!(mutate[0].2["payload"], json!({"title": "Weekly groceries"}));
        assert_eq!(mutate[0].2["expected_revision"], 0);

        rt.update(|s, _| {
            s.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": mutate[0].0,
                "error": {"code": 4001, "message": "revision_conflict", "data": {"reason": "revision_conflict", "revision": 2}}})));
        });
        let retry = calls(&rt, from + 2);
        assert_eq!(retry[0].1, "session.mutate");
        assert_eq!(retry[0].2["expected_revision"], 2);
        answer(&mut rt, retry[0].0, json!({"session_id": "s2", "operation": "rename", "revision": 3, "title": "Weekly groceries"}));
        assert_eq!(rt.state.h.row("s2").map(|r| r.title.as_str()), Some("Weekly groceries"));
        assert!(rt.state.h.toast.is_none());

        // Subsequent renames go straight to `session.mutate`.
        let from2 = rt.state.h.sent.len();
        rt.update(|s, _| s.h.rename("s2", "Groceries"));
        let next = calls(&rt, from2);
        assert_eq!(next[0].1, "session.mutate");
        assert_eq!(next[0].2["operation"], "rename");
        assert_eq!(next[0].2["payload"], json!({"title": "Groceries"}));
    }

    #[test]
    fn desktop_chat_pane_click_and_window_refocus_focus_the_composer() {
        let mut rt = desktop(demo);
        rt.update(|s, _| s.composer.focused = false);
        settle(&mut rt);
        assert!(!rt.state.composer.focused);

        // Clicking empty space in the chat pane focuses the composer.
        let ([x, y, w, h], _) = rt.presented("chat-pane").expect("chat-pane on screen");
        let (cx, cy) = (x + w - 16.0, y + h * 0.4);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        settle(&mut rt);
        assert!(rt.state.composer.focused, "clicking the chat pane focuses the composer");

        // Refocusing the window returns focus to the composer when no other field holds it.
        rt.update(|s, _| {
            s.composer.focused = false;
            s.on_window_focus(false);
            s.on_window_focus(true);
        });
        assert!(rt.state.composer.focused, "refocusing the window focuses the composer");

        // Refocusing the window does not steal focus from the sidebar search box.
        rt.update(|s, _| {
            s.composer.focused = false;
            s.filter.focused = true;
            s.on_window_focus(false);
            s.on_window_focus(true);
        });
        assert!(!rt.state.composer.focused, "sidebar search keeps focus on window refocus");
        assert!(rt.state.filter.focused);
    }

    #[test]
    fn system_message_classifier_recognizes_background_cron_and_notices() {
        use crate::{notice_collapse_summary, system_message_summary};

        let bg_ok = "[IMPORTANT: Background process proc_f0d9ea4279f2 completed normally (exit code 0).\nCommand: cd /home/admin/Projects/talaria && bash release.sh build]";
        assert_eq!(system_message_summary(bg_ok, false, false).as_deref(), Some("Background process · completed"));

        let bg_fail = "[IMPORTANT: Background process proc_1234 exited with exit code 1.\nCommand: bash release.sh publish NEW.md]";
        assert_eq!(system_message_summary(bg_fail, false, false).as_deref(), Some("Background process · exit code 1"));

        let bg_timeout = "[IMPORTANT: Background process proc_5678 timed out after 300s.\nCommand: cargo build]";
        assert_eq!(system_message_summary(bg_timeout, false, false).as_deref(), Some("Background process · timed out"));

        let bg_heartbeat = "[Background process proc_abc heartbeat #2 — still running after 2m (next in 60s when there is new output).\nCommand: cargo build\nOutput since last heartbeat:\nerror: retrying step (exit code 0)]";
        assert_eq!(system_message_summary(bg_heartbeat, false, false).as_deref(), Some("Background process · heartbeat"));

        let bg_watch = "[IMPORTANT: Background process proc_abc matched watch pattern \"READY\".\nCommand: npm run dev\nMatched output:\nServer READY]";
        assert_eq!(system_message_summary(bg_watch, false, false).as_deref(), Some("Background process · watch match"));

        let bg_lost = "[IMPORTANT: Background process proc_abc marked lost because the process backend disappeared (exit code ?).\nCommand: sleep 60]";
        assert_eq!(system_message_summary(bg_lost, false, false).as_deref(), Some("Background process · lost"));

        let bg_batch = "[IMPORTANT: 3 background processes completed. Treat these results as one batch and give one consolidated response.]";
        assert_eq!(system_message_summary(bg_batch, false, false).as_deref(), Some("Background process · completed"));

        let bg_folded = "[IMPORTANT: 2 background process results arrived while this session was busy.]";
        assert_eq!(system_message_summary(bg_folded, false, false).as_deref(), Some("Background process notice"));

        let bg_watch_disabled = "[IMPORTANT: Watch disabled for proc_abc after exceeding the rate limit.]";
        assert_eq!(system_message_summary(bg_watch_disabled, false, false).as_deref(), Some("Background process · watch notice"));

        let deleg_complete = "[ASYNC DELEGATION COMPLETE — deleg_34c1cb93]\nA background subagent you dispatched earlier has finished.\n\nDispatched: 2026-12-20 16:00:00 (2m ago)\nOriginal goal: Run nightly check\nRole: cron_run   Model: deepseek-v4-flash\nStatus: completed   API calls: 150   Duration: 120s\n--- RESULT ---\nAll green.";
        assert_eq!(system_message_summary(deleg_complete, false, false).as_deref(), Some("Subagent notice · completed"));

        let deleg_failed = "[ASYNC DELEGATION COMPLETE — deleg_deadbeef]\nA background subagent you dispatched earlier has finished.\n\nRole: leaf   Model: deepseek-v4-flash\nStatus: failed   Duration: 12s\n--- RESULT ---\nboom";
        assert_eq!(system_message_summary(deleg_failed, false, false).as_deref(), Some("Subagent notice · failed"));

        let deleg_batch = "[ASYNC DELEGATION BATCH COMPLETE — deleg_batch1]\nA background fan-out unit you dispatched earlier — 3 subagent(s) — has finished.";
        assert_eq!(system_message_summary(deleg_batch, false, false).as_deref(), Some("Subagent notice · batch complete"));

        let deleg_batch_err = "[ASYNC DELEGATION BATCH COMPLETE — deleg_batch2]\nA background fan-out unit you dispatched earlier has finished.\n--- ERROR ---\nThe batch did not complete successfully: boom";
        assert_eq!(system_message_summary(deleg_batch_err, false, false).as_deref(), Some("Subagent notice · failed"));

        let deleg_task_failed = "[ASYNC DELEGATION TASK FAILED — deleg_batch1, task 1/3]\nOne subagent in a background fan-out you dispatched has failed while its siblings are still running.\nStatus: failed   Duration: 8s";
        assert_eq!(system_message_summary(deleg_task_failed, false, false).as_deref(), Some("Subagent notice · failed"));

        let sys_note = "[System note: The previous turn was interrupted by restart; the gateway is now back online.]";
        assert_eq!(system_message_summary(sys_note, false, false).as_deref(), Some("System message"));

        let runtime_note = "[Runtime note: Toolsets narrowed for this turn.]";
        assert_eq!(system_message_summary(runtime_note, false, false).as_deref(), Some("System message"));

        let compaction = "[CONTEXT COMPACTION — earlier conversation summarized to free context window]";
        assert_eq!(system_message_summary(compaction, false, false).as_deref(), Some("System message"));

        let cron_runtime = "[CURRENT RUN TIME: Sunday, 2026-12-20 08:00 -03 (UTC-03:00)]\n\nSummarize overnight alerts.";
        assert_eq!(system_message_summary(cron_runtime, false, false).as_deref(), Some("Scheduled job prompt"));

        let cron_response = "Cronjob Response: Morning briefing\nAll services healthy.";
        assert_eq!(system_message_summary(cron_response, false, false).as_deref(), Some("Scheduled job notice"));

        let cron_preamble = "[IMPORTANT: You are running as a scheduled cron job. There is no user present to answer questions.\n\nSummarize overnight alerts.]";
        assert_eq!(system_message_summary(cron_preamble, true, true).as_deref(), Some("Scheduled job prompt"));
        assert_eq!(system_message_summary(cron_preamble, false, false).as_deref(), Some("Scheduled job prompt"));

        let cron_plain = "Check all production hosts, verify backup integrity across every mount point, and report any disk usage above 80%.";
        assert_eq!(system_message_summary(cron_plain, true, true).as_deref(), Some("Scheduled job prompt"));
        assert_eq!(system_message_summary(cron_plain, true, false), None, "follow-up messages in a cron chat stay normal bubbles");
        assert_eq!(system_message_summary(cron_plain, false, true), None, "normal user messages stay normal bubbles");

        let xml_sys = "<system-reminder>Context window is getting full; summarize before continuing.</system-reminder>";
        assert_eq!(system_message_summary(xml_sys, false, false).as_deref(), Some("System message"));

        // Short ordinary user messages never collapse.
        assert_eq!(system_message_summary("why did the backup fail?", true, false), None);
        assert_eq!(system_message_summary("[IMPORTANT: please check this]", false, false), None);

        // Short notices stay inline; long notices collapse.
        assert_eq!(notice_collapse_summary("Stopped"), None);
        let long_notice = "Background worker diagnostic report:\nLine 2 of details\nLine 3 of details\nLine 4 of details";
        assert_eq!(notice_collapse_summary(long_notice).as_deref(), Some("Background worker diagnostic report:"));
    }

    #[test]
    fn long_system_messages_collapse_by_default_and_expand_on_press() {
        let mut rt = desktop(system_messages);
        // Append a long Notice and a normal follow-up user message to verify both paths together.
        let long_notice = "Scheduled delivery summary:\nTarget: talaria\nDevices notified: 2\nFull audit log attached for inspection.";
        rt.update(|s, _| {
            let items = &mut s.h.chats.get_mut("c1").unwrap().items;
            items.push(crate::hermes::Item::Notice(long_notice.into()));
            items.push(crate::hermes::Item::User { text: "Thanks, looks good!".into(), row_id: None, files: Vec::new() });
        });
        settle(&mut rt);

        // Collapsed by default: toggle buttons exist, cards do not, full body is hidden.
        assert!(rt.presented("sys/c1/0/toggle").is_some(), "scheduled job prompt has expand control");
        assert!(rt.presented("sys/c1/4/toggle").is_some(), "background process notice has expand control");
        assert!(rt.presented("sys/c1/6/toggle").is_some(), "long notice has expand control");
        assert!(rt.presented("sys/c1/0/card").is_none(), "scheduled job prompt collapsed by default");
        assert!(rt.presented("sys/c1/4/card").is_none(), "background process notice collapsed by default");
        assert!(rt.presented("sys/c1/6/card").is_none(), "long notice collapsed by default");
        assert!(rt.presented("sys/c1/7/toggle").is_none(), "normal user follow-up is not collapsed");
        // Tool run ('Worked · 2 steps') is also collapsed by default.
        assert!(rt.presented("c1/1/toggle").is_some(), "Worked tool group has expand control");
        assert!(rt.presented("c1/1/card").is_none(), "Worked tool group collapsed by default");

        let body_text_shown = |rt: &Runtime<State>, needle: &str| {
            rt.elements().into_iter().any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
        };
        assert!(!body_text_shown(&rt, "proc_f0d9ea4279f2"), "full background process body hidden while collapsed");
        assert!(body_text_shown(&rt, "Background process · completed"), "concise summary visible while collapsed");
        assert!(body_text_shown(&rt, "Scheduled job prompt"), "scheduled prompt summary visible while collapsed");
        assert!(body_text_shown(&rt, "Thanks, looks good!"), "normal user message stays visible");

        // Click the background process toggle to expand and reveal the full text.
        let ([x, y, w, h], _) = rt.presented("sys/c1/4/toggle").expect("bg toggle rect");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(rt.presented("sys/c1/4/card").is_some(), "background process card expands on click");
        assert!(body_text_shown(&rt, "proc_f0d9ea4279f2"), "full background process text reachable when expanded");
        assert!(body_text_shown(&rt, "following release.sh in this repo"), "end of full text reachable when expanded");

        // Click again to collapse back (advance past the 0.16s collapse transition).
        let ([x, y, w, h], _) = rt.presented("sys/c1/4/toggle").expect("bg toggle rect after expand");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(!rt.state.open_tools.contains("sys/c1/4"), "second click removes sys/c1/4 from open_tools");
        for _ in 0..15 {
            rt.frame(0.016);
        }
        assert!(rt.presented("sys/c1/4/card").is_none(), "background process card collapses again on second click");
        assert!(!body_text_shown(&rt, "proc_f0d9ea4279f2"), "full text hidden again after collapse");

        // Expanding the long notice reveals its full text too.
        let ([x, y, w, h], _) = rt.presented("sys/c1/6/toggle").expect("long notice toggle rect");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(rt.presented("sys/c1/6/card").is_some(), "long notice card expands on click");
        assert!(body_text_shown(&rt, "Full audit log attached"), "full notice text reachable when expanded");
    }

    #[test]
    fn settings_model_visibility_controls_filter_picker_and_preserve_current_model() {
        let mut rt = desktop(demo);
        // `demo` opens chat s1 with model deepseek-flash and loads anthropic (3 models) + deepseek (2 models).
        assert_eq!(rt.state.h.current_model(), Some(("deepseek".into(), "deepseek-flash".into())));

        // Opening Settings when models aren't loaded yet requests `model.options`.
        rt.update(|s, _| {
            s.h.models.loaded = false;
            s.h.models.loading = false;
            let before = s.h.sent.len();
            s.open_settings();
            assert!(
                s.h.sent[before..].iter().any(|f| f["method"] == "model.options"),
                "open_settings triggers load_models when connected and not yet loaded"
            );
            s.h.models.loading = false;
            s.h.models.loaded = true;
        });
        settle(&mut rt);

        // Two-column desktop layout renders both provider toggles and indented model toggles.
        assert!(rt.presented("provider-toggle-anthropic").is_some());
        assert!(rt.presented("provider-toggle-deepseek").is_some());
        assert!(rt.presented("model-toggle-anthropic-claude-haiku-5-5").is_some());
        assert!(rt.presented("model-toggle-deepseek-deepseek-flash").is_some());

        // Toggle off `deepseek` provider (which contains the current chat's model) and `claude-haiku-5-5`.
        let ([x, y, w, h], _) = rt.presented("provider-toggle-deepseek").unwrap();
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(!rt.state.cfg.is_provider_visible("deepseek"));

        let ([x, y, w, h], _) = rt.presented("model-toggle-anthropic-claude-haiku-5-5").unwrap();
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(rt.state.cfg.is_model_hidden("anthropic", "claude-haiku-5-5"));

        // Back in chat: current model stays `deepseek-flash` even though its provider is hidden;
        // opening the picker omits deepseek and claude-haiku-5-5.
        rt.update(|s, _| {
            s.page = crate::Page::Chat;
            s.model_menu = true;
        });
        settle(&mut rt);
        assert_eq!(rt.state.h.current_model(), Some(("deepseek".into(), "deepseek-flash".into())));
        let model_label = rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("model-label"))
            .and_then(|e| e.text);
        assert_eq!(model_label.as_deref(), Some("deepseek-flash"), "composer button keeps current hidden model");
        assert!(rt.presented("model-anthropic-claude-opus-5-5").is_some());
        assert!(rt.presented("model-anthropic-claude-sonnet-5-5").is_some());
        assert!(rt.presented("model-anthropic-claude-haiku-5-5").is_none());
        assert!(rt.presented("model-deepseek-deepseek-flash").is_none());

        // Hide the remaining provider too -> picker shows the disabled item pointing to Settings.
        rt.update(|s, _| s.cfg.set_provider_visible("anthropic", false));
        settle(&mut rt);
        let has_all_hidden = rt
            .elements()
            .into_iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("All models are hidden")));
        assert!(has_all_hidden, "picker explains all models are hidden and points to Settings");

        // Return to Settings and press "Show all" -> clears hidden choices.
        rt.update(|s, _| {
            s.model_menu = false;
            s.open_settings();
        });
        settle(&mut rt);
        let ([x, y, w, h], _) = rt.presented("models-show-all").expect("Show all button");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(!rt.state.cfg.has_hidden_models());
    }

    #[test]
    fn push_open_known_chat_resumes_immediately_and_lands_on_fresh_transcript() {
        let mut rt = desktop(exchanges);
        // Put a stale cached transcript into `s2` (listed in `sessions`, not resumed yet).
        rt.update(|s, _| {
            let mut cached = crate::hermes::Chat::default();
            cached.cached = true;
            cached.items = vec![
                crate::hermes::Item::User { text: "old question".into(), row_id: None, files: Vec::new() },
                crate::hermes::Item::Assistant { text: "old cached reply".into(), streaming: false },
            ];
            s.h.chats.insert("s2".into(), cached);
        });
        settle(&mut rt);

        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.open_pushed(crate::PendingOpen::Chat("s2".into())));
        settle(&mut rt);

        // Opened immediately without waiting for `session.list`; no `pending_open` left behind.
        assert_eq!(rt.state.h.selected.as_deref(), Some("s2"));
        assert!(rt.state.pending_open.is_none());
        let sent = calls(&rt, from);
        let resume_pos = sent
            .iter()
            .position(|(_, m, p)| m == "session.resume" && p["session_id"] == "s2")
            .expect("session.resume sent immediately for known chat");
        let list_pos = sent
            .iter()
            .position(|(_, m, _)| m == "session.list")
            .expect("refresh_list still requested");
        assert!(resume_pos < list_pos, "session.resume goes out before session.list: {sent:?}");
        // Cached stale items must not consume the scroll landing while resume is still in flight.
        assert!(rt.state.land.as_ref().is_some_and(|(id, _)| id == "s2"), "landing waits for fresh transcript");

        // Fresh transcript arrives with the finished response -> renders and consumes landing.
        let resume_id = sent[resume_pos].0;
        let list_id = sent[list_pos].0;
        answer(
            &mut rt,
            resume_id,
            json!({
                "session_id": "rt-2",
                "messages": [
                    {"role": "user", "text": "old question", "row_id": 1},
                    {"role": "assistant", "text": "old cached reply", "row_id": 2},
                    {"role": "user", "text": "finish the task", "row_id": 3},
                    {"role": "assistant", "text": "All done with the fresh reply!", "row_id": 4},
                ]
            }),
        );
        assert!(rt.state.land.is_none(), "landing fires once the fresh transcript arrives");
        assert_eq!(rt.state.landed.as_deref(), Some("s2"));
        let shows_fresh = rt
            .elements()
            .into_iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains("All done with the fresh reply!")));
        assert!(shows_fresh, "fresh finished response is visible");

        // User navigates to `s3` before `session.list` finishes: completing the listing must NOT
        // re-open `s2` or override navigation.
        rt.update(|s, _| s.open(Some("s3".into())));
        answer(&mut rt, list_id, json!({"sessions": []}));
        let stored_id = rt.state.h.last_id();
        answer(
            &mut rt,
            stored_id,
            json!({"sessions": [
                {"id": "s2", "title": "Grocery list for the week", "source": "telegram", "started_at": 10, "message_count": 4},
                {"id": "s3", "title": "", "preview": "summarise today's #general", "source": "discord", "started_at": 5, "message_count": 2},
            ]}),
        );
        rt.update(|s, _| s.post_notices_when_focused(false));
        assert_eq!(rt.state.h.selected.as_deref(), Some("s3"), "later listing does not override user navigation");
    }

    #[test]
    fn push_open_unknown_chat_waits_for_listing_then_opens() {
        let mut rt = desktop(exchanges);
        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.open_pushed(crate::PendingOpen::Chat("brand-new".into())));
        settle(&mut rt);

        assert_eq!(rt.state.h.selected.as_deref(), Some("s1"), "unknown chat stays on current chat until listed");
        assert!(rt.state.pending_open.is_some());
        let sent = calls(&rt, from);
        assert!(sent.iter().all(|(_, m, _)| m != "session.resume"), "no resume before unknown chat is listed");
        let list_id = sent.iter().find(|(_, m, _)| m == "session.list").expect("refresh_list sent").0;

        answer(&mut rt, list_id, json!({"sessions": []}));
        let stored_id = rt.state.h.last_id();
        let before_resume = rt.state.h.sent.len();
        answer(
            &mut rt,
            stored_id,
            json!({"sessions": [
                {"id": "brand-new", "title": "Fresh chat", "source": "telegram", "started_at": 500, "message_count": 2}
            ]}),
        );
        rt.update(|s, _| s.post_notices_when_focused(false));
        assert_eq!(rt.state.h.selected.as_deref(), Some("brand-new"));
        assert!(rt.state.pending_open.is_none());
        let after = calls(&rt, before_resume);
        assert!(
            after.iter().any(|(_, m, p)| m == "session.resume" && p["session_id"] == "brand-new"),
            "unknown chat resumes once listing includes it: {after:?}"
        );
    }

    #[test]
    fn push_open_on_cold_start_resumes_notified_chat_first_on_connect() {
        let net = crate::net::Net::start(|_| {});
        let mut rt = Runtime::new(
            crate::new_state(net, crate::config::Config::default()),
            crate::view,
            (393.0, 873.0),
            Env::new(true, 2.75),
        );
        // Simulate cold start after `load_cache(true)`: disconnected, cached sessions loaded, `s1` selected.
        rt.update(|s, _| {
            s.h.sessions = vec![
                crate::hermes::SessionRow { id: "s1".into(), title: "Previous".into(), preview: String::new(), source: "gui".into(), started_at: 200.0, message_count: 2 },
                crate::hermes::SessionRow { id: "s2".into(), title: "Notified".into(), preview: String::new(), source: "gui".into(), started_at: 300.0, message_count: 2 },
            ];
            s.open(Some("s1".into()));
            // Notification tapped before the socket connects.
            s.open_pushed(crate::PendingOpen::Chat("s2".into()));
        });
        assert_eq!(rt.state.h.selected.as_deref(), Some("s2"));
        assert!(rt.state.pending_open.is_none());
        assert!(rt.state.h.sent.is_empty(), "nothing sent while still disconnected");

        // Once connected, `s2` is resumed immediately, ahead of `session.list`.
        rt.update(|s, _| {
            s.on_inbound(Inbound::Connected);
        });
        let sent = calls(&rt, 0);
        let resume_pos = sent
            .iter()
            .position(|(_, m, p)| m == "session.resume" && p["session_id"] == "s2")
            .expect("notified chat resumed on connect");
        let list_pos = sent
            .iter()
            .position(|(_, m, _)| m == "session.list")
            .expect("session.list sent on connect");
        assert!(resume_pos < list_pos, "session.resume for notified chat runs before session.list: {sent:?}");
        assert!(
            !sent.iter().any(|(_, m, p)| m == "session.resume" && p["session_id"] == "s1"),
            "previous cached chat s1 is not resumed instead of s2"
        );
    }

    #[test]
    fn sidebar_toast_auto_dismisses_and_newer_toast_survives_stale_timer() {
        let mut rt = desktop(exchanges);
        let toast_live = |rt: &Runtime<State>| {
            rt.elements().into_iter().any(|e| !e.exiting && e.key.as_deref() == Some("toast"))
        };

        // Archiving shows the Undo toast with the longer 6s timeout.
        rt.update(|s, _| s.set_archived("s2", true));
        settle(&mut rt);
        let (archive_id, archive_secs) = rt.state.toast_timer.expect("archive toast schedules timer");
        assert_eq!(archive_secs, crate::hermes::UNDO_TOAST_SECS);
        assert!(rt.state.h.toast.as_ref().is_some_and(|t| t.id == archive_id && t.undo_archive.as_deref() == Some("s2")));
        assert!(toast_live(&rt), "archive toast is visible in sidebar");

        // A newer toast replaces it with a new id and 4s timeout; firing the older timer does not clear it.
        rt.update(|s, _| s.show_toast("Copied update command", false));
        settle(&mut rt);
        let (newer_id, newer_secs) = rt.state.toast_timer.expect("newer toast schedules timer");
        assert_eq!(newer_secs, crate::hermes::TOAST_SECS);
        assert!(newer_id > archive_id);
        rt.update(|s, _| s.expire_toast(archive_id));
        settle(&mut rt);
        assert_eq!(rt.state.h.toast.as_ref().map(|t| t.id), Some(newer_id), "older timer does not clear newer toast");
        assert!(toast_live(&rt));

        // Firing the newer toast's timer dismisses it cleanly.
        rt.update(|s, _| s.expire_toast(newer_id));
        settle(&mut rt);
        assert!(rt.state.h.toast.is_none());
        assert!(rt.state.toast_timer.is_none());
        assert!(!toast_live(&rt), "expired toast is no longer live");
        for _ in 0..25 {
            rt.frame(0.016);
        }
        assert!(rt.presented("toast").is_none(), "expired toast fades out completely");

        // Navigating away and back does not resurrect an expired toast, nor does a stale timer.
        rt.update(|s, _| s.open_settings());
        settle(&mut rt);
        rt.update(|s, _| s.open(Some("s1".into())));
        rt.update(|s, _| s.expire_toast(newer_id));
        settle(&mut rt);
        assert!(rt.state.h.toast.is_none());
        assert!(!toast_live(&rt));
    }

    #[test]
    fn sidebar_toast_dismiss_undo_and_rename_clear_without_resurrection() {
        let mut rt = phone_on(exchanges);
        let toast_live = |rt: &Runtime<State>| {
            rt.elements().into_iter().any(|e| !e.exiting && e.key.as_deref() == Some("toast"))
        };

        // Explicit × dismiss clears immediately and invalidates the pending timer.
        rt.update(|s, _| {
            s.list_open = true;
            s.set_archived("s2", true);
        });
        settle(&mut rt);
        let (id1, _) = rt.state.toast_timer.expect("timer scheduled");
        let ([x, y, w, h], _) = rt.presented("toast-dismiss").expect("dismiss button visible");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(rt.state.h.toast.is_none(), "× clears toast immediately");
        assert!(rt.state.toast_timer.is_none(), "× invalidates pending timer");
        assert!(!toast_live(&rt));

        // Switching to a chat and reopening the list on a phone does not bring the dismissed toast back.
        rt.update(|s, _| s.open(Some("s1".into())));
        settle(&mut rt);
        rt.update(|s, _| {
            s.list_open = true;
            s.expire_toast(id1);
        });
        settle(&mut rt);
        assert!(rt.state.h.toast.is_none());
        assert!(!toast_live(&rt));

        // Undo restores the chat and clears the archive toast immediately.
        rt.update(|s, _| s.set_archived("s3", true));
        settle(&mut rt);
        assert!(rt.state.h.is_archived("s3"));
        let ([x, y, w, h], _) = rt.presented("toast-undo").expect("Undo button visible");
        tap(&mut rt, (x + w * 0.5, y + h * 0.5));
        assert!(!rt.state.h.is_archived("s3"), "Undo restores the archived chat");
        assert!(rt.state.h.toast.is_none(), "Undo clears the toast immediately");
        assert!(rt.state.toast_timer.is_none());
        assert!(!toast_live(&rt));

        // Renaming a chat clears a lingering archive toast and completing the rename never resurrects it.
        rt.update(|s, _| s.set_archived("s4", true));
        settle(&mut rt);
        let (stale_id, _) = rt.state.toast_timer.expect("archive toast timer");
        assert!(toast_live(&rt));

        let from = rt.state.h.sent.len();
        rt.update(|s, _| s.rename("s3", "Renamed chat"));
        settle(&mut rt);
        assert!(rt.state.h.toast.is_none(), "rename clears stale archive toast");
        assert!(rt.state.toast_timer.is_none());
        assert!(!toast_live(&rt));

        let rename_id = calls(&rt, from).first().expect("rename RPC sent").0;
        answer(&mut rt, rename_id, json!({"session_id": "s3", "operation": "rename", "revision": 1, "title": "Renamed chat"}));
        rt.update(|s, _| s.expire_toast(stale_id));
        settle(&mut rt);
        assert!(rt.state.h.toast.is_none(), "completing rename does not resurrect archive toast");
        assert!(!toast_live(&rt));

        // A stale timer fired after a new error toast appears on a different page cannot clear it.
        rt.update(|s, _| {
            s.open_settings();
            s.show_toast("Couldn't rename: forbidden", true);
        });
        let (err_id, err_secs) = rt.state.toast_timer.expect("error toast timer");
        assert_eq!(err_secs, crate::hermes::TOAST_SECS);
        rt.update(|s, _| {
            s.page = crate::Page::Chat;
            s.list_open = true;
            s.expire_toast(stale_id);
        });
        settle(&mut rt);
        assert_eq!(rt.state.h.toast.as_ref().map(|t| t.id), Some(err_id), "stale timer cannot clear newer error toast after navigation");
        assert!(toast_live(&rt));
    }
}
