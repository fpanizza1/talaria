//! Tear models of the client: short sequences of user actions against the real `src/hermes.rs`,
//! with replies still on the wire. No model keeps state of its own: messages are numbered in the
//! order they were sent and name their file, so what went wrong shows in the app and the backend.
mod app;
#[allow(dead_code)]
#[path = "../../src/hermes.rs"]
mod hermes;
mod net;

use app::{Act, App};
use serde_json::{Value, json};
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, expect_eq, serve_tests};

/// The client, on an older sidecar or on Hermes 1.0.
struct Client {
    v1: bool,
}

impl Host for Client {
    type App = App;
    type Action = Act;
    type Reply = ();
    type Snap = Value;

    fn open(&self, _: &HostCtx) -> Result<App, Failure> { Ok(App::new(self.v1)) }
    fn act(&self, app: &mut App, a: Act, _: &HostCtx) -> Result<(), Failure> {
        app.act(a);
        Ok(())
    }
    fn observe(&self, app: &App, _: &HostCtx) -> Option<Value> {
        let shown: std::collections::BTreeMap<_, _> = app.h.chats.keys().map(|k| (k.clone(), app.shown(k))).collect();
        let ran: std::collections::BTreeMap<_, _> = app.sessions.iter().map(|(k, s)| (k.clone(), json!({"turns": s.turns, "model": s.model}))).collect();
        Some(json!({"selected": app.h.selected, "shown": shown, "backend": ran, "model": app.h.current_model(), "up": app.up(), "down": app.down()}))
    }
}

#[derive(Clone)]
struct Model {
    v1: bool,
    id: &'static str,
    about: &'static str,
    choices: fn(&App) -> Vec<Act>,
    check: fn(&App) -> Result<(), Failure>,
}

impl Test for Model {
    type State = ();
    type Action = Act;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: if self.v1 { format!("{}-1.0", self.id) } else { self.id.into() },
            description: Some(self.about.into()),
            max_steps: Some(20),
            bug: None,
            services: None,
            hosts: vec!["client".into()],
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }
    fn hosts(&self) -> Hosts { Hosts::new().host("client", Client { v1: self.v1 }) }
    fn state(&self) {}
    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Act>> {
        let app = w.app::<App>("client");
        let mut acts = (self.choices)(app);
        if app.connected() {
            acts.push(Act::Settle);
            if app.up() > 0 {
                acts.push(Act::Serve);
            }
            if app.down() > 0 {
                acts.push(Act::Receive);
            }
        }
        acts.into_iter().map(Choice::exact).collect()
    }
    fn act(&self, w: &mut World<'_, ()>, a: Act) -> Result<(), Failure> {
        w.send("client", a);
        Ok(())
    }
    fn check(&self, w: &World<'_, ()>) -> Result<(), Failure> {
        let app = w.app::<App>("client");
        if app.at_rest() { (self.check)(app) } else { Ok(()) }
    }
}

/// `m3+file` → 3 (the first turn of `s1`, `old`, is 0).
fn number(text: &str) -> usize { text.trim_start_matches('m').trim_end_matches("+file").parse().unwrap_or(0) }

/// Every chat shows exactly the messages its session ran.
fn shows_what_ran(app: &App) -> Result<(), Failure> {
    for id in app.h.chats.keys().filter(|id| app.h.chats[*id].runtime_id.is_some()) {
        let ran: Vec<String> = app.sessions[id].turns.iter().map(|t| t.0.clone()).collect();
        expect_eq!("chat-shows-what-ran", app.shown(id), ran);
    }
    Ok(())
}

fn in_order(app: &App) -> Result<(), Failure> {
    for s in app.sessions.values() {
        let got: Vec<usize> = s.turns.iter().map(|t| number(&t.0)).collect();
        let mut want = got.clone();
        want.sort();
        expect_eq!("sent-in-order", got, want);
    }
    Ok(())
}

fn files_with_their_message(app: &App) -> Result<(), Failure> {
    for (text, files) in app.sessions.values().flat_map(|s| &s.turns) {
        expect_eq!("file-goes-with-its-message", (text, *files), (text, text.ends_with("+file") as usize));
    }
    Ok(())
}

