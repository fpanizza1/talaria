//! Headless scenes (`--scene demo`, `--scene grouped`, `--scene settings`, `--scene list` with
//! `--size 390x844` for the phone layout) for checking the UI
//! without a backend: `cargo run -- --snap target/demo.png --scene demo`.
//!
//! They drive the real protocol code by feeding it the frames a backend would send.

use serde_json::{Value, json};

use crate::State;
use crate::net::Inbound;

pub const SCENES: &[(&str, fn(&mut State))] =
    &[("demo", demo), ("grouped", grouped), ("settings", settings), ("search", search), ("rename", rename), ("cron", cron), ("models", models), ("idle", idle), ("list", list), ("draft", draft)];

fn feed(s: &mut State, v: Value) { s.h.on_inbound(Inbound::Frame(v)); }

fn event(s: &mut State, kind: &str, sid: &str, payload: Value) {
    feed(s, json!({"jsonrpc": "2.0", "method": "event", "params": {"type": kind, "session_id": sid, "payload": payload}}));
}

fn connected(s: &mut State) {
    s.cfg.url = "http://homelab.lan:9119".into();
    // Sends client.capabilities (1), session.list (2), the activity listing (3) and model.options (4).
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
    feed(s, json!({"jsonrpc": "2.0", "id": 2, "result": {"sessions": sessions}}));
    feed(s, json!({"jsonrpc": "2.0", "id": 4, "result": {"provider": "anthropic", "model": "claude-sonnet-5-5", "providers": [
        {"slug": "anthropic", "name": "Anthropic", "authenticated": true, "models": ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"]},
        {"slug": "deepseek", "name": "DeepSeek", "authenticated": true, "models": ["deepseek-flash", "deepseek-reasoner"]},
        {"slug": "openrouter", "name": "OpenRouter", "authenticated": false, "models": ["some/model"]},
    ]}}));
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

fn grouped(s: &mut State) {
    demo(s);
    s.cfg.group_by_channel = true;
    s.collapsed.insert("Slack".into());
}

fn settings(s: &mut State) {
    s.page = crate::Page::Settings;
    s.list_open = false;
    s.form.url = rune::TextEdit::new("http://homelab.lan:9119");
}

/// The chat list as a phone shows it, full screen (`--size 390x844`); wide windows show the demo.
fn list(s: &mut State) {
    grouped(s);
    s.cfg.group_by_channel = false;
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
    s.cron_form.open = true;
    s.cron_form.name = rune::TextEdit::new("Plant watering reminder");
    s.cron_form.schedule = rune::TextEdit::new("0 19 * * 2,5");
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