fn main() {
    let models = vec![
        Model {
            v1: false,
            id: "display",
            about: "messages sent before a chat is live show once",
            choices: |_| vec![Act::Send { file: false }, Act::NewChat, Act::Open("s1".into())],
            check: shows_what_ran,
        },
        Model {
            v1: false,
            id: "order",
            about: "messages run in the order they were sent, whatever else is on the wire",
            choices: |_| vec![Act::Send { file: false }, Act::Pick("a".into()), Act::NewChat],
            check: in_order,
        },
        Model {
            v1: false,
            id: "files",
            about: "a file goes with the message it was attached to, and no message is lost",
            choices: |_| vec![Act::Send { file: false }, Act::Send { file: true }, Act::Open("s1".into())],
            check: files_with_their_message,
        },
        Model {
            v1: false,
            id: "uploads",
            about: "in a live chat, every message sent is run, with its own file",
            choices: |app| match app.h.selected {
                None => vec![Act::Open("s1".into())],
                _ => vec![Act::Send { file: true }, Act::Send { file: false }],
            },
            check: |app| {
                let ran: Vec<&String> = app.sessions["s1"].turns.iter().map(|t| &t.0).collect();
                let missing: Vec<String> = app.shown("s1").into_iter().filter(|m| !ran.contains(&m)).collect();
                expect_eq!("every-message-runs", missing, Vec::<String>::new());
                files_with_their_message(app)
            },
        },
        Model {
            v1: false,
            id: "model-pick",
            about: "the picker shows the model the chat runs on (`no…` models are refused)",
            choices: |app| match app.h.selected {
                None => vec![Act::Open("s1".into())],
                _ => ["a", "b", "no1", "no2"].map(|m| Act::Pick(m.into())).to_vec(),
            },
            check: |app| {
                if let Some(id) = &app.h.selected {
                    expect_eq!("picker-shows-the-model", app.h.current_model().map(|m| m.1), Some(app.sessions[id].model.clone()));
                }
                Ok(())
            },
        },
        Model {
            v1: false,
            id: "rewrite",
            about: "send, edit and rewind leave the chat as the backend has it",
            choices: |app| match app.h.selected {
                None => vec![Act::Open("s1".into())],
                _ => vec![Act::Send { file: false }, Act::Rewind { keep: 0 }, Act::Rewind { keep: 1 }, Act::Edit { turn: 0 }, Act::Edit { turn: 1 }],
            },
            check: shows_what_ran,
        },
        Model {
            v1: false,
            id: "search",
            about: "the results are for what the search field says",
            choices: |app| {
                let mut v: Vec<Act> = ["", "cat", "dog"].iter().filter(|q| **q != app.typed).map(|q| Act::Search(q.to_string())).collect();
                let (waiting, flying) = app.http();
                v.extend(waiting.then_some(Act::HttpFire));
                v.extend((0..flying).map(Act::HttpDone));
                v
            },
            check: |app| {
                // An empty field shows no results, whatever is left in them.
                if !app.typed.is_empty() {
                    expect_eq!("results-match-the-field", &app.h.search_query, &app.typed);
                }
                expect_eq!("search-ends", app.h.searching, false);
                Ok(())
            },
        },
        Model {
            v1: false,
            id: "dropped-message",
            about: "a message a dropped connection swallowed is still in the chat: run, shown, or named as lost",
            choices: |app| match (app.connected(), &app.h.selected) {
                (false, _) => vec![Act::Reconnect],
                (_, None) => vec![Act::Open("s1".into())],
                _ => vec![Act::Send { file: false }, Act::Drop],
            },
            check: |app| {
                let errors = app.h.chats.get("s1").into_iter().flat_map(|c| &c.items).filter_map(|i| match i {
                    hermes::Item::Error(e) => e.rsplit(' ').next().map(str::to_owned),
                    _ => None,
                });
                let known = errors.chain(app.shown("s1")).chain(app.sessions["s1"].turns.iter().map(|t| t.0.clone()));
                let known: std::collections::BTreeSet<usize> = known.map(|t| number(&t)).collect();
                let lost: Vec<usize> = (1..=app.sent).filter(|n| !known.contains(n)).collect();
                expect_eq!("no-message-vanishes", lost, Vec::<usize>::new());
                Ok(())
            },
        },
        Model {
            v1: false,
            id: "reconnect",
            about: "after a dropped connection nothing is left waiting for a reply that can't come",
            choices: |app| {
                if !app.connected() {
                    return vec![Act::Reconnect];
                }
                vec![Act::Send { file: false }, Act::AddTask, Act::Drop]
            },
            check: |app| {
                expect_eq!("task-form-unlocks", app.h.cron.adding, false);
                // Shown in a new chat that never came to be: neither sent nor refused.
                expect_eq!("new-chat-is-sent", app.shown(""), Vec::<String>::new());
                Ok(())
            },
        },
    ];
    let tests = models.into_iter().flat_map(|m| [m.clone(), Model { v1: true, ..m }]).map(|m| Box::new(m) as _).collect();
    if let Err(e) = serve_tests(tests) {
        eprintln!("talaria-tear: {e}");
        std::process::exit(1);
    }
}
