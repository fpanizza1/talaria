//! The Hermes side of the client: sessions, transcripts, and the JSON-RPC conversation with
//! the backend's `tui_gateway` (the same surface Hermes Desktop and the dashboard use).
//!
//! Requests carry numeric ids and are remembered in `pending` until their reply arrives.
//! Notifications arrive as `{"method": "event", "params": {"type", "session_id", "payload"}}`
//! and are routed by the *runtime* session id that `session.resume` / `session.create` hand out;
//! `runtime` maps those back to the stored ids the session list uses.

use std::collections::{HashMap, HashSet};

use rune::TextEdit;
use serde_json::{Value, json};

use crate::net::{Inbound, Net};

/// The key of the not-yet-created chat that "New chat" opens.
pub const DRAFT: &str = "";

/// The cron delivery target that reaches this app: the backend's `talaria` push platform.
pub const DELIVER_HERE: &str = "talaria";

#[derive(Clone, Debug)]
pub struct SessionRow {
    /// The stored session id.
    pub id: String,
    pub title: String,
    pub preview: String,
    /// The channel the conversation came in on: `telegram`, `discord`, `cli`, `gui`, ….
    pub source: String,
    /// When it started (Unix seconds), the order of last resort.
    pub started_at: f64,
    pub message_count: u64,
}

impl SessionRow {
    pub fn display_title(&self) -> &str {
        if !self.title.trim().is_empty() {
            self.title.trim()
        } else if !self.preview.trim().is_empty() {
            self.preview.trim()
        } else {
            "Untitled"
        }
    }
}

/// A provider the backend has credentials for, and its models.
#[derive(Clone, Debug)]
pub struct Provider {
    pub slug: String,
    pub name: String,
    pub models: Vec<String>,
}

/// The model picker's inventory (`model.options`).
#[derive(Default)]
pub struct Models {
    pub providers: Vec<Provider>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// The profile's default `(provider, model)`: what a new chat starts on.
    pub default: Option<(String, String)>,
}

/// A channel's display name.
pub fn channel_label(source: &str) -> String {
    match source.trim().to_ascii_lowercase().as_str() {
        "" | "unknown" => "Other".into(),
        "cli" => "CLI".into(),
        "tui" => "Terminal".into(),
        "gui" | "desktop" => "Desktop".into(),
        "webui" | "web" | "dashboard" => "Web".into(),
        "api" | "api_server" => "API".into(),
        "acp" => "Editor (ACP)".into(),
        "sms" => "SMS".into(),
        "whatsapp" => "WhatsApp".into(),
        "imessage" => "iMessage".into(),
        other => {
            let mut s = other.replace(['_', '-'], " ");
            if let Some(first) = s.get_mut(0..1) {
                first.make_ascii_uppercase();
            }
            s
        }
    }
}

pub enum Item {
    /// What the user sent, and its stored row (from a resumed transcript): the durable address
    /// an edit truncates at. `None` for messages sent here, and after a rewind (which rewrites
    /// the rows, so every id read earlier is stale).
    User { text: String, row_id: Option<i64>, files: Vec<String> },
    Assistant { text: String, streaming: bool },
    Tool { id: String, name: String, context: String, summary: String, done: bool },
    /// A slash command the user ran (`slash.exec`), and what it printed. Not part of the stored
    /// transcript: it shows until the chat is resumed.
    Command { text: String, output: String, error: bool, done: bool, turn: bool },
    Notice(String),
    Error(String),
    Approval(Approval),
    Clarify(Clarify),
}

pub struct Approval {
    pub request: Value,
    /// Hermes 1.0's session socket asks over an `approval.request` event, answered with
    /// `approval.respond`; older sidecars ask with a server request, answered with its frame.
    pub prompt_id: Option<String>,
    pub command: String,
    pub description: String,
    pub choices: Vec<String>,
    /// The choice sent, or why the request went away.
    pub outcome: Option<String>,
}

pub struct Clarify {
    pub request: Value,
    /// The event's prompt id (1.0), else `None` for a server request.
    pub prompt_id: Option<String>,
    pub questions: Vec<Question>,
    pub outcome: Option<String>,
}

pub struct Question {
    pub qid: String,
    pub text: String,
    pub choices: Vec<String>,
    pub answer: TextEdit,
}

/// The most a single attachment may be: the backend's cap for an image sent as bytes.
pub const ATTACH_MAX_BYTES: usize = 25 * 1024 * 1024;

/// A file picked to go with the next message.
#[derive(Clone)]
pub struct Attachment {
    pub name: String,
    pub data: std::sync::Arc<Vec<u8>>,
    /// An image the model can look at (PNG, JPEG, GIF, WebP or BMP, by its bytes); anything else
    /// is staged in the chat's workspace and referenced as `@file:`.
    pub image: bool,
}

impl Attachment {
    pub fn new(name: impl Into<String>, data: Vec<u8>) -> Attachment {
        let image = is_image(&data);
        Attachment { name: name.into(), data: std::sync::Arc::new(data), image }
    }
}

/// The image types the backend accepts, by their first bytes (as it checks them).
fn is_image(d: &[u8]) -> bool {
    d.starts_with(b"\x89PNG\r\n\x1a\n")
        || d.starts_with(b"\xff\xd8\xff")
        || d.starts_with(b"GIF87a")
        || d.starts_with(b"GIF89a")
        || d.starts_with(b"BM")
        || (d.len() >= 12 && d.starts_with(b"RIFF") && &d[8..12] == b"WEBP")
}

/// A message whose attachments are on their way up; it is submitted once they all are.
struct Outgoing {
    text: String,
    typed: String,
    /// Attachments still on the wire.
    left: usize,
    /// The `@file:` references of the files staged so far.
    refs: Vec<String>,
    error: Option<String>,
}

/// A message (or slash command) waiting its turn to go out.
struct Queued {
    text: String,
    files: Vec<Attachment>,
    command: bool,
    /// The command this message came from (a skill's prompt): its line already shows in the chat.
    from: Option<String>,
}

/// A message the connection dropped under, before the backend confirmed it.
struct Lost {
    /// What was submitted, and what the user typed for it.
    text: String,
    typed: String,
    /// How many earlier messages of the chat read the same: one more in the stored transcript
    /// means this one arrived.
    before: usize,
    /// Already handed back for the composer.
    returned: bool,
}

/// One step of the agent's task list (its todo tool).
#[derive(Clone, Debug)]
pub struct Todo {
    pub id: String,
    pub content: String,
    /// `pending`, `in_progress`, `completed` or `cancelled`.
    pub status: String,
    /// The step this one is a subtask of.
    pub parent: Option<String>,
}

/// A delegated worker (subagent) of a chat's turn.
#[derive(Clone, Debug)]
pub struct Subagent {
    pub id: String,
    pub goal: String,
    /// `running` until it ends: then `completed`, `failed`, `interrupted`, …
    pub status: String,
    /// What it did last ("Ran ls -la", "Thinking…"), or its summary once done.
    pub last: String,
    pub tools: u64,
    pub started: f64,
    /// How long it ran, once done.
    pub took: Option<f64>,
}

impl Subagent {
    pub fn running(&self) -> bool { self.status == "running" }
}

#[derive(Default)]
pub struct Chat {
    pub runtime_id: Option<String>,
    pub items: Vec<Item>,
    pub loading: bool,
    pub running: bool,
    /// "Thinking…", a status line from the agent, or none.
    pub activity: Option<String>,
    pub unread: bool,
    /// What was sent while it couldn't go out yet (the session isn't live, a rewind or an upload
    /// is on the wire, a new chat's model is being switched): goes in order once it can.
    queued: Vec<Queued>,
    /// Unconfirmed messages of a dropped connection, checked against the next resume's transcript.
    lost: Vec<Lost>,
    /// The model this chat runs on, `(provider, model)`, as the backend last reported it.
    pub model: Option<(String, String)>,
    /// A rewind (`session.undo`, once per removed turn) is on the wire.
    pub rewinding: bool,
    /// A message waiting for its attachments to reach the backend.
    outgoing: Option<Outgoing>,
    /// The agent's task list, newest snapshot (`todo.updated`), and its revision.
    pub todos: Vec<Todo>,
    todo_rev: i64,
    /// This turn's delegated workers, in the order they started.
    pub subagents: Vec<Subagent>,
    /// How full the context window is: tokens used, the window, percent.
    pub context: Option<(u64, u64, u64)>,
    /// Hermes 1.0's session socket: the execution generation its last snapshot, receipt or event
    /// named. `session.interrupt` there must name it (a stale one is refused).
    generation: Option<i64>,
    /// The session's revision there: `session.mutate` is fenced on it.
    revision: Option<i64>,
    /// Its items came from the local cache (`cache.rs`), not from the backend: shown until a
    /// resume replaces them, never as running.
    pub cached: bool,
}

impl Item {
    /// Whether it starts a user turn: a message, or a command that sent one (a skill).
    pub fn is_turn(&self) -> bool { matches!(self, Item::User { .. } | Item::Command { turn: true, .. }) }
}

impl Chat {
    pub fn needs_attention(&self) -> bool {
        self.items.iter().any(|i| match i {
            Item::Approval(a) => a.outcome.is_none(),
            Item::Clarify(c) => c.outcome.is_none(),
            _ => false,
        })
    }

    /// Keeps the revision and generation a snapshot or a mutation's receipt names.
    fn take_fences(&mut self, r: &Value) {
        self.revision = r.get("revision").and_then(Value::as_i64).or(self.revision);
        self.generation = r.get("execution_generation").and_then(Value::as_i64).or(self.generation);
    }

    /// Every user turn: the backend counts truncation ordinals and `session.undo` in these.
    pub fn turns(&self) -> usize { self.items.iter().filter(|i| i.is_turn()).count() }

    /// User turns from the start up to and including item `index`.
    pub fn turns_through(&self, index: usize) -> usize {
        self.items.iter().take(index + 1).filter(|i| i.is_turn()).count()
    }

    /// The index of user turn `turn` (0-based).
    fn turn_index(&self, turn: usize) -> Option<usize> {
        self.items.iter().enumerate().filter(|(_, i)| i.is_turn()).nth(turn).map(|(i, _)| i)
    }

    /// Drops user turn `turn` and everything after it. Rows are rewritten by the backend's
    /// truncation, so the ids still held are stale: edits fall back to ordinals until a resume.
    fn cut_at_turn(&mut self, turn: usize) {
        if let Some(i) = self.turn_index(turn) {
            self.items.truncate(i);
        }
        for item in self.items.iter_mut() {
            if let Item::User { row_id, .. } = item {
                *row_id = None;
            }
        }
    }

    /// Takes a task-list snapshot (`{todos, revision}`) unless a newer one is already here.
    fn set_todos(&mut self, j: &Value) {
        let Some(list) = j.get("todos").and_then(Value::as_array) else { return };
        let rev = j.get("revision").and_then(Value::as_i64).unwrap_or(0);
        if rev < self.todo_rev {
            return;
        }
        self.todo_rev = rev;
        self.todos = list
            .iter()
            .map(|t| Todo {
                id: str_of(t, "id"),
                content: str_of(t, "content"),
                status: Some(str_of(t, "status")).filter(|s| !s.is_empty()).unwrap_or_else(|| "pending".into()),
                parent: Some(str_of(t, "parent")).filter(|s| !s.is_empty()),
            })
            .collect();
    }

    /// Takes the context window's fill from a usage report (`context_used` / `_max` / `_percent`).
    fn set_usage(&mut self, u: &Value) {
        let n = |k: &str| u.get(k).and_then(Value::as_u64);
        if let (Some(used), Some(max)) = (n("context_used"), n("context_max")) {
            if max > 0 {
                self.context = Some((used, max, n("context_percent").unwrap_or(used * 100 / max)));
            }
        }
    }

    /// A `subagent.*` event: a worker starting, working, or done.
    fn on_subagent(&mut self, kind: &str, p: &Value) {
        let id = Some(str_of(p, "subagent_id")).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            format!("{}#{}", str_of(p, "goal"), p.get("task_index").and_then(Value::as_u64).unwrap_or(0))
        });
        let i = match self.subagents.iter().position(|s| s.id == id) {
            Some(i) => i,
            None => {
                self.subagents.push(Subagent {
                    id,
                    goal: String::new(),
                    status: "running".into(),
                    last: String::new(),
                    tools: 0,
                    started: now(),
                    took: None,
                });
                self.subagents.len() - 1
            }
        };
        let s = &mut self.subagents[i];
        let goal = str_of(p, "goal");
        if !goal.is_empty() {
            s.goal = first_line(&goal);
        }
        if let Some(n) = p.get("tool_count").and_then(Value::as_u64) {
            s.tools = n;
        }
        match kind {
            "subagent.tool" => {
                s.tools = s.tools.max(1);
                let name = str_of(p, "tool_name");
                let what = first_line(&str_of(p, "text"));
                s.last = match (name.is_empty(), what.is_empty()) {
                    (false, false) => format!("{name}: {what}"),
                    (false, true) => name,
                    _ => what,
                };
            }
            "subagent.thinking" => s.last = "Thinking…".into(),
            "subagent.complete" => {
                s.status = Some(str_of(p, "status")).filter(|v| !v.is_empty() && v != "running").unwrap_or_else(|| "completed".into());
                let summary = first_line(&str_of(p, "summary"));
                if !summary.is_empty() {
                    s.last = summary;
                }
                s.took = p.get("duration_seconds").and_then(Value::as_f64).or(Some(now() - s.started));
            }
            _ => {}
        }
    }

    /// Puts the queued messages at the end of a transcript that was just replaced.
    fn show_queued(&mut self) {
        for q in &self.queued {
            self.items.push(match (&q.from, q.command) {
                (Some(from), _) => Item::Command { text: from.clone(), output: String::new(), error: false, done: true, turn: true },
                (None, true) => Item::Command { text: q.text.clone(), output: String::new(), error: false, done: false, turn: false },
                (None, false) => Item::User { text: q.text.clone(), row_id: None, files: q.files.iter().map(|f| f.name.clone()).collect() },
            });
        }
    }

    /// Keeps messages the connection dropped under (oldest first), while the chat still shows them.
    fn lose(&mut self, messages: Vec<(String, String)>) {
        for (i, (text, typed)) in messages.iter().enumerate() {
            let shown = self.items.iter().filter(|x| matches!(x, Item::User { text: t, .. } if t == text || t == typed)).count();
            // This one, and those sent after it.
            let later = messages[i..].iter().filter(|m| m.1 == *typed).count() + self.queued.iter().filter(|q| q.text == *typed).count();
            self.lost.push(Lost { text: text.clone(), typed: typed.clone(), before: shown.saturating_sub(later), returned: false });
        }
    }

    /// Names the lost messages the (just loaded) transcript doesn't have, on every load until it
    /// does. The ones not handed back yet, as typed.
    fn show_lost(&mut self) -> Vec<String> {
        let items = &mut self.items;
        self.lost.retain(|l| items.iter().filter(|x| matches!(x, Item::User { text: t, .. } if *t == l.text || *t == l.typed)).count() <= l.before);
        let mut back = Vec::new();
        for l in self.lost.iter_mut() {
            let typed = if l.typed.is_empty() { "(attachments)" } else { &l.typed };
            items.push(Item::Error(format!("The connection dropped before Hermes got this message: {typed}")));
            if !std::mem::replace(&mut l.returned, true) && !l.typed.is_empty() {
                back.push(l.typed.clone());
            }
        }
        back
    }

    fn seal_assistant(&mut self) {
        if let Some(Item::Assistant { streaming, .. }) = self.items.last_mut() {
            *streaming = false;
        }
    }

    fn streamed_this_turn(&self) -> bool {
        for item in self.items.iter().rev() {
            match item {
                i if i.is_turn() => return false,
                Item::Assistant { text, .. } if !text.is_empty() => return true,
                _ => {}
            }
        }
        false
    }
}

/// One of the backend's slash completions (`complete.slash`).
#[derive(Clone, Debug)]
pub struct SlashItem {
    /// What replaces the composer's text from `replace_from` on.
    pub text: String,
    pub display: String,
    pub meta: String,
    /// `command` or `skill`.
    pub kind: String,
}

/// The completions for the composer's text, while it starts with `/`.
#[derive(Default)]
pub struct Slash {
    /// The text these items complete.
    pub query: String,
    pub items: Vec<SlashItem>,
    /// Where (in chars) the completion replaces the text.
    pub replace_from: usize,
    /// The text last asked about: older answers are dropped.
    want: String,
}

/// Whether composer text is a slash command rather than a message (`//` escapes one).
pub fn is_command(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('/') && !t.starts_with("//") && t.len() > 1 && !t[1..].starts_with(char::is_whitespace)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Conn {
    /// No backend configured.
    Idle,
    Connecting { attempt: u32, last_error: Option<String> },
    Connected,
    /// Gave up: an auth refusal, or the user stopped it.
    Failed(String),
}

enum Pending {
    /// A chat listing: `None` is Hermes 1.0's live one, `Some` the stored one (or an older
    /// backend's only one), with the live rows to add to it.
    List(Option<Vec<Value>>),
    Resume(String),
    Create,
    /// A `prompt.submit`: its text, and what the user typed for it.
    Submit { chat: String, text: String, typed: String },
    /// The Stop of a chat's turn.
    Stop,
    /// A lightweight resume (no history) so a chat that isn't open can be renamed (TUI sidecar).
    TitleResume { id: String, title: String },
    /// `session.title` on the TUI sidecar, or `session.mutate` operation `rename` on Hermes 1.0.
    Title { id: String, title: String, via_mutate: bool, retried: bool },
    /// `session.archive` on the TUI sidecar, or `session.mutate` operation `archive` on Hermes 1.0.
    Archive { id: String, archived: bool, via_mutate: bool, retried: bool },
    Search(String),
    ModelOptions,
    /// `config.set model` for a chat: what it was before (to undo a refusal), and whether the
    /// chat's queued first message waits for it (a new chat's pick lands before its first turn).
    ModelSet { chat: String, before: Option<(String, String)>, flush: bool, retried: bool },
    /// A truncating `prompt.submit` (an edited message), with its params for a resend.
    Edit { chat: String, params: Value },
    /// A `session.undo`, and how many more turns the rewind still drops after it.
    Undo { chat: String, remaining: usize },
    /// Hermes 1.0: a fresh snapshot of a chat about to be cut after its first `keep` user turns
    /// (of the `shown` it has here), for the stored rows there.
    CutRows { chat: String, keep: usize, shown: usize, cut: Cut },
    /// Hermes 1.0: `session.mutate` operation `rewind`, and an edited message to send after it.
    Rewind { chat: String, text: Option<String> },
    /// The fork itself: `session.branch`, or on Hermes 1.0 `session.mutate` operation `branch`.
    Branch(Fork),
    /// `process.stop`: the rest of a `/stop` on Hermes 1.0, and whether it also stopped a reply.
    StopWork { chat: String, command: String, replying: bool },
    /// A page of `/api/sessions`, for each chat's last activity time.
    Activity(usize),
    /// A page of `/api/sessions?archived=only`, staged until the last page arrives so the
    /// sidebar's Archive folder never flashes partial page counts mid-refresh.
    ArchivedList { offset: usize, rows: Vec<SessionRow>, started_seq: u64 },
    CronList,
    CronAct(String),
    CronAdd,
    CronRun(String),
    SkillList,
    /// `PUT /api/skills/toggle`, and the state it switched from (restored on a refusal).
    SkillToggle { name: String, was: bool },
    /// `GET /api/skills/hub/official`: the whole official catalog.
    MarketOfficial,
    /// `GET /api/skills/hub/sources`: featured skills and what the hub installed.
    MarketSources,
    /// `GET /api/skills/hub/search` for this query.
    MarketSearch(String),
    /// `POST /api/skills/hub/install` (or `uninstall`) of a skill, by hub identifier.
    MarketStart(String),
    /// `GET /api/actions/<action>/status` of that skill's install (or uninstall), and how many
    /// polls it has had.
    MarketPoll { ident: String, action: String, polls: u32 },
    /// `image.attach_bytes` or `file.attach` for a chat's outgoing message.
    Attach(String),
    /// `subagent.interrupt` or `subagent.steer` in a chat: what it was, for an error.
    SubagentAct { what: &'static str },
    /// `POST /api/plugins/talaria/register`.
    PushRegister,
    /// `GET /api/hermes/update/check`.
    HermesUpdateCheck,
    /// `POST /api/hermes/update`.
    HermesUpdateStart,
    /// `GET /api/actions/hermes-update/status`, and how many polls it has had.
    HermesUpdatePoll { polls: u32 },
    /// `complete.slash` for this composer text.
    SlashComplete(String),
    /// `slash.exec` (or `command.dispatch`, `dispatch`) of a command in a chat.
    Slash { chat: String, command: String, dispatch: bool },
    Ignore,
}

/// What a cut of a chat on Hermes 1.0 is for.
enum Cut {
    Fork(Fork),
    /// A rewind, and an edited message to send after it.
    Rewind(Option<String>),
}

/// A fork on the wire.
#[derive(Clone)]
struct Fork {
    parent: String,
    /// Keep only the first so many user turns; `None` keeps the whole chat.
    keep_turns: Option<usize>,
    /// The new chat's title, when the user gave one.
    name: String,
    /// The `/fork` that asked for it, to settle its line in the chat.
    command: Option<String>,
    /// Hermes 1.0: the stored row the fork ends at (`None`: the whole chat).
    through: Option<i64>,
    /// Already resent once with fresh fences.
    retried: bool,
}

/// Default auto-dismiss delay for sidebar toasts (seconds).
pub const TOAST_SECS: u64 = 4;
/// Longer auto-dismiss delay for the "Archived … [Undo]" toast so Undo stays usable.
pub const UNDO_TOAST_SECS: u64 = 6;

/// A banner at the foot of the sidebar: what just happened, or what went wrong.
pub struct Toast {
    /// Monotonic sequence id so an older timer never clears a newer toast.
    pub id: u64,
    pub text: String,
    pub error: bool,
    /// A chat that "Undo" un-archives.
    pub undo_archive: Option<String>,
}

/// A full-text search hit from the backend.
pub struct SearchHit {
    pub id: String,
    pub title: String,
    pub snippet: String,
    pub source: String,
}

pub struct CronJob {
    pub id: String,
    pub name: String,
    pub schedule: String,
    pub prompt: String,
    pub deliver: String,
    pub enabled: bool,
    pub next_run: String,
    pub last_run: String,
    pub last_status: String,
    pub last_error: String,
}

#[derive(Default)]
pub struct Cron {
    pub jobs: Vec<CronJob>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Jobs with an action on the wire.
    pub busy: Vec<String>,
    /// Bumped when a new job is created, so the form can clear itself.
    pub added: u64,
    pub adding: bool,
    pub add_error: Option<String>,
}

/// A skill installed on the backend (`/api/skills`): instructions the agent can load when a
/// task calls for them. Disabled ones stay installed but aren't offered to new sessions.
pub struct Skill {
    pub name: String,
    pub description: String,
    pub category: String,
    pub enabled: bool,
    /// `bundled`, `hub`, `external` or `agent` (written by Hermes itself).
    pub provenance: String,
    pub usage: u64,
}

#[derive(Default)]
pub struct Skills {
    pub list: Vec<Skill>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Skills with a toggle on the wire.
    pub busy: Vec<String>,
}

/// A skill on the Hermes Marketplace (the backend's skills hub): one of the official catalog's,
/// or a search hit from a community source.
#[derive(Clone)]
pub struct HubSkill {
    pub name: String,
    pub description: String,
    /// `official`, `clawhub`, `skills-sh`, `github`, …
    pub source: String,
    /// What installs it, e.g. `official/security/1password`.
    pub identifier: String,
    /// `builtin`, `trusted` or `community`.
    pub trust: String,
    /// The official catalog's category (empty for search hits).
    pub category: String,
    /// The official catalog says it is installed.
    pub installed: bool,
}

/// A marketplace install or uninstall running on the backend.
pub struct MarketJob {
    /// The skill's hub identifier.
    pub ident: String,
    pub name: String,
    pub install: bool,
}

#[derive(Default)]
pub struct Market {
    pub official: Vec<HubSkill>,
    pub featured: Vec<HubSkill>,
    /// Hub-installed skills: identifier → installed name (the backend's hub lock file).
    pub installed: HashMap<String, String>,
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// The query `results` answer, and whether a newer one is on the wire.
    pub query: String,
    pub results: Vec<HubSkill>,
    pub searching: bool,
    /// The query last asked for: older answers are dropped.
    want: String,
    pub search_error: Option<String>,
    /// Sources that didn't answer the search in time.
    pub timed_out: Vec<String>,
    pub jobs: Vec<MarketJob>,
}

impl Market {
    /// Whether a skill from the hub is installed (a ClawHub search hit answers to `clawhub/<slug>`).
    pub fn is_installed(&self, x: &HubSkill) -> bool {
        x.installed || self.installed_name(x).is_some()
    }

    /// The name a hub-installed skill has on the backend (what uninstalls it).
    pub fn installed_name(&self, x: &HubSkill) -> Option<&str> {
        self.installed
            .get(&x.identifier)
            .or_else(|| (x.source == "clawhub").then(|| self.installed.get(&format!("clawhub/{}", x.identifier))).flatten())
            .map(String::as_str)
    }

    pub fn job(&self, ident: &str) -> Option<&MarketJob> { self.jobs.iter().find(|j| j.ident == ident) }
}

pub struct Hermes {
    net: Net,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    pub conn: Conn,
    /// Most recent first, as the backend orders them (by last activity).
    pub sessions: Vec<SessionRow>,
    /// Archived chats, most recent first, loaded from `/api/sessions?archived=only`.
    pub archived_sessions: Vec<SessionRow>,
    pub archived_loaded: bool,
    pub archived_loading: bool,
    archived_dirty: bool,
    /// Optimistic archive/restore overrides kept across in-flight `ArchivedList` fetches:
    /// `(archived, settled_seq)` where `settled_seq` is set once the archive RPC succeeds so only
    /// a refresh started *after* it can drop the override.
    archived_keep: HashMap<String, (bool, Option<u64>)>,
    archived_mutation_seq: u64,
    /// Each chat's last real activity (Unix seconds): its last message, or a turn seen here.
    activity: HashMap<String, f64>,
    /// Message counts at the last listing, to notice chats that got new messages.
    seen_counts: HashMap<String, u64>,
    pub listed_once: bool,
    pub chats: HashMap<String, Chat>,
    runtime: HashMap<String, String>,
    pub selected: Option<String>,
    list_inflight: bool,
    list_dirty: bool,
    /// Chats created, forked or resumed while a `session.list` pair (`live` then `stored`) was
    /// in flight: kept across that stale response until the follow-up `list_dirty` refresh lands.
    list_keep: HashSet<String>,
    /// The backend predates Hermes 1.0's session listing (no `scope`): list with the old params.
    list_legacy: bool,
    /// The list call just failed once and was resent in the other format.
    list_retried: bool,
    /// This socket is Hermes 1.0's session authority (`hermes-gateway-v1`), not the TUI sidecar:
    /// its snapshots carry a `subscription_id`. Learned from the first create or resume.
    canonical: bool,
    /// Unique per connection, so submission ids never repeat across reconnects or launches.
    conn_nonce: u128,
    /// The `error.data` of the error being handled (a refused fence carries the fresh values).
    error_data: Value,
    /// Runtime ids of chats resumed only to be renamed (their history isn't loaded).
    title_runtime: HashMap<String, String>,
    pub toast: Option<Toast>,
    /// Monotonic counter for `toast` ids so stale timers never clear a newer toast.
    toast_seq: u64,
    /// A newly shown toast awaiting an auto-dismiss timer: `(toast_id, duration_secs)`.
    pub toast_timer: Option<(u64, u64)>,
    /// The query the current results answer, and the hits.
    pub search_query: String,
    pub search_hits: Vec<SearchHit>,
    pub searching: bool,
    /// The query last asked for: older answers are dropped.
    search_want: String,
    pub cron: Cron,
    pub skills: Skills,
    pub market: Market,
    pub models: Models,
    /// The model picked for the next new chat, before it exists.
    pub draft_model: Option<(String, String)>,
    /// System notifications to post (when the window isn't focused): chat id, title, body.
    pub notices: Vec<(String, String, String)>,
    /// Bumped by each session listing that arrives.
    pub list_seq: u64,
    /// A chat to open in the UI (a fork, once it exists).
    pub open_request: Option<String>,
    /// A fork is on the wire.
    pub forking: bool,
    /// A popup to show over the chat: title, detail, whether it is an error (a fork's outcome).
    pub flash: Option<(String, String, bool)>,
    /// The popup is a completion notice (a skill install or Hermes update, not a fork), for its icon.
    pub flash_check: bool,
    /// This install's push registration (Android), sent to the backend's talaria plugin on every
    /// connect so Hermes can notify this phone.
    push: Option<PushRegistration>,
    /// Whether that registration reached the backend's talaria plugin.
    pub push_state: PushState,
    /// A newer Hermes release on the connected backend, and how far updating it got.
    pub hermes_update: HermesUpdate,
    /// A `GET /api/hermes/update/check` is on the wire.
    hermes_update_checking: bool,
    /// The slash completions for the composer.
    pub slash: Slash,
    /// Text a command asked to put in the composer (`prefill`), for the UI to take.
    pub prefill: Option<String>,
    /// An edited message that couldn't be sent, for the composer (unless a draft is there).
    pub unsent: Option<String>,
    /// The chat list, a transcript or the selection changed in a way worth keeping in the local
    /// cache: the UI writes it and clears this.
    pub cache_dirty: bool,
    /// Every call sent, for tests to read.
    #[cfg(test)]
    pub sent: Vec<Value>,
}

/// Push notifications on the connected backend, as this install's last registration found them.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum PushState {
    /// Not registered yet (no registration to send, or not connected).
    #[default]
    Unknown,
    /// Registered: Hermes notifies this phone.
    On,
    /// The backend has no talaria plugin (its register route answered 404).
    NoPlugin,
    /// The registration failed otherwise.
    Failed(String),
}

/// The prompt Settings' "Set up on Hermes" puts in a new chat's composer (the user sends it): Hermes installs its side of push notifications.
pub const PUSH_SETUP_PROMPT: &str = "Set up push notifications for the Talaria app (the client I'm using right now) on this Hermes. It needs only the `talaria` plugin: no keys, tokens or env variables, since the app registers itself once the plugin is there.

1. Install it (this also replaces an older copy and enables it): `hermes plugins install fpanizza1/talaria-hermes-plugin --force --yes-deps --enable`
2. If an older setup left `TALARIA_FCM_SERVICE_ACCOUNT` or `TALARIA_HOME_CHANNEL` in the .env, remove those lines: they are no longer used.
3. Don't restart the gateway yourself (this chat runs in it): the install loads the plugin into the running gateway, and Talaria registers as soon as your reply finishes. If the install says a restart is needed, tell me in your reply instead.
4. Reply with a one-line summary of what you did.";

/// What the backend's talaria plugin (hermes-plugin/talaria) needs to push to this install: its id,
/// its FCM token, the base64 AES-256 key pushes are sealed with, and a name for the device list.
#[derive(Clone, Debug, PartialEq)]
pub struct PushRegistration {
    pub device: String,
    pub token: String,
    pub key: String,
    pub name: String,
}

pub const HERMES_RELEASES_URL: &str = "https://github.com/NousResearch/hermes-agent/releases";

/// A newer Hermes version or upstream commits reported by `GET /api/hermes/update/check`.
#[derive(Clone, Debug, PartialEq)]
pub struct HermesRelease {
    /// Dismiss key identifying this offered update (`source_version`, newest commit sha, or behind count).
    pub key: String,
    /// Running version on the backend (e.g. `"1.0.2"`), if reported.
    pub current: String,
    /// Target version on a release channel (e.g. `"1.0.3"`), if reported.
    pub target: Option<String>,
    /// Commits behind upstream (`> 0` known count, `-1` unknown count).
    pub behind: Option<i64>,
    /// Release channel or branch name (e.g. `"stable"`, `"main"`).
    pub channel: Option<String>,
    /// Tracked git branch, when not pinned to a release version.
    pub branch: Option<String>,
    /// Whether `POST /api/hermes/update` can update this backend in place (git install).
    pub can_apply: bool,
    /// Command to update manually when `can_apply` is false.
    pub command: String,
    /// Server-supplied note, when present.
    pub message: Option<String>,
}

impl HermesRelease {
    /// Release notes or branch commit log on GitHub.
    pub fn page(&self) -> String {
        if self.target.is_none()
            && let Some(branch) = &self.branch
        {
            return format!("https://github.com/NousResearch/hermes-agent/commits/{branch}");
        }
        HERMES_RELEASES_URL.to_owned()
    }

    /// Plain summary for the sidebar update card.
    pub fn detail(&self) -> String {
        let current = self.current.trim().trim_start_matches('v');
        let base = if let Some(target) = self.target.as_deref().map(|s| s.trim().trim_start_matches('v')).filter(|s| !s.is_empty()) {
            if !current.is_empty() && current != target {
                format!("Hermes {target} · running {current}")
            } else {
                format!("Hermes {target}")
            }
        } else {
            let commits = match self.behind {
                Some(1) => "1 new commit".to_owned(),
                Some(n) if n > 1 => format!("{n} new commits"),
                _ => "Newer build available".to_owned(),
            };
            if !current.is_empty() {
                format!("{commits} · running {current}")
            } else {
                commits
            }
        };
        if !self.can_apply {
            if !self.command.is_empty() {
                return format!("{base}\nRun: {}", self.command);
            }
            if let Some(msg) = &self.message {
                return format!("{base}\n{msg}");
            }
        }
        base
    }
}

/// Where the sidebar's Hermes update card is at.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum HermesUpdate {
    #[default]
    None,
    Available(HermesRelease),
    Updating {
        release: HermesRelease,
        action_id: Option<String>,
        detail: String,
    },
    Failed(HermesRelease, String),
}

impl HermesUpdate {
    pub fn release(&self) -> Option<&HermesRelease> {
        match self {
            HermesUpdate::None => None,
            HermesUpdate::Available(r) | HermesUpdate::Updating { release: r, .. } | HermesUpdate::Failed(r, _) => Some(r),
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self, HermesUpdate::Updating { .. })
    }
}

impl Hermes {
    pub fn new(net: Net) -> Hermes {
        Hermes {
            net,
            next_id: 1,
            pending: HashMap::new(),
            conn: Conn::Idle,
            sessions: Vec::new(),
            archived_sessions: Vec::new(),
            archived_loaded: false,
            archived_loading: false,
            archived_dirty: false,
            archived_keep: HashMap::new(),
            archived_mutation_seq: 0,
            activity: HashMap::new(),
            seen_counts: HashMap::new(),
            listed_once: false,
            chats: HashMap::new(),
            runtime: HashMap::new(),
            selected: None,
            list_inflight: false,
            list_dirty: false,
            list_keep: HashSet::new(),
            list_legacy: false,
            list_retried: false,
            canonical: false,
            conn_nonce: 0,
            error_data: Value::Null,
            title_runtime: HashMap::new(),
            toast: None,
            toast_seq: 0,
            toast_timer: None,
            search_query: String::new(),
            search_hits: Vec::new(),
            searching: false,
            search_want: String::new(),
            cron: Cron::default(),
            skills: Skills::default(),
            market: Market::default(),
            models: Models::default(),
            draft_model: None,
            notices: Vec::new(),
            list_seq: 0,
            open_request: None,
            forking: false,
            flash: None,
            flash_check: false,
            push: None,
            push_state: PushState::Unknown,
            hermes_update: HermesUpdate::None,
            hermes_update_checking: false,
            slash: Slash::default(),
            prefill: None,
            unsent: None,
            cache_dirty: false,
            #[cfg(test)]
            sent: Vec::new(),
        }
    }

    pub fn net(&self) -> &Net { &self.net }

    /// The id of the last request sent (headless scenes reply to it).
    #[allow(dead_code)]
    pub fn last_id(&self) -> u64 { self.next_id - 1 }

    /// Requests still waiting for an answer (headless scenes reply to them).
    #[allow(dead_code)]
    pub fn pending_ids(&self) -> Vec<u64> { self.pending.keys().copied().collect() }

    fn call(&mut self, method: &str, mut params: Value, why: Pending) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        // Hermes 1.0's session socket refuses a send without an idempotency key (a bare
        // `invalid_params`); the older sidecar refuses the key as unknown. Sent only to the former.
        if method == "prompt.submit" && self.canonical && params.get("submission_id").is_none() {
            params["submission_id"] = json!(format!("talaria-{}-{id}", self.conn_nonce));
        }
        self.pending.insert(id, why);
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.net.send(&frame);
        #[cfg(test)]
        self.sent.push(frame);
        id
    }

    fn respond(&self, request: &Value, result: Value) {
        self.net.send(&json!({"jsonrpc": "2.0", "id": request, "result": result}));
    }

    pub fn current(&self) -> Option<&Chat> { self.chats.get(self.selected.as_deref().unwrap_or(DRAFT)) }

    pub fn row(&self, id: &str) -> Option<&SessionRow> {
        self.sessions.iter().find(|r| r.id == id).or_else(|| self.archived_sessions.iter().find(|r| r.id == id))
    }

    pub fn is_archived(&self, id: &str) -> bool {
        self.archived_sessions.iter().any(|r| r.id == id)
    }

    pub fn clear_archived(&mut self) {
        self.archived_sessions.clear();
        self.archived_loaded = false;
        self.archived_loading = false;
        self.archived_dirty = false;
        self.archived_keep.clear();
    }

    /// Loads archived chats from `/api/sessions?archived=only` (100 per page, up to 300).
    pub fn refresh_archived(&mut self) {
        if self.conn != Conn::Connected {
            return;
        }
        if self.archived_loading {
            self.archived_dirty = true;
            return;
        }
        self.archived_loading = true;
        self.load_archived(0, Vec::new(), self.archived_mutation_seq);
    }

    fn load_archived(&mut self, offset: usize, rows: Vec<SessionRow>, started_seq: u64) {
        let path = format!("/api/sessions?archived=only&limit=100&offset={offset}&order=recent");
        self.http("GET", path, None, Pending::ArchivedList { offset, rows, started_seq }, None);
    }

    // ---------------------------------------------------------------- user actions

    pub fn refresh_list(&mut self) {
        if self.conn != Conn::Connected {
            return;
        }
        if self.list_inflight {
            self.list_dirty = true;
            return;
        }
        self.list_inflight = true;
        // Hermes 1.0's gateway splits its chats: `live` has the ones running or open somewhere,
        // `stored` the rest. Live goes first, so a chat that ends between the two is in both, not in
        // neither. Each takes at most 200, and adds the previews only with `picker`; older backends
        // refuse those params.
        if self.list_legacy {
            self.call("session.list", json!({"limit": 300}), Pending::List(Some(Vec::new())));
        } else {
            self.call("session.list", json!({"limit": 200, "scope": "live", "picker": true}), Pending::List(None));
        }
    }

    pub fn select(&mut self, id: Option<String>) {
        if self.selected != id {
            self.cache_dirty = true;
        }
        self.selected = id.clone();
        let Some(id) = id else {
            self.chats.entry(DRAFT.into()).or_default();
            return;
        };
        let chat = self.chats.entry(id.clone()).or_default();
        chat.unread = false;
        if chat.runtime_id.is_none() && !chat.loading {
            self.resume(&id);
        }
    }

    fn resume(&mut self, id: &str) {
        if self.conn != Conn::Connected {
            return;
        }
        if let Some(chat) = self.chats.get_mut(id) {
            chat.loading = true;
        }
        // Resuming promotes a stored chat to live on Hermes 1.0: if a `live` -> `stored` listing
        // is already in flight, this chat can slip between the two calls, so keep it across that
        // response and schedule a fresh listing right after.
        if self.list_inflight {
            self.list_dirty = true;
            self.list_keep.insert(id.to_owned());
        }
        self.call("session.resume", json!({"session_id": id}), Pending::Resume(id.to_owned()));
    }

    pub fn send(&mut self, text: String) { self.send_with(text, Vec::new()); }

    /// Sends a message with attachments (a slash command takes none).
    pub fn send_with(&mut self, text: String, files: Vec<Attachment>) {
        let text = text.trim().to_owned();
        if text.is_empty() && files.is_empty() {
            return;
        }
        let key = self.selected.clone().unwrap_or_default();
        let command = files.is_empty() && is_command(&text);
        let chat = self.chats.entry(key.clone()).or_default();
        if command {
            chat.items.push(Item::Command { text: text.clone(), output: String::new(), error: false, done: false, turn: false });
        } else {
            chat.items.push(Item::User { text: text.clone(), row_id: None, files: files.iter().map(|f| f.name.clone()).collect() });
            chat.running = true;
            chat.activity = Some(if files.is_empty() { "Sending…".into() } else { "Uploading…".into() });
            // A new turn: the last one's finished workers go.
            chat.subagents.retain(Subagent::running);
        }
        if let Some(rt) = chat.runtime_id.clone() {
            // `/stop` doesn't wait behind what it may be there to stop.
            if command && text.trim_start_matches('/').eq_ignore_ascii_case("stop") {
                return self.run_command(&key, &rt, text);
            }
            let first = chat.queued.is_empty();
            chat.queued.push(Queued { text, files, command, from: None });
            // Behind others, it goes when they do.
            if first {
                self.flush_queued(&key);
            }
            return;
        }
        chat.queued.push(Queued { text, files, command, from: None });
        if key == DRAFT {
            // The first message of a new chat creates the session, then is submitted to it.
            // Name our launch label: Hermes 1.0 otherwise files an app chat as `cli`, the same
            // as a terminal session (the plugin's reply pushes key on this label).
            if !self.pending.values().any(|p| matches!(p, Pending::Create)) && self.conn == Conn::Connected {
                if self.list_inflight {
                    self.list_dirty = true;
                }
                self.call("session.create", json!({"source": "tui"}), Pending::Create);
            }
        } else if !chat.loading {
            self.resume(&key);
        }
    }

    /// Submits a message to a live session: at once, or once its attachments are up (images
    /// queued for the turn with `image.attach_bytes`, other files staged with `file.attach`,
    /// whose `@file:` references go at the end of the text).
    fn submit(&mut self, key: &str, rt: &str, text: String, files: Vec<Attachment>) {
        if files.is_empty() {
            self.submit_text(key, rt, text.clone(), text);
            return;
        }
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD;
        if let Some(chat) = self.chats.get_mut(key) {
            chat.outgoing = Some(Outgoing { typed: text.clone(), text, left: files.len(), refs: Vec::new(), error: None });
        }
        for f in files {
            let data = b64.encode(f.data.as_slice());
            if f.image {
                self.call("image.attach_bytes", json!({"session_id": rt, "content_base64": data, "filename": f.name}), Pending::Attach(key.to_owned()));
            } else {
                let url = format!("data:application/octet-stream;base64,{data}");
                self.call("file.attach", json!({"session_id": rt, "data_url": url, "name": f.name}), Pending::Attach(key.to_owned()));
            }
        }
    }

    fn submit_text(&mut self, key: &str, rt: &str, text: String, typed: String) {
        self.call("prompt.submit", json!({"session_id": rt, "text": text}), Pending::Submit { chat: key.to_owned(), text, typed });
    }

    /// Whether a message to this live chat has to wait: a rewind would drop it, or it would take
    /// the files being uploaded for the one before it.
    fn held(&self, key: &str) -> bool {
        self.chats.get(key).is_some_and(|c| c.outgoing.is_some())
            || self.pending.values().any(|p| match p {
                Pending::Undo { chat, .. } | Pending::Rewind { chat, .. } | Pending::CutRows { chat, cut: Cut::Rewind(_), .. } => chat == key,
                _ => false,
            })
    }

    /// One attachment of a chat's outgoing message got its answer: the `@file:` reference of a
    /// staged file, or an error. Once all have, the message goes (or the turn fails).
    fn attached(&mut self, key: &str, reference: Option<String>, error: Option<String>) {
        let Some(chat) = self.chats.get_mut(key) else { return };
        let Some(out) = chat.outgoing.as_mut() else { return };
        out.left = out.left.saturating_sub(1);
        out.refs.extend(reference.filter(|r| !r.is_empty()));
        if out.error.is_none() {
            out.error = error;
        }
        if out.left > 0 {
            return;
        }
        let out = chat.outgoing.take().unwrap();
        if let Some(e) = out.error {
            chat.items.push(Item::Error(format!("Couldn't attach a file: {e}")));
            chat.running = false;
            chat.activity = None;
            return self.flush_queued(key);
        }
        let Some(rt) = chat.runtime_id.clone() else { return };
        let mut text = out.text;
        if !out.refs.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&out.refs.join("\n"));
        }
        if text.is_empty() {
            text = "(image attached)".into();
        }
        chat.activity = Some("Sending…".into());
        self.submit_text(key, &rt, text, out.typed);
        self.flush_queued(key);
    }

    /// Stops a delegated worker of a chat's turn.
    pub fn subagent_stop(&mut self, chat: &str, id: &str) {
        let Some(rt) = self.chats.get(chat).and_then(|c| c.runtime_id.clone()) else { return };
        self.call("subagent.interrupt", json!({"session_id": rt, "subagent_id": id}), Pending::SubagentAct { what: "stop" });
    }

    /// Sends guidance to a delegated worker; it reads it at its next step.
    pub fn subagent_steer(&mut self, chat: &str, id: &str, text: &str) {
        let Some(rt) = self.chats.get(chat).and_then(|c| c.runtime_id.clone()) else { return };
        self.call("subagent.steer", json!({"session_id": rt, "subagent_id": id, "text": text.trim()}), Pending::SubagentAct { what: "steer" });
    }

    /// Runs a slash command in a live chat: `slash.exec`, which says when a command must go
    /// through `command.dispatch` instead (skills).
    fn run_command(&mut self, chat: &str, rt: &str, command: String) {
        // Hermes 1.0's gateway refuses the commands a client runs itself (`unsupported_command`):
        // the ones this app has a control for run here instead.
        let name = command.trim_start().trim_start_matches('/').split_whitespace().next().unwrap_or("").to_ascii_lowercase();
        match name.as_str() {
            "branch" | "fork" => {
                if !self.can_fork(chat) {
                    let why = if self.canonical && self.chats.get(chat).is_some_and(|c| c.running) {
                        "Wait for the reply to finish, then fork the chat"
                    } else {
                        "The chat can't be forked right now"
                    };
                    return self.command_done(chat, &command, why.into(), true);
                }
                // `--here` is for messaging threads: a fork always opens here.
                let arg = command.trim_start().split_once(char::is_whitespace).map(|(_, a)| a.trim()).unwrap_or("");
                let name = match arg.split_once(char::is_whitespace) {
                    _ if arg == "--here" => "",
                    Some(("--here", rest)) => rest.trim(),
                    _ => arg,
                };
                let name = name.to_owned();
                return self.start_fork(Fork { parent: chat.to_owned(), keep_turns: None, name, command: Some(command), through: None, retried: false });
            }
            // The reply, then this session's background processes and workers. The older sidecar's
            // `process.stop` kills every chat's processes, so there only a reply is stopped here.
            "stop" if self.canonical => {
                let replying = self.chats.get(chat).is_some_and(|c| c.running);
                if replying {
                    self.interrupt(chat);
                }
                self.call("process.stop", json!({"session_id": rt}), Pending::StopWork { chat: chat.to_owned(), command, replying });
                return;
            }
            "stop" if self.chats.get(chat).is_some_and(|c| c.running) => {
                self.interrupt(chat);
                return self.command_done(chat, &command, "Stopped the reply".into(), false);
            }
            _ => {}
        }
        self.call("slash.exec", json!({"session_id": rt, "command": command}), Pending::Slash { chat: chat.to_owned(), command, dispatch: false });
    }

    fn dispatch_command(&mut self, chat: &str, command: String) {
        let Some(rt) = self.chats.get(chat).and_then(|c| c.runtime_id.clone()) else {
            return self.command_done(chat, &command, "The chat isn't open".into(), true);
        };
        let body = command.trim_start().trim_start_matches('/');
        let (name, arg) = body.split_once(char::is_whitespace).map(|(n, a)| (n, a.trim())).unwrap_or((body, ""));
        self.call(
            "command.dispatch",
            json!({"session_id": rt, "name": name, "arg": arg}),
            Pending::Slash { chat: chat.to_owned(), command, dispatch: true },
        );
    }

    /// Settles the chat's pending line for `command` (the latest one still running).
    fn command_done(&mut self, chat: &str, command: &str, out: String, failed: bool) {
        let Some(c) = self.chats.get_mut(chat) else { return };
        let found = c.items.iter_mut().rev().find_map(|i| match i {
            Item::Command { text, output, error, done, .. } if !*done && text == command => Some((output, error, done)),
            _ => None,
        });
        match found {
            Some((output, error, done)) => {
                *output = out;
                *error = failed;
                *done = true;
            }
            // The transcript was replaced (a resume) while it ran: show it again.
            None => c.items.push(Item::Command { text: command.to_owned(), output: out, error: failed, done: true, turn: false }),
        }
    }

    /// A command's result: printed output, a message to send as the next turn, text for the
    /// composer, or an alias to run instead.
    fn on_command(&mut self, chat: String, command: String, r: Value) {
        let mut out = str_of(&r, "output");
        let warning = str_of(&r, "warning");
        if !warning.is_empty() {
            out = if out.is_empty() { warning } else { format!("{out}\n\n{warning}") };
        }
        match str_of(&r, "type").as_str() {
            "alias" => {
                let target = str_of(&r, "target");
                let arg = command.trim_start().split_once(char::is_whitespace).map(|(_, a)| a.trim()).unwrap_or("");
                let next = format!("/{} {arg}", target.trim_start_matches('/')).trim_end().to_owned();
                self.command_done(&chat, &command, format!("→ {next}"), false);
                self.chats.entry(chat.clone()).or_default().items.push(Item::Command { text: next.clone(), output: String::new(), error: false, done: false, turn: false });
                self.dispatch_command(&chat, next);
            }
            "send" | "skill" => {
                let message = str_of(&r, "message");
                self.command_done(&chat, &command, str_of(&r, "notice"), false);
                let Some(c) = self.chats.get_mut(&chat) else { return };
                if c.runtime_id.is_none() || message.trim().is_empty() {
                    return;
                }
                c.running = true;
                c.activity = Some("Sending…".into());
                if let Some(Item::Command { turn, .. }) = c.items.iter_mut().rev().find(|i| matches!(i, Item::Command { text, .. } if *text == command)) {
                    *turn = true;
                }
                let first = c.queued.is_empty();
                c.queued.push(Queued { text: message, files: Vec::new(), command: false, from: Some(command) });
                if first {
                    self.flush_queued(&chat);
                }
            }
            "prefill" => {
                self.command_done(&chat, &command, str_of(&r, "notice"), false);
                self.prefill = Some(str_of(&r, "message"));
            }
            _ => self.command_done(&chat, &command, if out == "(no output)" { String::new() } else { out }, false),
        }
    }

    /// Asks the backend what completes `text`, when it is a slash command being typed.
    pub fn complete_slash(&mut self, text: &str) {
        if text == self.slash.want {
            return;
        }
        self.slash.want = text.to_owned();
        if self.conn != Conn::Connected || !text.starts_with('/') || text.starts_with("//") || text.contains('\n') {
            self.slash.items.clear();
            self.slash.query.clear();
            return;
        }
        let mut params = json!({"text": text});
        if let Some(rt) = self.current().and_then(|c| c.runtime_id.clone()) {
            params["session_id"] = json!(rt);
        }
        self.call("complete.slash", params, Pending::SlashComplete(text.to_owned()));
    }

    /// Stops the reply in the open chat.
    pub fn stop(&mut self) {
        let chat = self.selected.clone().unwrap_or_default();
        self.interrupt(&chat);
    }

    fn interrupt(&mut self, chat: &str) {
        let Some(chat) = self.chats.get(chat) else { return };
        if let Some(rt) = chat.runtime_id.clone() {
            let mut params = json!({"session_id": rt});
            if self.canonical {
                params["execution_generation"] = json!(chat.generation.unwrap_or(0));
            }
            self.call("session.interrupt", params, Pending::Stop);
        }
    }

    pub fn answer_approval(&mut self, chat: &str, index: usize, choice: &str) {
        let Some(Item::Approval(a)) = self.chats.get_mut(chat).and_then(|c| c.items.get_mut(index)) else { return };
        if a.outcome.is_some() {
            return;
        }
        a.outcome = Some(choice.to_owned());
        let request = a.request.clone();
        let prompt_id = a.prompt_id.clone();
        match prompt_id {
            // 1.0's event prompt: answered by id on the session socket.
            Some(prompt_id) => {
                let Some(rt) = self.runtime_for(chat) else { return };
                let generation = self.chats.get(chat).and_then(|c| c.generation).unwrap_or(0);
                self.call(
                    "approval.respond",
                    json!({"session_id": rt, "execution_generation": generation,
                        "prompt_id": prompt_id, "choice": choice}),
                    Pending::Ignore,
                );
            }
            None => self.respond(&request, json!({"choice": choice})),
        }
    }

    pub fn answer_clarify(&mut self, chat: &str, index: usize, skip: bool) {
        let Some(Item::Clarify(c)) = self.chats.get_mut(chat).and_then(|c| c.items.get_mut(index)) else { return };
        if c.outcome.is_some() {
            return;
        }
        let request = c.request.clone();
        let prompt_id = c.prompt_id.clone();
        if skip {
            c.outcome = Some("skipped".into());
            match prompt_id {
                Some(prompt_id) => {
                    let Some(rt) = self.runtime_for(chat) else { return };
                    let generation = self.chats.get(chat).and_then(|c| c.generation).unwrap_or(0);
                    self.call(
                        "clarify.respond",
                        json!({"session_id": rt, "execution_generation": generation,
                            "prompt_id": prompt_id, "answer": ""}),
                        Pending::Ignore,
                    );
                }
                None => self.respond(&request, json!({"outcome": "cancelled"})),
            }
            return;
        }
        let first = c.questions.first().map(|q| q.answer.text.trim().to_owned()).unwrap_or_default();
        c.outcome = Some("answered".into());
        match prompt_id {
            Some(prompt_id) => {
                let Some(rt) = self.runtime_for(chat) else { return };
                let generation = self.chats.get(chat).and_then(|c| c.generation).unwrap_or(0);
                self.call(
                    "clarify.respond",
                    json!({"session_id": rt, "execution_generation": generation,
                        "prompt_id": prompt_id, "answer": first}),
                    Pending::Ignore,
                );
            }
            None => {
                let answers: serde_json::Map<String, Value> =
                    c.questions.iter().map(|q| (q.qid.clone(), Value::String(q.answer.text.trim().to_owned()))).collect();
                self.respond(&request, json!({"answers": answers, "outcome": "submitted"}));
            }
        }
    }

    /// The live session id a chat's requests go to.
    fn runtime_for(&self, chat: &str) -> Option<String> {
        self.chats.get(chat).and_then(|c| c.runtime_id.clone())
    }

    // ------------------------------------------------------------ edit, rewind, fork

    /// Whether a chat's transcript can be rewritten now (edit, rewind): it is live and idle.
    pub fn can_rewrite(&self, chat: &str) -> bool {
        self.conn == Conn::Connected
            && self.chats.get(chat).is_some_and(|c| c.runtime_id.is_some() && !c.running && !c.rewinding && !c.loading && c.queued.is_empty())
    }

    /// Whether a chat can be forked now: it is live. A running turn is fine on the older sidecar
    /// (the fork copies what is stored so far); Hermes 1.0 forks only an idle chat.
    pub fn can_fork(&self, chat: &str) -> bool {
        self.conn == Conn::Connected
            && !self.forking
            && self.chats.get(chat).is_some_and(|c| c.runtime_id.is_some() && !c.rewinding && !c.loading && !(self.canonical && c.running))
    }

    /// Replaces user message `index` with `text`: the backend drops that turn and everything
    /// after it, then runs `text` in its place (`prompt.submit` with a truncation target; on
    /// Hermes 1.0 a rewind, then a plain `prompt.submit`).
    pub fn edit(&mut self, chat_id: &str, index: usize, text: &str) {
        let text = text.trim().to_owned();
        if text.is_empty() || !self.can_rewrite(chat_id) {
            return;
        }
        let chat = self.chats.get_mut(chat_id).unwrap();
        let Some(Item::User { row_id, .. }) = chat.items.get(index) else { return };
        let row_id = *row_id;
        let turn = chat.turns_through(index) - 1;
        let shown = chat.turns();
        let later = shown - turn - 1;
        let rt = chat.runtime_id.clone().unwrap();
        // Explicit consent for each kind of cut, as Hermes Desktop sends it: the stored row is
        // the durable target; the ordinal is the fallback for messages sent since the resume.
        let mut params = json!({"session_id": rt, "text": text, "confirm_truncate": true});
        match row_id {
            Some(id) => {
                params["truncate_before_row_id"] = json!(id);
                params["confirm_empty_truncate"] = json!(true);
            }
            None => {
                params["truncate_before_user_ordinal"] = json!(turn);
                if turn == 0 {
                    params["confirm_empty_truncate"] = json!(true);
                }
            }
        }
        if later > 0 {
            params["confirm_deep_truncate"] = json!(true);
        }
        chat.cut_at_turn(turn);
        let sent = text.clone();
        chat.items.push(Item::User { text, row_id: None, files: Vec::new() });
        chat.running = true;
        chat.activity = Some("Sending…".into());
        if self.canonical {
            self.read_cut(chat_id, turn, shown, Cut::Rewind(Some(sent)));
        } else {
            self.call("prompt.submit", params.clone(), Pending::Edit { chat: chat_id.to_owned(), params });
        }
        self.bump(chat_id);
    }

    /// Takes a chat back to its first `keep_turns` user turns, dropping the rest: one
    /// `session.undo` (which drops the last turn) per removed turn, one after another; on Hermes
    /// 1.0 one `session.mutate` operation `rewind`.
    pub fn rewind(&mut self, chat_id: &str, keep_turns: usize) {
        if !self.can_rewrite(chat_id) {
            return;
        }
        let chat = self.chats.get_mut(chat_id).unwrap();
        let shown = chat.turns();
        let remove = shown.saturating_sub(keep_turns);
        if remove == 0 {
            return;
        }
        chat.cut_at_turn(keep_turns);
        chat.rewinding = true;
        let rt = chat.runtime_id.clone().unwrap();
        if self.canonical {
            return self.read_cut(chat_id, keep_turns, shown, Cut::Rewind(None));
        }
        self.call("session.undo", json!({"session_id": rt}), Pending::Undo { chat: chat_id.to_owned(), remaining: remove - 1 });
    }

    /// Hermes 1.0 cuts a chat at a stored row, and messages sent since it was opened have no row
    /// id here: reads the chat afresh first.
    fn read_cut(&mut self, chat_id: &str, keep: usize, shown: usize, cut: Cut) {
        self.call("session.resume", json!({"session_id": chat_id}), Pending::CutRows { chat: chat_id.to_owned(), keep, shown, cut });
    }

    /// A cut that didn't happen: says so, and shows the chat as the backend has it.
    fn cut_failed(&mut self, chat: &str, cut: Cut, why: String) {
        let why = if why.contains("compacted:") { "Hermes has summarized that part of the chat".into() } else { why };
        match cut {
            Cut::Fork(fork) => return self.fork_failed(&fork, why),
            Cut::Rewind(None) => self.toast(format!("Couldn't rewind: {why}"), true),
            Cut::Rewind(text) => {
                self.unsent = text;
                self.toast(format!("Couldn't edit the message: {why}"), true);
            }
        }
        self.resync(chat);
    }

    /// Forks a chat into a new one holding its first `keep_turns` user turns (and their
    /// replies): `session.branch`, then a rewind of the new chat past that point. Hermes 1.0
    /// copies up to a stored row instead.
    pub fn fork(&mut self, chat_id: &str, keep_turns: usize) {
        self.start_fork(Fork { parent: chat_id.to_owned(), keep_turns: Some(keep_turns), name: String::new(), command: None, through: None, retried: false });
    }

    fn start_fork(&mut self, fork: Fork) {
        if !self.can_fork(&fork.parent) {
            return;
        }
        self.forking = true;
        match fork.keep_turns {
            Some(keep) if self.canonical => {
                let parent = fork.parent.clone();
                let shown = self.chats[&parent].turns();
                self.read_cut(&parent, keep, shown, Cut::Fork(fork));
            }
            _ => self.send_fork(fork),
        }
    }

    fn send_fork(&mut self, fork: Fork) {
        let Some(rt) = self.chats.get(&fork.parent).and_then(|c| c.runtime_id.clone()) else {
            return self.fork_failed(&fork, "The chat isn't open".into());
        };
        if self.canonical {
            let mut payload = json!({});
            if !fork.name.is_empty() {
                payload["title"] = json!(fork.name);
            }
            if let Some(row) = fork.through {
                payload["through_message_id"] = json!(row);
            }
            let parent = fork.parent.clone();
            self.mutate(&parent, "branch", payload, Pending::Branch(fork));
        } else {
            let mut params = json!({"session_id": rt});
            if !fork.name.is_empty() {
                params["name"] = json!(fork.name);
            }
            self.call("session.branch", params, Pending::Branch(fork));
        }
    }

    /// A fork's end, told where it was asked for: on the `/fork` line, or in the popup.
    fn fork_failed(&mut self, fork: &Fork, why: String) {
        self.forking = false;
        match &fork.command {
            Some(command) => self.command_done(&fork.parent, command, format!("Couldn't fork the chat: {why}"), true),
            None => self.flash = Some(("Couldn't fork the chat".into(), why, true)),
        }
    }

    /// Lists a new fork and opens it.
    fn fork_opened(&mut self, fork: &Fork, stored: String, title: String, message_count: u64) {
        self.forking = false;
        let (source, preview) = self.row(&fork.parent).map(|p| (p.source.clone(), p.preview.clone())).unwrap_or_else(|| ("gui".into(), String::new()));
        self.sessions.retain(|s| s.id != stored);
        self.sessions.insert(0, SessionRow { id: stored.clone(), title, preview, source, started_at: now(), message_count });
        self.activity.insert(stored.clone(), now());
        if self.list_inflight {
            self.list_dirty = true;
            self.list_keep.insert(stored.clone());
        }
        if let Some(command) = &fork.command {
            self.command_done(&fork.parent, command, "Forked into a new chat".into(), false);
        }
        let title = self.row(&stored).map(|r| r.display_title().to_owned()).unwrap_or_default();
        self.open_request = Some(stored);
        self.flash = Some(("Chat forked".into(), title, false));
    }

    /// Something went wrong mid-rewrite: reload the chat as the backend has it.
    fn resync(&mut self, chat_id: &str) {
        if let Some(chat) = self.chats.get_mut(chat_id) {
            chat.rewinding = false;
            chat.running = false;
            chat.activity = None;
        }
        self.resume(chat_id);
    }

    // ------------------------------------------------------------ rename, archive, search

    fn show_toast(&mut self, text: impl Into<String>, error: bool, undo_archive: Option<String>) {
        self.toast_seq += 1;
        let id = self.toast_seq;
        let secs = if undo_archive.is_some() { UNDO_TOAST_SECS } else { TOAST_SECS };
        self.toast = Some(Toast { id, text: text.into(), error, undo_archive });
        self.toast_timer = Some((id, secs));
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        self.show_toast(text, error, None);
    }

    /// Clears the current sidebar toast immediately and invalidates any pending timer.
    pub fn dismiss_toast(&mut self) {
        self.toast_seq += 1;
        self.toast = None;
        self.toast_timer = None;
    }

    /// Expires the toast with `id` if it is still the active toast; older/stale ids are ignored.
    pub fn expire_toast(&mut self, id: u64) {
        if self.toast.as_ref().is_some_and(|t| t.id == id) {
            self.toast = None;
            if self.toast_timer.is_some_and(|(tid, _)| tid == id) {
                self.toast_timer = None;
            }
        }
    }

    /// Renames a chat: `session.mutate` operation `rename` on Hermes 1.0's session socket, or
    /// `session.title` on older TUI sidecars (resuming it lightly first if needed).
    pub fn rename(&mut self, id: &str, title: &str) {
        let title = title.trim().to_owned();
        if title.is_empty() || self.row(id).is_some_and(|r| r.title == title) {
            return;
        }
        self.dismiss_toast();
        if let Some(row) = self.sessions.iter_mut().find(|r| r.id == id).or_else(|| self.archived_sessions.iter_mut().find(|r| r.id == id)) {
            row.title = title.clone();
        }
        self.send_rename(id, title, None, false);
    }

    fn send_rename(&mut self, id: &str, title: String, revision: Option<i64>, retried: bool) {
        if self.canonical {
            let expected_revision = revision.or_else(|| self.chats.get(id).and_then(|c| c.revision)).unwrap_or(0);
            let params = json!({
                "session_id": id,
                "request_id": format!("talaria-{}-{}", self.conn_nonce, self.next_id),
                "expected_revision": expected_revision,
                "operation": "rename",
                "payload": {"title": title},
            });
            self.call("session.mutate", params, Pending::Title { id: id.to_owned(), title, via_mutate: true, retried });
            return;
        }
        let rt = self.chats.get(id).and_then(|c| c.runtime_id.clone()).or_else(|| self.title_runtime.get(id).cloned());
        match rt {
            Some(rt) => {
                self.call("session.title", json!({"session_id": rt, "title": title}), Pending::Title { id: id.to_owned(), title, via_mutate: false, retried: false });
            }
            None => {
                self.call(
                    "session.resume",
                    json!({"session_id": id, "lazy": true, "omit_messages": true}),
                    Pending::TitleResume { id: id.to_owned(), title },
                );
            }
        }
    }

    /// Archives (hides, keeping its messages) or restores a chat.
    pub fn set_archived(&mut self, id: &str, archived: bool) {
        self.send_archive(id, archived, None, false);
        self.archived_keep.insert(id.to_owned(), (archived, None));
        if self.archived_loading {
            self.archived_dirty = true;
        }
        if archived {
            self.list_keep.remove(id);
            let moved = self.sessions.iter().position(|r| r.id == id).map(|i| self.sessions.remove(i));
            let title = moved
                .as_ref()
                .or_else(|| self.row(id))
                .map(|r| r.display_title().to_owned())
                .unwrap_or_default();
            if let Some(row) = moved {
                if !self.archived_sessions.iter().any(|r| r.id == row.id) {
                    self.archived_sessions.push(row);
                    self.sort_archived();
                }
            }
            self.search_hits.retain(|h| h.id != id);
            if self.selected.as_deref() == Some(id) {
                self.select(None);
            }
            self.show_toast(format!("Archived \u{201c}{title}\u{201d}"), false, Some(id.to_owned()));
        } else {
            let moved = self.archived_sessions.iter().position(|r| r.id == id).map(|i| self.archived_sessions.remove(i));
            if let Some(row) = moved {
                if !self.sessions.iter().any(|r| r.id == row.id) {
                    self.sessions.push(row);
                    self.sort_sessions();
                }
            }
            if self.list_inflight {
                self.list_dirty = true;
                self.list_keep.insert(id.to_owned());
            }
            self.dismiss_toast();
        }
    }

    /// Sends the archive/restore request: `session.mutate` operation `archive` on Hermes 1.0's
    /// session socket, or `session.archive` on older TUI sidecars.
    fn send_archive(&mut self, id: &str, archived: bool, revision: Option<i64>, retried: bool) {
        if self.canonical {
            let expected_revision = revision.or_else(|| self.chats.get(id).and_then(|c| c.revision)).unwrap_or(0);
            let params = json!({
                "session_id": id,
                "request_id": format!("talaria-{}-{}", self.conn_nonce, self.next_id),
                "expected_revision": expected_revision,
                "operation": "archive",
                "payload": {"archived": archived},
            });
            self.call("session.mutate", params, Pending::Archive { id: id.to_owned(), archived, via_mutate: true, retried });
        } else {
            self.call(
                "session.archive",
                json!({"session_id": id, "archived": archived}),
                Pending::Archive { id: id.to_owned(), archived, via_mutate: false, retried: false },
            );
        }
    }

    /// Full-text search over every chat's messages (debounced; the newest query wins).
    pub fn search(&mut self, query: &str) {
        let q = query.trim().to_owned();
        if q.chars().count() < 2 || self.conn != Conn::Connected {
            self.search_hits.clear();
            self.search_query.clear();
            self.search_want.clear();
            self.searching = false;
            return;
        }
        let mut url = url::Url::parse("http://x/api/sessions/search").unwrap();
        url.query_pairs_mut().append_pair("q", &q).append_pair("limit", "30");
        let path = format!("{}?{}", url.path(), url.query().unwrap_or(""));
        self.searching = true;
        self.search_want = q.clone();
        self.http("GET", path, None, Pending::Search(q), Some(std::time::Duration::from_millis(250)));
    }

    /// Keeps this install's push registration and sends it to the backend (again when it changed).
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn set_push(&mut self, push: PushRegistration) {
        if self.push.as_ref() == Some(&push) {
            return;
        }
        self.push = Some(push);
        self.register_push();
    }

    /// `POST /api/plugins/talaria/register`. A backend without the plugin answers 404: no pushes
    /// there, and nothing to show for it.
    pub fn register_push(&mut self) {
        let Some(p) = self.push.clone() else { return };
        if self.conn != Conn::Connected || self.pending.values().any(|w| matches!(w, Pending::PushRegister)) {
            return;
        }
        let body = json!({"device": p.device, "token": p.token, "key": p.key, "name": p.name});
        self.http("POST", "/api/plugins/talaria/register".into(), Some(body), Pending::PushRegister, None);
    }

    /// Registers again if the last try found no plugin or failed.
    pub fn retry_push(&mut self) {
        if matches!(self.push_state, PushState::NoPlugin | PushState::Failed(_)) {
            self.register_push();
        }
    }

    /// Whether this install can get pushes at all (Android, with an FCM token).
    pub fn can_push(&self) -> bool { self.push.is_some() }

    /// Checks whether a newer Hermes release is available (`GET /api/hermes/update/check`).
    /// Backends that don't expose this endpoint answer 404 and stay silent.
    pub fn check_hermes_update(&mut self) {
        if self.conn != Conn::Connected || self.hermes_update.busy() || self.hermes_update_checking {
            return;
        }
        self.hermes_update_checking = true;
        self.http("GET", "/api/hermes/update/check".into(), None, Pending::HermesUpdateCheck, None);
    }

    /// Triggers an in-place update on the connected Hermes backend (`POST /api/hermes/update`)
    /// and polls `/api/actions/hermes-update/status` until it finishes (across restarts).
    pub fn start_hermes_update(&mut self) {
        if self.conn != Conn::Connected || self.hermes_update.busy() {
            return;
        }
        let Some(release) = self.hermes_update.release().cloned() else { return };
        if !release.can_apply {
            return;
        }
        self.hermes_update = HermesUpdate::Updating { release, action_id: None, detail: "Starting update…".into() };
        self.http("POST", "/api/hermes/update".into(), Some(json!({})), Pending::HermesUpdateStart, None);
    }

    fn hermes_update_poll(&mut self, polls: u32) {
        let action_id = match &self.hermes_update {
            HermesUpdate::Updating { action_id, .. } => action_id.clone(),
            _ => return,
        };
        let id = self.next_id;
        self.next_id += 1;
        let path = match action_id {
            Some(aid) => format!(
                "/api/actions/hermes-update/status?lines=20&action_id={}",
                url::form_urlencoded::byte_serialize(aid.as_bytes()).collect::<String>()
            ),
            None => "/api/actions/hermes-update/status?lines=20".into(),
        };
        self.pending.insert(id, Pending::HermesUpdatePoll { polls });
        let wait = if polls < 5 { 1000 } else { 2000 };
        self.net.http_after(id, "GET", path, std::time::Duration::from_millis(wait));
    }

    fn on_hermes_update_check(&mut self, r: Value) {
        self.hermes_update_checking = false;
        if self.hermes_update.busy() {
            return;
        }
        let available = r.get("update_available").and_then(Value::as_bool) == Some(true);
        let is_rollback = !str_of(&r, "rollback_to").is_empty();
        if !available || is_rollback {
            self.hermes_update = HermesUpdate::None;
            return;
        }
        let current = str_of(&r, "current_version");
        let target = non_empty(str_of(&r, "source_version"));
        let behind = r.get("behind").and_then(Value::as_i64);
        let channel = non_empty(str_of(&r, "channel"));
        let branch = non_empty(str_of(&r, "branch"));
        let can_apply = r.get("can_apply").and_then(Value::as_bool).unwrap_or(false);
        let command = str_of(&r, "update_command");
        let message = non_empty(str_of(&r, "message"));
        let latest_sha = r
            .get("commits")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .map(|c| str_of(c, "sha"))
            .filter(|s| !s.is_empty());
        let key = target
            .clone()
            .or(latest_sha)
            .unwrap_or_else(|| format!("{current}@{}", behind.unwrap_or(-1)));
        let release = HermesRelease { key, current, target, behind, channel, branch, can_apply, command, message };
        if self.hermes_update.release().is_none_or(|old| old.key != release.key || matches!(self.hermes_update, HermesUpdate::Available(_))) {
            self.hermes_update = HermesUpdate::Available(release);
        }
    }

    fn on_hermes_update_status(&mut self, r: Value, polls: u32) {
        let HermesUpdate::Updating { release, action_id, .. } = &self.hermes_update else { return };
        let (release, mut action_id) = (release.clone(), action_id.clone());
        if action_id.is_none() {
            action_id = non_empty(str_of(&r, "action_id"));
        }
        if r.get("running").and_then(Value::as_bool) == Some(true) {
            let detail = if r.get("cancelling").and_then(Value::as_bool) == Some(true) {
                "Cancelling…"
            } else if r.get("waiting_for_idle").and_then(Value::as_bool) == Some(true) {
                "Waiting for active work…"
            } else {
                "Installing update…"
            };
            if polls < 300 {
                self.hermes_update = HermesUpdate::Updating { release, action_id, detail: detail.into() };
                self.hermes_update_poll(polls + 1);
            } else {
                self.hermes_update = HermesUpdate::Failed(release, "The update is still running on the backend".into());
            }
            return;
        }
        // Durable receipt survives a Hermes server restart mid-update.
        let receipt = r.get("receipt").filter(|rec| {
            rec.is_object()
                && match (action_id.as_deref(), rec.get("action_id").and_then(Value::as_str).filter(|s| !s.is_empty())) {
                    (Some(want), Some(got)) => want == got,
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        });
        if let Some(rec) = receipt {
            match rec.get("outcome").and_then(Value::as_str).unwrap_or("") {
                "running" => {
                    if polls < 300 {
                        self.hermes_update = HermesUpdate::Updating { release, action_id, detail: "Restarting Hermes…".into() };
                        self.hermes_update_poll(polls + 1);
                    } else {
                        self.hermes_update = HermesUpdate::Failed(release, "The update is still running on the backend".into());
                    }
                    return;
                }
                "success" => {
                    let version = non_empty(str_of(rec, "post_version")).or(release.target);
                    self.hermes_update_succeeded(version);
                    return;
                }
                "cancelled" => {
                    self.hermes_update = HermesUpdate::Available(release);
                    return;
                }
                outcome @ ("partial" | "failed" | "refused") => {
                    let why = rec
                        .get("user_action")
                        .and_then(|u| u.get("message"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            rec.get("followups")
                                .and_then(Value::as_array)
                                .and_then(|a| a.first())
                                .and_then(|f| f.get("reason"))
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                        .or_else(|| last_action_line(&r))
                        .unwrap_or_else(|| format!("Update {outcome}"));
                    self.hermes_update = HermesUpdate::Failed(release, why);
                    return;
                }
                _ => {}
            }
        }
        if r.get("cancelled").and_then(Value::as_bool) == Some(true) {
            self.hermes_update = HermesUpdate::Available(release);
            return;
        }
        match r.get("exit_code").and_then(Value::as_i64) {
            Some(0) => self.hermes_update_succeeded(release.target),
            Some(code) => {
                let why = last_action_line(&r).unwrap_or_else(|| format!("exit code {code}"));
                self.hermes_update = HermesUpdate::Failed(release, why);
            }
            None if polls < 20 => {
                // After a restart, the detached updater may still be writing its receipt.
                self.hermes_update = HermesUpdate::Updating { release, action_id, detail: "Restarting Hermes…".into() };
                self.hermes_update_poll(polls + 1);
            }
            None => {
                self.hermes_update = HermesUpdate::Available(release);
                self.check_hermes_update();
            }
        }
    }

    fn hermes_update_succeeded(&mut self, version: Option<String>) {
        let detail = match version.as_deref().map(|s| s.trim().trim_start_matches('v')).filter(|s| !s.is_empty()) {
            Some(v) => format!("Now on Hermes {v}."),
            None => "Hermes is up to date.".into(),
        };
        self.hermes_update = HermesUpdate::None;
        self.flash_check = true;
        self.flash = Some(("Hermes updated".into(), detail, false));
        self.check_hermes_update();
    }

    fn hermes_update_failed(&mut self, msg: String) {
        if let Some(release) = self.hermes_update.release().cloned() {
            self.hermes_update = HermesUpdate::Failed(release, msg);
        }
    }

    fn http(&mut self, method: &'static str, path: String, body: Option<Value>, why: Pending, debounce: Option<std::time::Duration>) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, why);
        self.net.http(id, method, path, body, debounce);
    }

    // ------------------------------------------------------------ scheduled tasks

    pub fn cron_refresh(&mut self) {
        if self.conn != Conn::Connected || self.cron.loading {
            return;
        }
        self.cron.loading = true;
        self.call("cron.manage", json!({"action": "list", "include_disabled": true}), Pending::CronList);
    }

    /// `pause`, `resume` or `remove`.
    pub fn cron_act(&mut self, action: &str, job: &str) {
        self.cron.busy.push(job.to_owned());
        self.call("cron.manage", json!({"action": action, "name": job}), Pending::CronAct(job.to_owned()));
    }

    pub fn cron_add(&mut self, name: &str, schedule: &str, prompt: &str, deliver: &str) {
        self.cron.adding = true;
        self.cron.add_error = None;
        let mut p = json!({"action": "add", "name": name.trim(), "schedule": schedule.trim(), "prompt": prompt.trim()});
        if !deliver.trim().is_empty() {
            p["deliver"] = json!(deliver.trim());
        }
        self.call("cron.manage", p, Pending::CronAdd);
    }

    /// Runs a job now, through the gateway (so it delivers where the job says).
    /// Delivers a job's results to this app from now on: a push through the backend's `talaria`
    /// platform (the plugin in hermes-plugin/talaria).
    pub fn cron_deliver_here(&mut self, job: &str) {
        self.cron.busy.push(job.to_owned());
        let path = format!("/api/cron/jobs/{}", url::form_urlencoded::byte_serialize(job.as_bytes()).collect::<String>());
        self.http("PUT", path, Some(json!({"updates": {"deliver": DELIVER_HERE}})), Pending::CronAct(job.to_owned()), None);
    }

    pub fn cron_run(&mut self, job: &str) {
        self.cron.busy.push(job.to_owned());
        let path = format!("/api/cron/jobs/{}/trigger", url::form_urlencoded::byte_serialize(job.as_bytes()).collect::<String>());
        self.http("POST", path, None, Pending::CronRun(job.to_owned()), None);
    }

    // ------------------------------------------------------------ skills

    pub fn skills_refresh(&mut self) {
        if self.conn != Conn::Connected || self.skills.loading {
            return;
        }
        self.skills.loading = true;
        self.http("GET", "/api/skills".into(), None, Pending::SkillList, None);
    }

    /// Enables or disables a skill for the profile (new sessions pick it up). Shown at once;
    /// undone if the backend refuses.
    pub fn skill_toggle(&mut self, name: &str, enabled: bool) {
        if self.conn != Conn::Connected || self.skills.busy.iter().any(|b| b == name) {
            return;
        }
        let Some(skill) = self.skills.list.iter_mut().find(|s| s.name == name) else { return };
        let was = std::mem::replace(&mut skill.enabled, enabled);
        self.skills.busy.push(name.to_owned());
        self.http(
            "PUT",
            "/api/skills/toggle".into(),
            Some(json!({"name": name, "enabled": enabled})),
            Pending::SkillToggle { name: name.to_owned(), was },
            None,
        );
    }

    fn skill_restore(&mut self, name: &str, was: bool) {
        self.skills.busy.retain(|b| b != name);
        if let Some(s) = self.skills.list.iter_mut().find(|s| s.name == name) {
            s.enabled = was;
        }
    }

    // ------------------------------------------------------------ marketplace

    /// Loads the official catalog and the featured skills (and the installed list, to tell what
    /// is already there).
    pub fn market_refresh(&mut self) {
        if self.conn != Conn::Connected || self.market.loading {
            return;
        }
        self.market.loading = true;
        self.http("GET", "/api/skills/hub/official".into(), None, Pending::MarketOfficial, None);
        self.http("GET", "/api/skills/hub/sources".into(), None, Pending::MarketSources, None);
        if !self.skills.loaded {
            self.skills_refresh();
        }
    }

    /// Searches every hub source (debounced; the newest query wins). Under two characters clears.
    pub fn market_search(&mut self, query: &str) {
        let q = query.trim().to_owned();
        if q.chars().count() < 2 || self.conn != Conn::Connected {
            self.market.query.clear();
            self.market.want.clear();
            self.market.results.clear();
            self.market.searching = false;
            self.market.search_error = None;
            self.market.timed_out.clear();
            return;
        }
        let mut url = url::Url::parse("http://x/api/skills/hub/search").unwrap();
        url.query_pairs_mut().append_pair("q", &q).append_pair("limit", "40");
        let path = format!("{}?{}", url.path(), url.query().unwrap_or(""));
        self.market.searching = true;
        self.market.want = q.clone();
        self.http("GET", path, None, Pending::MarketSearch(q), Some(std::time::Duration::from_millis(500)));
    }

    /// Installs a skill from the hub. The backend runs `hermes skills install` (with its security
    /// scan) in the background; its status is polled until it ends.
    pub fn market_install(&mut self, x: &HubSkill) {
        if self.conn != Conn::Connected || self.market.job(&x.identifier).is_some() {
            return;
        }
        self.market.jobs.push(MarketJob { ident: x.identifier.clone(), name: x.name.clone(), install: true });
        self.http("POST", "/api/skills/hub/install".into(), Some(json!({"identifier": x.identifier})), Pending::MarketStart(x.identifier.clone()), None);
    }

    /// Uninstalls a hub-installed skill, by the name it has on the backend.
    pub fn market_uninstall(&mut self, x: &HubSkill) {
        if self.conn != Conn::Connected || self.market.job(&x.identifier).is_some() {
            return;
        }
        let name = self.market.installed_name(x).unwrap_or(&x.name).to_owned();
        self.market.jobs.push(MarketJob { ident: x.identifier.clone(), name: name.clone(), install: false });
        self.http("POST", "/api/skills/hub/uninstall".into(), Some(json!({"name": name})), Pending::MarketStart(x.identifier.clone()), None);
    }

    fn market_poll(&mut self, ident: String, action: String, polls: u32) {
        let id = self.next_id;
        self.next_id += 1;
        let path = format!("/api/actions/{}/status?lines=20", url::form_urlencoded::byte_serialize(action.as_bytes()).collect::<String>());
        self.pending.insert(id, Pending::MarketPoll { ident, action, polls });
        let wait = if polls < 5 { 800 } else { 2000 };
        self.net.http_after(id, "GET", path, std::time::Duration::from_millis(wait));
    }

    /// An install or uninstall ended: say how, and reload what it changed.
    fn market_done(&mut self, ident: &str, error: Option<String>) {
        let Some(i) = self.market.jobs.iter().position(|j| j.ident == ident) else { return };
        let job = self.market.jobs.remove(i);
        // A popup, not the sidebar's banner: it shows over the page on a phone too.
        self.flash_check = true;
        self.flash = Some(match error {
            Some(e) => (format!("Couldn't {} {}", if job.install { "install" } else { "uninstall" }, job.name), e, true),
            None if job.install => (format!("Installed {}", job.name), "Hermes offers it in new chats.".into(), false),
            None => (format!("Uninstalled {}", job.name), String::new(), false),
        });
        self.market.loading = false;
        self.market_refresh();
        self.skills.loading = false;
        self.skills_refresh();
        let q = self.market.want.clone();
        if !q.is_empty() {
            self.market_search(&q);
        }
    }

    /// Moves a session to the top: it is now the most recently active.
    /// Something happened in this chat (a message sent, a turn started or finished): it's the most recent.
    fn bump(&mut self, id: &str) {
        self.activity.insert(id.to_owned(), now());
        self.sort_sessions();
    }

    /// Most recent activity first. The backend's own order (`last_active`) also moves a chat up
    /// when it is merely opened, so the list is ordered here: by the last message's time from the
    /// REST listing, then by what this client sees happen. Stable, so ties keep the backend's order.
    /// When a chat last had a message (Unix seconds), falling back to when it started.
    pub fn last_activity(&self, r: &SessionRow) -> f64 {
        self.activity.get(&r.id).copied().unwrap_or(r.started_at)
    }

    /// A chat's last activity, as the local cache remembers it.
    pub fn set_activity(&mut self, id: &str, t: f64) {
        if t > 0.0 {
            self.activity.insert(id.to_owned(), t);
        }
    }

    fn sort_sessions(&mut self) {
        let key = |r: &SessionRow| self.activity.get(&r.id).copied().unwrap_or(r.started_at);
        let mut rows = std::mem::take(&mut self.sessions);
        rows.sort_by(|a, b| key(b).total_cmp(&key(a)));
        self.sessions = rows;
    }

    fn sort_archived(&mut self) {
        let key = |r: &SessionRow| self.activity.get(&r.id).copied().unwrap_or(r.started_at);
        let mut rows = std::mem::take(&mut self.archived_sessions);
        rows.sort_by(|a, b| key(b).total_cmp(&key(a)));
        self.archived_sessions = rows;
    }

    /// The providers and models to pick from (the backend caches the inventory for an hour).
    pub fn load_models(&mut self) {
        if self.conn != Conn::Connected || self.models.loading {
            return;
        }
        self.models.loading = true;
        self.call("model.options", json!({}), Pending::ModelOptions);
    }

    /// The model the selected chat runs on, or a new chat will: `(provider, model)`.
    pub fn current_model(&self) -> Option<(String, String)> {
        match self.selected.as_deref() {
            None | Some(DRAFT) => self.draft_model.clone().or_else(|| self.models.default.clone()),
            Some(id) => self.chats.get(id).and_then(|c| c.model.clone()),
        }
    }

    /// Switches the selected chat's model, for this chat only (`--session`: the profile's
    /// default stays as it is). Before a new chat exists, the pick waits for it.
    pub fn pick_model(&mut self, provider: &str, model: &str) {
        let pick = (provider.to_owned(), model.to_owned());
        match self.selected.clone() {
            None => self.draft_model = Some(pick),
            Some(id) if id == DRAFT => self.draft_model = Some(pick),
            Some(id) => {
                if self.chats.get(&id).and_then(|c| c.runtime_id.as_ref()).is_none() {
                    return self.toast("This chat is still opening; pick again in a moment", true);
                }
                self.set_model(&id, pick, false);
            }
        }
    }

    fn set_model(&mut self, chat: &str, (provider, model): (String, String), flush: bool) {
        let Some(c) = self.chats.get_mut(chat) else { return };
        if c.runtime_id.is_none() {
            return;
        }
        let before = c.model.replace((provider, model));
        self.send_model(chat, before, flush, false);
    }

    /// Hermes 1.0's `session.mutate` of a live chat, fenced on its revision and generation.
    fn mutate(&mut self, chat: &str, operation: &str, payload: Value, why: Pending) {
        let Some(c) = self.chats.get(chat) else { return };
        let params = json!({
            "session_id": c.runtime_id,
            "request_id": format!("talaria-{}-{}", self.conn_nonce, self.next_id),
            "expected_revision": c.revision.unwrap_or(0),
            "expected_generation": c.generation.unwrap_or(0),
            "operation": operation,
            "payload": payload,
        });
        self.call("session.mutate", params, why);
    }

    /// After a refused `session.mutate`: takes the current revision and generation the refusal
    /// carries. Whether it named any (the fence was stale: resend once).
    fn refresh_fences(&mut self, chat: &str) -> bool {
        let (revision, generation) = (self.error_data.get("revision").and_then(Value::as_i64), self.error_data.get("execution_generation").and_then(Value::as_i64));
        if !self.canonical || (revision.is_none() && generation.is_none()) {
            return false;
        }
        if let Some(c) = self.chats.get_mut(chat) {
            c.revision = revision.or(c.revision);
            c.generation = generation.or(c.generation);
        }
        true
    }

    /// Sends the chat's picked model: `config.set` on the TUI sidecar; on Hermes 1.0's session
    /// socket (which refuses that with `use_session_mutation_model`) the revision-fenced
    /// `session.mutate` operation `model`.
    fn send_model(&mut self, chat: &str, before: Option<(String, String)>, flush: bool, retried: bool) {
        let Some(c) = self.chats.get(chat) else { return };
        let (Some(rt), Some((provider, model))) = (c.runtime_id.clone(), c.model.clone()) else { return };
        let why = Pending::ModelSet { chat: chat.to_owned(), before, flush, retried };
        if self.canonical {
            let mut payload = json!({"model": model});
            if !provider.is_empty() {
                payload["provider"] = json!(provider);
            }
            self.mutate(chat, "model", payload, why);
        } else {
            self.call("config.set", json!({"session_id": rt, "key": "model", "value": format!("{model} --provider {provider} --session")}), why);
        }
    }

    /// When a newer pick for the chat is on the wire, it takes over from one that didn't happen:
    /// what a refusal goes back to, and the queued message waiting for it. Whether there is one.
    fn newer_pick(&mut self, key: &str, was: &Option<(String, String)>, waiting: bool) -> bool {
        let next = self.pending.iter_mut().filter(|(_, p)| matches!(p, Pending::ModelSet { chat, .. } if chat == key)).min_by_key(|(id, _)| **id);
        let Some((_, Pending::ModelSet { before, flush, .. })) = next else { return false };
        *before = was.clone();
        *flush |= waiting;
        true
    }

    /// A refused pick: the chat shows the model it had, unless a newer pick is on the wire.
    /// Whether that one took over.
    fn hand_over_pick(&mut self, chat: &str, before: &Option<(String, String)>, waiting: bool) -> bool {
        let newer = self.newer_pick(chat, before, waiting);
        if let Some(c) = self.chats.get_mut(chat).filter(|_| !newer) {
            c.model = before.clone();
        }
        newer
    }

    /// The last message's time for every chat (REST only: the socket's `session.list` lacks it),
    /// 100 per page, up to the 300 the socket lists.
    fn load_activity(&mut self, offset: usize) {
        let path = format!("/api/sessions?limit=100&offset={offset}&order=recent");
        self.http("GET", path, None, Pending::Activity(offset), None);
    }

    // ---------------------------------------------------------------- network input

    /// Applies one event from the network thread. Returns whether anything visible changed.
    pub fn on_inbound(&mut self, ev: Inbound) -> bool {
        match ev {
            Inbound::Connecting { attempt } => {
                let last_error = match &self.conn {
                    Conn::Connecting { last_error, .. } => last_error.clone(),
                    _ => None,
                };
                self.conn = Conn::Connecting { attempt, last_error };
            }
            Inbound::Connected => {
                self.conn = Conn::Connected;
                let creating = self.keep_unconfirmed();
                self.canonical = false;
                self.conn_nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
                self.list_inflight = false;
                self.list_dirty = false;
                self.list_keep.clear();
                // A new socket has no live sessions attached: every chat resumes again.
                self.runtime.clear();
                self.title_runtime.clear();
                self.cron.loading = false;
                self.cron.busy.clear();
                self.skills.loading = false;
                self.skills.busy.clear();
                self.market.loading = false;
                self.market.searching = false;
                // Their polls were dropped with the old connection; the next listing shows how they ended.
                self.market.jobs.clear();
                self.searching = false;
                self.forking = false;
                for chat in self.chats.values_mut() {
                    chat.runtime_id = None;
                    chat.loading = false;
                    chat.rewinding = false;
                }
                self.call("client.capabilities", json!({"server_requests": true}), Pending::Ignore);
                self.register_push();
                // Resume or create before listing: Hermes 1.0 excludes live chats from
                // `scope: "stored"`, so sending `session.resume` after `session.list(live)` lets
                // a cached/reopened chat slip between the `live` and `stored` calls and disappear.
                if creating {
                    // The new chat's first message still waits for it.
                    if let Some(chat) = self.chats.get_mut(DRAFT).filter(|c| !c.queued.is_empty()) {
                        chat.items.clear();
                        chat.show_queued();
                        chat.running = chat.queued.iter().any(|q| !q.command);
                        chat.activity = chat.running.then(|| "Sending…".into());
                        self.call("session.create", json!({"source": "tui"}), Pending::Create);
                    }
                }
                // The open chat, and any other with something left to send.
                let mut resume: Vec<String> = self.chats.iter().filter(|(id, c)| *id != DRAFT && !c.queued.is_empty()).map(|(id, _)| id.clone()).collect();
                resume.extend(self.selected.clone().filter(|id| !resume.contains(id)));
                for id in resume {
                    self.resume(&id);
                }
                self.refresh_list();
                self.load_activity(0);
                self.models.loading = false;
                self.load_models();
                self.hermes_update_checking = false;
                if self.hermes_update.busy() {
                    self.hermes_update_poll(0);
                } else {
                    self.check_hermes_update();
                }
                self.archived_loading = false;
                self.archived_dirty = false;
                self.archived_keep.clear();
                if self.cron.loaded {
                    self.cron_refresh();
                }
                if self.skills.loaded {
                    self.skills_refresh();
                }
                if self.market.loaded {
                    self.market_refresh();
                }
            }
            Inbound::Disconnected { reason, retry_in } => {
                self.hermes_update_checking = false;
                if self.hermes_update.busy() {
                    if retry_in.is_some() {
                        if let HermesUpdate::Updating { detail, .. } = &mut self.hermes_update {
                            *detail = "Restarting Hermes…".into();
                        }
                    } else {
                        self.hermes_update_failed(reason.clone());
                    }
                }
                self.conn = match retry_in {
                    Some(_) => Conn::Connecting { attempt: 0, last_error: Some(reason) },
                    None => Conn::Failed(reason),
                };
                if std::mem::take(&mut self.cron.adding) {
                    self.cron.add_error = Some("The connection dropped before Hermes answered: check the list before creating it again".into());
                }
                for chat in self.chats.values_mut() {
                    chat.running = false;
                    chat.activity = None;
                    chat.seal_assistant();
                    // Its uploads were cut off: say so rather than leave the message hanging.
                    if let Some(out) = chat.outgoing.take() {
                        chat.lose(vec![(out.text, out.typed)]);
                        chat.items.push(Item::Error("The connection dropped before the attachments were sent".into()));
                    }
                    for s in chat.subagents.iter_mut().filter(|s| s.running()) {
                        s.status = "disconnected".into();
                    }
                    for item in chat.items.iter_mut() {
                        if let Item::Command { output, error, done: done @ false, .. } = item {
                            *output = "The connection dropped before it finished".into();
                            *error = true;
                            *done = true;
                        }
                    }
                }
            }
            Inbound::Frame(v) => self.on_frame(v),
            Inbound::Http { id, result } => {
                let Some(why) = self.pending.remove(&id) else { return false };
                match result {
                    None => return false, // superseded by a newer search
                    Some(Ok(v)) => self.on_result(why, v),
                    Some(Err(e)) => self.on_error(why, e),
                }
            }
        }
        true
    }

    /// Forgets the old connection's requests, keeping the messages among them for their chats'
    /// next resume. Whether a new chat was being created.
    fn keep_unconfirmed(&mut self) -> bool {
        let mut old: Vec<(u64, Pending)> = self.pending.drain().collect();
        old.sort_by_key(|(id, _)| *id);
        let mut creating = false;
        let mut lost: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (_, p) in old {
            let (chat, text, typed) = match p {
                Pending::Create => {
                    creating = true;
                    continue;
                }
                Pending::Submit { chat, text, typed } => (chat, text, typed),
                Pending::Edit { chat, params } => (chat, str_of(&params, "text"), str_of(&params, "text")),
                Pending::Rewind { chat, text: Some(t) } | Pending::CutRows { chat, cut: Cut::Rewind(Some(t)), .. } => (chat, t.clone(), t),
                _ => continue,
            };
            lost.entry(chat).or_default().push((text, typed));
        }
        for (chat, messages) in lost {
            if let Some(c) = self.chats.get_mut(&chat) {
                c.lose(messages);
            }
        }
        creating
    }

    fn on_frame(&mut self, v: Value) {
        let method = v.get("method").and_then(Value::as_str);
        match (method, v.get("id")) {
            (Some("event"), _) => {
                if let Some(p) = v.get("params") {
                    self.on_event(p);
                }
            }
            (Some(m), Some(id)) => self.on_server_request(m, id.clone(), v.get("params").cloned().unwrap_or(Value::Null)),
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else { return };
                let Some(why) = self.pending.remove(&id) else { return };
                match v.get("error") {
                    Some(err) => {
                        self.error_data = err.get("data").cloned().unwrap_or(Value::Null);
                        self.on_error(why, error_text(err));
                    }
                    None => self.on_result(why, v.get("result").cloned().unwrap_or(Value::Null)),
                }
            }
            _ => {}
        }
    }

    fn on_result(&mut self, why: Pending, r: Value) {
        if matches!(why, Pending::Create | Pending::Resume(_) | Pending::TitleResume { .. }) && r.get("subscription_id").is_some() {
            self.canonical = true;
        }
        match why {
            Pending::List(None) => {
                let live = r.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default();
                self.call("session.list", json!({"limit": 200, "scope": "stored", "picker": true}), Pending::List(Some(live)));
            }
            Pending::List(Some(mut rows)) => {
                self.list_inflight = false;
                self.list_retried = false;
                self.listed_once = true;
                self.list_seq += 1;
                rows.extend(r.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default());
                let prev_sessions = std::mem::take(&mut self.sessions);
                let keep = std::mem::take(&mut self.list_keep);
                let mut by_id: HashMap<String, usize> = HashMap::new();
                let mut sessions: Vec<SessionRow> = Vec::with_capacity(rows.len());
                for row in &rows {
                    let Some(id) = non_empty(str_of(row, "id")).or_else(|| non_empty(str_of(row, "stored_session_id"))) else {
                        continue;
                    };
                    if let Some(t) = row.get("last_activity_at").and_then(Value::as_f64).filter(|t| *t > 0.0) {
                        let e = self.activity.entry(id.clone()).or_insert(t);
                        *e = e.max(t);
                    }
                    let title = str_of(row, "title");
                    let preview = non_empty(str_of(row, "preview"))
                        .or_else(|| non_empty(str_of(row, "first_message")))
                        .unwrap_or_default();
                    let source = str_of(row, "source");
                    let started_at = row.get("started_at").and_then(Value::as_f64).unwrap_or(0.0);
                    let message_count = row.get("message_count").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(&idx) = by_id.get(&id) {
                        // A chat in both `live` and `stored`: merge so a sparser live row never
                        // clobbers the stored row's title, preview, timestamp or message count.
                        let existing = &mut sessions[idx];
                        if existing.title.trim().is_empty() && !title.trim().is_empty() {
                            existing.title = title;
                        }
                        if existing.preview.trim().is_empty() && !preview.trim().is_empty() {
                            existing.preview = preview;
                        }
                        if existing.source.trim().is_empty() && !source.trim().is_empty() {
                            existing.source = source;
                        }
                        existing.started_at = existing.started_at.max(started_at);
                        existing.message_count = existing.message_count.max(message_count);
                    } else {
                        by_id.insert(id.clone(), sessions.len());
                        sessions.push(SessionRow { id, title, preview, source, started_at, message_count });
                    }
                }
                if !keep.is_empty() {
                    for row in prev_sessions {
                        if keep.contains(&row.id) && !by_id.contains_key(&row.id) && !self.is_archived(&row.id) {
                            by_id.insert(row.id.clone(), sessions.len());
                            sessions.push(row);
                        }
                    }
                }
                self.sessions = sessions;
                // A chat counts as active when its message count grows, not when someone opens it.
                let now = now();
                for row in &self.sessions {
                    let before = self.seen_counts.insert(row.id.clone(), row.message_count);
                    if before.is_some_and(|n| row.message_count > n) {
                        self.activity.insert(row.id.clone(), now);
                    }
                }
                self.sort_sessions();
                self.cache_dirty = true;
                if !self.archived_loaded {
                    self.refresh_archived();
                }
                if self.list_dirty {
                    self.list_dirty = false;
                    self.refresh_list();
                }
            }
            Pending::Resume(id) => {
                let rt = str_of(&r, "session_id");
                self.cache_dirty = true;
                let chat = self.chats.entry(id.clone()).or_default();
                chat.loading = false;
                chat.cached = false;
                chat.items = r.get("messages").and_then(Value::as_array).map(|m| transcript(m)).unwrap_or_default();
                chat.running = r.get("running").and_then(Value::as_bool).unwrap_or(false);
                chat.generation = r.get("execution_generation").and_then(Value::as_i64);
                chat.revision = r.get("revision").and_then(Value::as_i64);
                if let Some(m) = model_of(r.get("info")) {
                    chat.model = Some(m);
                }
                if let Some(t) = r.get("todo_state") {
                    chat.set_todos(t);
                }
                if let Some(u) = r.get("info").and_then(|i| i.get("usage")).or_else(|| r.get("usage")) {
                    chat.set_usage(u);
                }
                // What the user sent as the connection dropped and the backend never got: said so
                // in the chat, and back in the composer.
                let missing = chat.show_lost().join("\n\n");
                chat.show_queued();
                if !missing.is_empty() && self.selected.as_deref() == Some(id.as_str()) {
                    self.unsent = Some(missing);
                }
                if !rt.is_empty() {
                    chat.runtime_id = Some(rt.clone());
                    self.runtime.insert(rt, id.clone());
                }
                self.flush_queued(&id);
            }
            Pending::Create => {
                let rt = str_of(&r, "session_id");
                let stored = str_of(&r, "stored_session_id");
                let stored = if stored.is_empty() { rt.clone() } else { stored };
                let mut chat = self.chats.remove(DRAFT).unwrap_or_default();
                chat.runtime_id = Some(rt.clone());
                chat.generation = r.get("execution_generation").and_then(Value::as_i64);
                chat.revision = r.get("revision").and_then(Value::as_i64);
                chat.model = model_of(r.get("info"));
                let pick = self.draft_model.take().filter(|p| chat.model.as_ref() != Some(p));
                self.runtime.insert(rt, stored.clone());
                let first = chat.queued.first().map(|q| q.text.clone()).unwrap_or_default();
                self.chats.insert(stored.clone(), chat);
                self.sessions.retain(|s| s.id != stored);
                self.sessions.insert(0, SessionRow { id: stored.clone(), title: String::new(), preview: first, source: "gui".into(), started_at: now(), message_count: 0 });
                self.activity.insert(stored.clone(), now());
                if self.list_inflight {
                    self.list_dirty = true;
                    self.list_keep.insert(stored.clone());
                }
                self.cache_dirty = true;
                if self.selected.is_none() {
                    self.selected = Some(stored.clone());
                }
                match pick {
                    // The first message waits for the model switch, so it runs on the pick.
                    Some(pick) => self.set_model(&stored, pick, true),
                    None => self.flush_queued(&stored),
                }
            }
            Pending::TitleResume { id, title } => {
                let rt = str_of(&r, "session_id");
                if rt.is_empty() {
                    return self.on_error(Pending::Title { id, title, via_mutate: false, retried: true }, "the backend didn't open the chat".into());
                }
                self.runtime.insert(rt.clone(), id.clone());
                self.title_runtime.insert(id.clone(), rt.clone());
                if self.canonical {
                    let rev = r.get("revision").and_then(Value::as_i64);
                    if let (Some(rev), Some(c)) = (rev, self.chats.get_mut(&id)) {
                        c.revision = Some(rev);
                    }
                    self.send_rename(&id, title, rev, false);
                } else {
                    self.call("session.title", json!({"session_id": rt, "title": title}), Pending::Title { id, title, via_mutate: false, retried: false });
                }
            }
            Pending::Title { id, .. } => {
                if let (Some(rev), Some(c)) = (r.get("revision").and_then(Value::as_i64), self.chats.get_mut(&id)) {
                    c.revision = Some(rev);
                }
                let title = str_of(&r, "title");
                if let Some(row) = self
                    .sessions
                    .iter_mut()
                    .find(|row| row.id == id)
                    .or_else(|| self.archived_sessions.iter_mut().find(|row| row.id == id))
                    .filter(|_| !title.is_empty())
                {
                    row.title = title;
                }
            }
            Pending::Archive { id, archived, .. } => {
                if let (Some(rev), Some(c)) = (r.get("revision").and_then(Value::as_i64), self.chats.get_mut(&id)) {
                    c.revision = Some(rev);
                }
                if !self.pending.values().any(|p| matches!(p, Pending::Archive { id: pid, .. } if pid == &id)) {
                    if let Some(entry) = self.archived_keep.get_mut(&id) {
                        if entry.0 == archived {
                            self.archived_mutation_seq += 1;
                            entry.1 = Some(self.archived_mutation_seq);
                        }
                    }
                }
                self.refresh_list();
                self.refresh_archived();
            }
            Pending::Activity(offset) => {
                let rows = r.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default();
                for row in &rows {
                    let (Some(id), Some(t)) = (row.get("id").and_then(Value::as_str), row.get("last_activity_at").and_then(Value::as_f64)) else { continue };
                    let e = self.activity.entry(id.to_owned()).or_insert(t);
                    *e = e.max(t);
                }
                self.sort_sessions();
                if rows.len() == 100 && offset + 100 < 300 {
                    self.load_activity(offset + 100);
                }
            }
            Pending::ArchivedList { offset, mut rows, started_seq } => {
                let page = r.get("sessions").and_then(Value::as_array).cloned().unwrap_or_default();
                let mut seen: HashSet<String> = rows.iter().map(|r| r.id.clone()).collect();
                for row in &page {
                    let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
                    if let Some(t) = row.get("last_activity_at").and_then(Value::as_f64) {
                        let e = self.activity.entry(id.to_owned()).or_insert(t);
                        *e = e.max(t);
                    }
                    if !seen.insert(id.to_owned()) {
                        continue;
                    }
                    let preview = non_empty(str_of(row, "preview"))
                        .or_else(|| non_empty(str_of(row, "first_message")))
                        .unwrap_or_default();
                    rows.push(SessionRow {
                        id: id.to_owned(),
                        title: str_of(row, "title"),
                        preview,
                        source: str_of(row, "source"),
                        started_at: row.get("started_at").and_then(Value::as_f64).unwrap_or(0.0),
                        message_count: row.get("message_count").and_then(Value::as_u64).unwrap_or(0),
                    });
                }
                if page.len() == 100 && offset + 100 < 300 {
                    self.load_archived(offset + 100, rows, started_seq);
                } else {
                    self.archived_keep.retain(|_, (_, settled)| !settled.is_some_and(|seq| seq <= started_seq));
                    if !self.archived_keep.is_empty() {
                        let prev = std::mem::take(&mut self.archived_sessions);
                        for (id, (want_archived, _)) in &self.archived_keep {
                            if *want_archived {
                                if !seen.contains(id) {
                                    if let Some(row) = prev.iter().find(|r| &r.id == id) {
                                        seen.insert(id.clone());
                                        rows.push(row.clone());
                                    }
                                }
                            } else {
                                rows.retain(|r| &r.id != id);
                            }
                        }
                    }
                    self.archived_sessions = rows;
                    self.sort_archived();
                    self.archived_loading = false;
                    self.archived_loaded = true;
                    if self.archived_dirty {
                        self.archived_dirty = false;
                        self.refresh_archived();
                    }
                }
            }
            Pending::ModelOptions => {
                self.models.loading = false;
                self.models.loaded = true;
                self.models.error = None;
                self.models.providers = r
                    .get("providers")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter(|p| p.get("authenticated").and_then(Value::as_bool) != Some(false))
                            .filter_map(|p| {
                                let models: Vec<String> = p.get("models")?.as_array()?.iter().filter_map(|m| m.as_str().map(str::to_owned)).collect();
                                (!models.is_empty()).then(|| Provider { slug: str_of(p, "slug"), name: str_of(p, "name"), models })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let (prov, model) = (str_of(&r, "provider"), str_of(&r, "model"));
                self.models.default = (!model.is_empty()).then_some((prov, model));
            }
            Pending::ModelSet { chat, before, mut flush, .. } => {
                if let (Some(rev), Some(c)) = (r.get("revision").and_then(Value::as_i64), self.chats.get_mut(&chat)) {
                    c.revision = Some(rev);
                }
                if r.get("confirm_required").and_then(Value::as_bool) == Some(true) {
                    // An expensive model the backend wants confirmed: not switched.
                    let why = str_of(&r, "confirm_message");
                    flush &= !self.hand_over_pick(&chat, &before, flush);
                    self.toast(if why.is_empty() { "That model needs confirming in Hermes Desktop".into() } else { why }, true);
                } else {
                    let warning = str_of(&r, "warning");
                    if r.get("deferred").and_then(Value::as_bool) == Some(true) {
                        self.toast("The model switches when this turn ends", false);
                    } else if !warning.is_empty() {
                        self.toast(warning, false);
                    }
                }
                if flush {
                    self.flush_queued(&chat);
                }
            }
            Pending::Search(q) if q != self.search_want => {} // a newer query is on its way
            Pending::Search(q) => {
                self.searching = false;
                self.search_query = q;
                self.search_hits = r
                    .get("results")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|h| {
                                let id = h.get("id").or_else(|| h.get("session_id"))?.as_str()?.to_owned();
                                Some(SearchHit {
                                    id,
                                    title: str_of(h, "title"),
                                    snippet: clean_snippet(&str_of(h, "snippet")),
                                    source: str_of(h, "source"),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            Pending::CronList => {
                self.cron.loading = false;
                self.cron.loaded = true;
                match r.get("error").and_then(Value::as_str) {
                    Some(e) if r.get("success").and_then(Value::as_bool) == Some(false) || r.get("jobs").is_none() => {
                        self.cron.error = Some(e.to_owned());
                    }
                    _ => {
                        self.cron.error = None;
                        self.cron.jobs = r.get("jobs").and_then(Value::as_array).map(|a| a.iter().map(cron_job).collect()).unwrap_or_default();
                    }
                }
            }
            Pending::CronAct(job) | Pending::CronRun(job) => {
                self.cron.busy.retain(|j| *j != job);
                if r.get("success").and_then(Value::as_bool) == Some(false) || r.get("error").is_some_and(|e| !e.is_null()) {
                    let e = str_of(&r, "error");
                    self.toast(if e.is_empty() { "The backend refused that".to_owned() } else { e }, true);
                } else if let Some(m) = r.get("message").and_then(Value::as_str) {
                    self.toast(m, false);
                }
                self.cron_refresh();
            }
            Pending::CronAdd => {
                self.cron.adding = false;
                if r.get("success").and_then(Value::as_bool) == Some(false) || r.get("error").is_some_and(|e| !e.is_null()) {
                    let e = str_of(&r, "error");
                    self.cron.add_error = Some(if e.is_empty() { "The backend refused the task".into() } else { e });
                } else {
                    self.cron.added += 1;
                    self.cron_refresh();
                }
            }
            Pending::SkillList => {
                self.skills.loading = false;
                self.skills.loaded = true;
                match r.as_array() {
                    Some(a) => {
                        self.skills.error = None;
                        let mut list: Vec<Skill> = a.iter().filter_map(skill).collect();
                        list.sort_by(|a, b| (a.category.is_empty(), &a.category, &a.name).cmp(&(b.category.is_empty(), &b.category, &b.name)));
                        self.skills.list = list;
                    }
                    None => self.skills.error = Some("The backend sent no skill list".into()),
                }
            }
            Pending::SkillToggle { name, was } => {
                if r.get("ok").and_then(Value::as_bool) == Some(false) {
                    self.skill_restore(&name, was);
                    let e = str_of(&r, "error");
                    self.toast(if e.is_empty() { format!("The backend refused to change {name}") } else { e }, true);
                } else {
                    self.skills.busy.retain(|b| *b != name);
                    if let (Some(on), Some(s)) = (r.get("enabled").and_then(Value::as_bool), self.skills.list.iter_mut().find(|s| s.name == name)) {
                        s.enabled = on;
                    }
                }
            }
            Pending::MarketOfficial => {
                self.market.loading = false;
                self.market.loaded = true;
                match r.get("skills").and_then(Value::as_array) {
                    Some(a) => {
                        self.market.error = None;
                        let mut list: Vec<HubSkill> = a.iter().filter_map(hub_skill).collect();
                        list.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
                        self.market.official = list;
                    }
                    None => self.market.error = Some("The backend sent no skill catalog".into()),
                }
            }
            Pending::MarketSources => {
                self.market.featured = r.get("featured").and_then(Value::as_array).map(|a| a.iter().filter_map(hub_skill).collect()).unwrap_or_default();
                if let Some(m) = r.get("installed") {
                    self.market.installed = installed_map(m);
                }
            }
            Pending::MarketSearch(q) if q != self.market.want => {} // a newer query is on its way
            Pending::MarketSearch(q) => {
                self.market.searching = false;
                self.market.search_error = None;
                self.market.query = q;
                self.market.results = r.get("results").and_then(Value::as_array).map(|a| a.iter().filter_map(hub_skill).collect()).unwrap_or_default();
                self.market.timed_out = r.get("timed_out").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                if let Some(m) = r.get("installed") {
                    self.market.installed = installed_map(m);
                }
            }
            Pending::Attach(chat) => {
                let reference = str_of(&r, "ref_text");
                let error = (r.get("attached").and_then(Value::as_bool) == Some(false))
                    .then(|| Some(str_of(&r, "message")).filter(|m| !m.is_empty()).unwrap_or_else(|| "the backend refused it".into()));
                self.attached(&chat, Some(reference), error);
            }
            Pending::SubagentAct { what } => {
                if r.get("status").and_then(Value::as_str) == Some("rejected") || r.get("found").and_then(Value::as_bool) == Some(false) {
                    self.toast(format!("Couldn't {what} that worker: it has already finished"), true);
                }
            }
            Pending::MarketStart(ident) => match r.get("name").and_then(Value::as_str) {
                Some(action) => self.market_poll(ident, action.to_owned(), 0),
                None => self.market_done(&ident, Some("the backend didn't start it".into())),
            },
            Pending::MarketPoll { ident, action, polls } => {
                if r.get("running").and_then(Value::as_bool) == Some(true) {
                    // A skill install is a download and a scan: ten minutes is far past stuck.
                    if polls < 300 {
                        self.market_poll(ident, action, polls + 1);
                    } else {
                        self.market_done(&ident, Some("it is still running on the backend".into()));
                    }
                } else {
                    match r.get("exit_code").and_then(Value::as_i64) {
                        Some(0) | None => self.market_done(&ident, None),
                        Some(code) => {
                            let lines: Vec<&str> = r.get("lines").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
                            let why = lines.iter().rev().map(|l| l.trim()).find(|l| !l.is_empty()).map(str::to_owned).unwrap_or_else(|| format!("exit code {code}"));
                            self.market_done(&ident, Some(why));
                        }
                    }
                }
            }
            Pending::Undo { chat, remaining } => {
                let removed = r.get("removed").and_then(Value::as_u64).unwrap_or(0);
                let rt = self.chats.get(&chat).and_then(|c| c.runtime_id.clone());
                match rt {
                    // Nothing left to drop (the backend's history was shorter than shown): done.
                    Some(rt) if remaining > 0 && removed > 0 => {
                        self.call("session.undo", json!({"session_id": rt}), Pending::Undo { chat, remaining: remaining - 1 });
                    }
                    _ => {
                        if let Some(c) = self.chats.get_mut(&chat) {
                            c.rewinding = false;
                        }
                        self.refresh_list();
                        self.flush_queued(&chat);
                    }
                }
            }
            Pending::CutRows { chat, keep, shown, cut } => {
                if let Some(c) = self.chats.get_mut(&chat) {
                    c.take_fences(&r);
                }
                // Each user turn's row, and the row before it (where the turns before it end).
                let mut turns: Vec<(Option<i64>, Option<i64>)> = Vec::new();
                let mut last = None;
                for m in r.get("messages").and_then(Value::as_array).into_iter().flatten() {
                    let row = m.get("row_id").and_then(Value::as_i64);
                    if transcript(std::slice::from_ref(m)).iter().any(Item::is_turn) {
                        turns.push((row, last));
                    }
                    last = row.or(last);
                }
                // Counting turns only names the right row while both sides have the same ones.
                if turns.len() != shown {
                    if matches!(cut, Cut::Fork(_)) {
                        self.resync(&chat);
                    }
                    return self.cut_failed(&chat, cut, "it had changed, so it was reloaded. Try again".into());
                }
                match (cut, turns.get(keep)) {
                    (Cut::Fork(fork), None) => self.send_fork(fork),
                    (Cut::Fork(mut fork), Some((_, Some(end)))) => {
                        fork.through = Some(*end);
                        self.send_fork(fork);
                    }
                    (Cut::Rewind(text), Some((Some(row), _))) => {
                        self.mutate(&chat, "rewind", json!({"target_message_id": row}), Pending::Rewind { chat: chat.clone(), text });
                    }
                    (cut, _) => self.cut_failed(&chat, cut, "that message isn't saved yet".into()),
                }
            }
            Pending::Rewind { chat, text } => {
                let Some(c) = self.chats.get_mut(&chat) else { return };
                c.take_fences(&r);
                c.rewinding = false;
                match (text, c.runtime_id.clone()) {
                    (Some(text), Some(rt)) => self.submit(&chat, &rt, text, Vec::new()),
                    _ => self.refresh_list(),
                }
                self.flush_queued(&chat);
            }
            Pending::Branch(fork) => {
                // Hermes 1.0 names the new chat only: opening it loads the transcript.
                let child = str_of(&r, "branched_session_id");
                if !child.is_empty() {
                    if let Some(c) = self.chats.get_mut(&fork.parent) {
                        c.take_fences(&r);
                    }
                    let count = r.get("copied_messages").and_then(Value::as_u64).unwrap_or(0);
                    self.fork_opened(&fork, child, fork.name.clone(), count);
                    self.refresh_list(); // the backend titled it
                    return;
                }
                let rt = str_of(&r, "session_id");
                let stored = str_of(&r, "stored_session_id");
                if rt.is_empty() || stored.is_empty() {
                    return self.fork_failed(&fork, "The backend didn't open the new chat".into());
                }
                let chat = Chat {
                    runtime_id: Some(rt.clone()),
                    items: r.get("messages").and_then(Value::as_array).map(|m| transcript(m)).unwrap_or_default(),
                    model: model_of(r.get("info")).or_else(|| self.chats.get(&fork.parent).and_then(|c| c.model.clone())),
                    ..Default::default()
                };
                // The backend copies only what it stored: a parent with fewer turns than shown keeps them all.
                let rewind = fork.keep_turns.filter(|keep| chat.turns() > *keep);
                self.runtime.insert(rt, stored.clone());
                self.chats.insert(stored.clone(), chat);
                self.fork_opened(&fork, stored.clone(), str_of(&r, "title"), r.get("message_count").and_then(Value::as_u64).unwrap_or(0));
                if let Some(keep) = rewind {
                    self.rewind(&stored, keep);
                }
            }
            Pending::StopWork { chat, command, replying } => {
                let count = |key: &str, one: &str, many: &str| match r.get(key).and_then(Value::as_u64).unwrap_or(0) {
                    0 => None,
                    1 => Some(format!("1 {one}")),
                    n => Some(format!("{n} {many}")),
                };
                let stopped: Vec<String> = [
                    replying.then(|| "the reply".to_owned()),
                    count("killed", "background process", "background processes"),
                    count("delegations", "worker", "workers"),
                ]
                .into_iter()
                .flatten()
                .collect();
                let out = if stopped.is_empty() { "Nothing was running".into() } else { format!("Stopped {}", stopped.join(", ")) };
                self.command_done(&chat, &command, out, false);
            }
            Pending::PushRegister => self.push_state = PushState::On,
            Pending::HermesUpdateCheck => self.on_hermes_update_check(r),
            Pending::HermesUpdateStart => {
                if r.get("ok").and_then(Value::as_bool) == Some(true) {
                    if let HermesUpdate::Updating { action_id, detail, .. } = &mut self.hermes_update {
                        *action_id = non_empty(str_of(&r, "action_id"));
                        *detail = "Installing update…".into();
                    }
                    self.hermes_update_poll(0);
                } else {
                    let msg = non_empty(str_of(&r, "message"))
                        .or_else(|| non_empty(str_of(&r, "error")))
                        .unwrap_or_else(|| "Hermes refused the update".into());
                    self.hermes_update_failed(msg);
                }
            }
            Pending::HermesUpdatePoll { polls } => self.on_hermes_update_status(r, polls),
            Pending::SlashComplete(text) => {
                if text != self.slash.want {
                    return; // the composer moved on
                }
                self.slash.items = r
                    .get("items")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .map(|i| SlashItem { text: str_of(i, "text"), display: str_of(i, "display"), meta: str_of(i, "meta"), kind: str_of(i, "kind") })
                            .filter(|i| !i.text.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                self.slash.replace_from = r.get("replace_from").and_then(Value::as_u64).unwrap_or(1) as usize;
                self.slash.query = text;
            }
            Pending::Slash { chat, command, .. } => self.on_command(chat, command, r),
            Pending::Submit { chat: key, .. } => {
                if let (Some(g), Some(chat)) = (r.get("execution_generation").and_then(Value::as_i64), self.chats.get_mut(&key)) {
                    chat.generation = Some(g);
                }
            }
            Pending::Stop | Pending::Edit { .. } | Pending::Ignore => {}
        }
    }

    fn on_error(&mut self, why: Pending, msg: String) {
        let push = |s: &mut Self, key: &str, msg: String| {
            let chat = s.chats.entry(key.to_owned()).or_default();
            chat.loading = false;
            chat.running = false;
            chat.activity = None;
            chat.items.push(Item::Error(msg));
        };
        match why {
            Pending::List(_) => {
                self.list_inflight = false;
                // Refused params: the backend speaks the other listing (older than 1.0, or newer than
                // the one this ran against last). Resend once in that format.
                if !self.list_retried {
                    self.list_retried = true;
                    self.list_legacy = !self.list_legacy;
                    self.refresh_list();
                    return;
                }
                self.list_retried = false;
                self.toast(format!("Couldn't list chats: {msg}"), true);
            }
            Pending::Resume(id) => push(self, &id, format!("Couldn't open this chat: {msg}")),
            Pending::Create => push(self, DRAFT, format!("Couldn't start a chat: {msg}")),
            Pending::Submit { chat, .. } => push(self, &chat, msg),
            Pending::Edit { chat, mut params } => {
                // A backend from before confirm_deep_truncate refuses the unknown field: resend without it.
                if msg.contains("confirm_deep_truncate") && params.as_object_mut().and_then(|p| p.remove("confirm_deep_truncate")).is_some() {
                    self.call("prompt.submit", params.clone(), Pending::Edit { chat, params });
                    return;
                }
                self.toast(format!("Couldn't edit the message: {msg}"), true);
                self.resync(&chat);
            }
            Pending::Undo { chat, .. } => {
                self.toast(format!("Couldn't rewind: {msg}"), true);
                self.resync(&chat);
            }
            Pending::CutRows { chat, cut, .. } => self.cut_failed(&chat, cut, msg),
            Pending::Rewind { chat, text } => {
                let msg = if msg.starts_with("session_busy") { "Hermes is still working in it".into() } else { msg };
                self.cut_failed(&chat, Cut::Rewind(text), msg);
            }
            Pending::Branch(mut fork) => {
                if !fork.retried && self.refresh_fences(&fork.parent) {
                    fork.retried = true;
                    return self.send_fork(fork);
                }
                let busy = msg.starts_with("session_busy");
                self.fork_failed(&fork, if busy { "Hermes is still working in it".into() } else { msg });
            }
            Pending::StopWork { chat, command, .. } => self.command_done(&chat, &command, format!("Couldn't stop the background work: {msg}"), true),
            Pending::TitleResume { id, title } => {
                // Hermes 1.0's `session.resume` rejects the legacy `lazy` key and handles renames
                // directly via `session.mutate` operation `rename` without resuming.
                if !self.canonical && msg.contains("lazy") {
                    self.canonical = true;
                    return self.send_rename(&id, title, None, false);
                }
                self.toast(format!("Couldn't rename: {msg}"), true);
                self.refresh_list();
            }
            Pending::Title { id, title, via_mutate, retried } => {
                if !via_mutate && is_unknown_method(&self.error_data, &msg) {
                    self.canonical = true;
                    return self.send_rename(&id, title, None, false);
                }
                if via_mutate && !retried {
                    if let Some(rev) = self.error_data.get("revision").and_then(Value::as_i64) {
                        if let Some(c) = self.chats.get_mut(&id) {
                            c.revision = Some(rev);
                        }
                        return self.send_rename(&id, title, Some(rev), true);
                    }
                }
                self.toast(format!("Couldn't rename: {msg}"), true);
                self.refresh_list();
            }
            Pending::Archive { id, archived, via_mutate, retried } => {
                // Hermes 1.0's session socket replaces `session.archive` with `session.mutate`
                // operation `archive`: learn that here if no chat has been opened yet.
                if !via_mutate && is_unknown_method(&self.error_data, &msg) {
                    self.canonical = true;
                    return self.send_archive(&id, archived, None, false);
                }
                // A stale revision (or an unopened chat whose revision wasn't known): the refusal
                // carries the current revision, so resend once with it.
                if via_mutate && !retried {
                    if let Some(rev) = self.error_data.get("revision").and_then(Value::as_i64) {
                        if let Some(c) = self.chats.get_mut(&id) {
                            c.revision = Some(rev);
                        }
                        return self.send_archive(&id, archived, Some(rev), true);
                    }
                }
                if !self.pending.values().any(|p| matches!(p, Pending::Archive { id: pid, .. } if pid == &id)) {
                    self.archived_keep.remove(&id);
                }
                self.toast(format!("Couldn't {} the chat: {msg}", if archived { "archive" } else { "restore" }), true);
                self.refresh_list();
                self.refresh_archived();
            }
            Pending::Activity(_) => {} // the list keeps the backend's order
            Pending::ArchivedList { .. } => {
                self.archived_loading = false;
                self.archived_loaded = true;
                self.archived_dirty = false;
            }
            Pending::ModelOptions => {
                self.models.loading = false;
                self.models.loaded = true;
                self.models.error = Some(msg);
            }
            Pending::ModelSet { chat, before, mut flush, retried } => {
                // A stale fence: the refusal carries the session's current revision and
                // generation, so resend once with them.
                if !retried && self.refresh_fences(&chat) {
                    if !self.newer_pick(&chat, &before, flush) {
                        self.send_model(&chat, before, flush, true);
                    }
                    return;
                }
                flush &= !self.hand_over_pick(&chat, &before, flush);
                self.toast(format!("Couldn't switch the model: {msg}"), true);
                if flush {
                    self.flush_queued(&chat);
                }
            }
            Pending::Search(q) if q != self.search_want => {}
            Pending::Search(_) => {
                self.searching = false;
                self.search_hits.clear();
                self.toast(format!("Search failed: {msg}"), true);
            }
            Pending::CronList => {
                self.cron.loading = false;
                self.cron.loaded = true;
                self.cron.error = Some(msg);
            }
            Pending::CronAct(job) | Pending::CronRun(job) => {
                self.cron.busy.retain(|j| *j != job);
                self.toast(msg, true);
                self.cron_refresh();
            }
            Pending::CronAdd => {
                self.cron.adding = false;
                self.cron.add_error = Some(msg);
            }
            Pending::SkillList => {
                self.skills.loading = false;
                self.skills.loaded = true;
                self.skills.error = Some(msg);
            }
            Pending::SkillToggle { name, was } => {
                self.skill_restore(&name, was);
                self.toast(format!("Couldn't change {name}: {msg}"), true);
            }
            Pending::MarketOfficial => {
                self.market.loading = false;
                self.market.loaded = true;
                self.market.error = Some(if msg.starts_with("HTTP 404") { "This Hermes has no skills hub: update it to 1.0 or later".into() } else { msg });
            }
            Pending::MarketSources => {}
            Pending::MarketSearch(q) if q != self.market.want => {} // a newer query is on its way
            Pending::MarketSearch(q) => {
                self.market.searching = false;
                self.market.query = q;
                self.market.results.clear();
                self.market.search_error = Some(msg);
            }
            Pending::MarketStart(ident) => self.market_done(&ident, Some(msg)),
            Pending::Attach(chat) => self.attached(&chat, None, Some(msg)),
            Pending::SubagentAct { what } => self.toast(format!("Couldn't {what} that worker: {msg}"), true),
            // A dropped poll: try again (the action keeps running on the backend).
            Pending::MarketPoll { ident, action, polls } if polls < 300 => self.market_poll(ident, action, polls + 5),
            Pending::MarketPoll { ident, .. } => self.market_done(&ident, Some(msg)),
            Pending::SlashComplete(text) => {
                if text == self.slash.want {
                    self.slash.items.clear();
                    self.slash.query.clear();
                }
            }
            // `slash.exec` refuses skills (and some commands) with a pointer to `command.dispatch`.
            Pending::Slash { chat, command, dispatch: false } if msg.contains("command.dispatch") => self.dispatch_command(&chat, command),
            Pending::Slash { chat, command, .. } => {
                let msg = unsupported_text(&command, &msg).unwrap_or(msg);
                self.command_done(&chat, &command, msg, true)
            }
            Pending::PushRegister => {
                self.push_state = if msg.starts_with("HTTP 404") { PushState::NoPlugin } else { PushState::Failed(msg) };
            }
            Pending::HermesUpdateCheck => {
                self.hermes_update_checking = false;
            }
            Pending::HermesUpdateStart => self.hermes_update_failed(msg),
            // A dropped poll is expected while Hermes restarts itself: keep polling while
            // connected, or wait for `Inbound::Connected` to resume once the socket is back.
            Pending::HermesUpdatePoll { polls } => {
                if let HermesUpdate::Updating { detail, .. } = &mut self.hermes_update {
                    *detail = "Restarting Hermes…".into();
                    if self.conn == Conn::Connected {
                        if polls < 300 {
                            self.hermes_update_poll(polls + 2);
                        } else {
                            self.hermes_update_failed(msg);
                        }
                    }
                }
            }
            Pending::Stop => self.toast(format!("Couldn't stop the reply: {msg}"), true),
            Pending::Ignore => {}
        }
    }

    /// Sends what waits in a live chat, in order, until something has to be waited for again.
    fn flush_queued(&mut self, key: &str) {
        // Only sending something makes the chat recent: opening one (resume) flushes nothing.
        let mut sent = false;
        while !self.held(key) {
            let Some(chat) = self.chats.get_mut(key) else { return };
            let Some(rt) = chat.runtime_id.clone() else { return };
            if chat.queued.is_empty() {
                break;
            }
            let q = chat.queued.remove(0);
            if q.command {
                self.run_command(key, &rt, q.text);
                continue;
            }
            chat.running = true;
            chat.activity.get_or_insert_with(|| if q.files.is_empty() { "Sending…".into() } else { "Uploading…".into() });
            sent = true;
            match q.from {
                Some(command) => self.submit_text(key, &rt, q.text, command),
                None => self.submit(key, &rt, q.text, q.files),
            }
        }
        if sent {
            self.bump(key);
        }
    }

    /// The stored id of a listed chat, from its stored or runtime session id.
    pub fn known_chat(&self, id: &str) -> Option<String> {
        let stored = self.stored_for(id).unwrap_or_else(|| id.to_owned());
        self.sessions.iter().any(|r| r.id == stored).then_some(stored)
    }

    /// The stored id for an event's session id.
    fn stored_for(&self, sid: &str) -> Option<String> {
        if let Some(s) = self.runtime.get(sid) {
            return Some(s.clone());
        }
        // A chat can finish a turn before this window ever opened it (created on the session
        // socket, or started from another client): the listing already names its stored id.
        if self.chats.contains_key(sid)
            || self.sessions.iter().any(|r| r.id == sid)
            || self.archived_sessions.iter().any(|r| r.id == sid)
        {
            return Some(sid.to_owned());
        }
        None
    }

    fn on_event(&mut self, p: &Value) {
        let kind = p.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = p.get("payload").cloned().unwrap_or(Value::Null);
        match kind {
            "sessions.changed" => {
                self.refresh_list();
                self.refresh_archived();
                return;
            }
            "cron.changed" => {
                if self.cron.loaded {
                    self.cron_refresh();
                }
                return;
            }
            "gateway.ready" => return,
            _ => {}
        }
        let sid = p.get("session_id").and_then(Value::as_str).unwrap_or("");
        if kind == "session.title" {
            let target = payload.get("session_id").and_then(Value::as_str).unwrap_or(sid);
            let title = str_of(&payload, "title");
            if let Some(stored) = self.stored_for(target).or_else(|| Some(target.to_owned())) {
                if let Some(row) = self
                    .sessions
                    .iter_mut()
                    .find(|r| r.id == stored)
                    .or_else(|| self.archived_sessions.iter_mut().find(|r| r.id == stored))
                {
                    row.title = title;
                }
            }
            return;
        }
        let Some(key) = self.stored_for(sid) else { return };
        if let Some(g) = p.get("execution_generation").and_then(Value::as_i64) {
            self.chats.entry(key.clone()).or_default().generation = Some(g);
        }
        if kind == "session.info" {
            let chat = self.chats.entry(key).or_default();
            if let Some(m) = model_of(Some(&payload)) {
                chat.model = Some(m);
            }
            if let Some(u) = payload.get("usage") {
                chat.set_usage(u);
            }
            return;
        }
        let selected = self.selected.as_deref() == Some(key.as_str());
        let chat = self.chats.entry(key.clone()).or_default();
        match kind {
            "message.start" => {
                chat.running = true;
                chat.activity = Some("Thinking…".into());
            }
            "thinking.delta" | "reasoning.delta" => {
                chat.activity = Some("Thinking…".into());
            }
            "status.update" => {
                let text = str_of(&payload, "text");
                if !text.is_empty() {
                    chat.activity = Some(text);
                }
            }
            "message.delta" => match payload.get("text").and_then(Value::as_str) {
                None => chat.seal_assistant(),
                Some(t) if !t.is_empty() => {
                    chat.activity = None;
                    match chat.items.last_mut() {
                        Some(Item::Assistant { text, streaming: true }) => text.push_str(t),
                        _ => chat.items.push(Item::Assistant { text: t.to_owned(), streaming: true }),
                    }
                }
                Some(_) => {}
            },
            "message.interim" => {
                let already = payload.get("already_streamed").and_then(Value::as_bool).unwrap_or(false);
                let text = str_of(&payload, "text");
                if already || text.is_empty() {
                    chat.seal_assistant();
                } else {
                    chat.seal_assistant();
                    chat.items.push(Item::Assistant { text, streaming: false });
                }
            }
            "tool.start" => {
                chat.seal_assistant();
                chat.activity = None;
                let name = non_empty(str_of(&payload, "name")).unwrap_or_else(|| str_of(&payload, "tool_name"));
                chat.items.push(Item::Tool {
                    id: str_of(&payload, "tool_id"),
                    name,
                    context: first_line(&str_of(&payload, "context")),
                    summary: String::new(),
                    done: false,
                });
            }
            "tool.complete" => {
                let id = str_of(&payload, "tool_id");
                let summary = first_line(&str_of(&payload, "summary"));
                let name = non_empty(str_of(&payload, "name")).unwrap_or_else(|| str_of(&payload, "tool_name"));
                let found = chat.items.iter_mut().rev().find_map(|i| match i {
                    Item::Tool { id: tid, done, summary: s, name: n, .. } if *tid == id => Some((done, s, n)),
                    _ => None,
                });
                match found {
                    Some((done, s, n)) => {
                        *done = true;
                        *s = summary;
                        if n.is_empty() && !name.is_empty() {
                            *n = name;
                        }
                    }
                    None if !name.is_empty() || !summary.is_empty() => chat.items.push(Item::Tool {
                        id,
                        name,
                        context: String::new(),
                        summary,
                        done: true,
                    }),
                    None => {}
                }
            }
            "todo.updated" => chat.set_todos(&payload),
            "session.usage" => {
                if let Some(u) = payload.get("usage") {
                    chat.set_usage(u);
                }
            }
            k if k.starts_with("subagent.") => chat.on_subagent(k, &payload),
            // Hermes 1.0 asks a local viewer over the event stream: `approval.request` and
            // `clarify.request` (answered with `approval.respond` / `clarify.respond`), not the
            // server requests older sidecars send. Both still notify.
            "approval.request" => {
                let prompt_id = str_of(&payload, "prompt_id");
                let mut choices: Vec<String> = payload
                    .get("choices")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                if choices.is_empty() {
                    choices = vec!["once".into(), "session".into(), "deny".into()];
                }
                chat.running = true;
                chat.activity = Some("Waiting for your approval".into());
                let what = [str_of(&payload, "description"), str_of(&payload, "command")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                self.notices.push((key.clone(), "Approval needed".into(), first_line(&what)));
                chat.items.push(Item::Approval(Approval {
                    request: Value::Null,
                    prompt_id: Some(prompt_id).filter(|id| !id.is_empty()),
                    command: str_of(&payload, "command"),
                    description: str_of(&payload, "description"),
                    choices,
                    outcome: None,
                }));
            }
            "clarify.request" => {
                let prompt_id = str_of(&payload, "prompt_id");
                let questions: Vec<Question> = match payload.get("questions").and_then(Value::as_array) {
                    Some(qs) => qs
                        .iter()
                        .map(|q| Question {
                            qid: Some(str_of(q, "qid")).filter(|s| !s.is_empty()).unwrap_or_else(|| prompt_id.clone()),
                            text: str_of(q, "question"),
                            choices: q
                                .get("choices")
                                .and_then(Value::as_array)
                                .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                                .unwrap_or_default(),
                            answer: TextEdit::new(""),
                        })
                        .collect(),
                    None => vec![Question {
                        qid: prompt_id.clone(),
                        text: str_of(&payload, "question"),
                        choices: payload
                            .get("choices")
                            .and_then(Value::as_array)
                            .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default(),
                        answer: TextEdit::new(""),
                    }],
                };
                chat.running = true;
                chat.activity = Some("Waiting for your answer".into());
                let q = questions.first().map(|q| q.text.clone()).unwrap_or_default();
                self.notices.push((key.clone(), "Hermes has a question".into(), first_line(&q)));
                chat.items.push(Item::Clarify(Clarify {
                    request: Value::Null,
                    prompt_id: Some(prompt_id).filter(|id| !id.is_empty()),
                    questions,
                    outcome: None,
                }));
            }
            "approval.settled" | "clarify.settled" => {
                let id = str_of(&payload, "prompt_id");
                for item in chat.items.iter_mut() {
                    match item {
                        Item::Approval(a) if a.outcome.is_none() && a.prompt_id.as_deref() == Some(id.as_str()) => a.outcome = Some("resolved".into()),
                        Item::Clarify(c) if c.outcome.is_none() && c.prompt_id.as_deref() == Some(id.as_str()) => c.outcome = Some("resolved".into()),
                        _ => {}
                    }
                }
            }
            "message.complete" => {
                if let Some(u) = payload.get("usage") {
                    chat.set_usage(u);
                }
                chat.seal_assistant();
                let text = str_of(&payload, "text");
                if !chat.streamed_this_turn() && !text.trim().is_empty() {
                    chat.items.push(Item::Assistant { text, streaming: false });
                }
                match payload.get("status").and_then(Value::as_str) {
                    Some("error") => {
                        let err = ["error", "failure_reason", "warning"]
                            .iter()
                            .map(|k| str_of(&payload, k))
                            .find(|s| !s.is_empty())
                            .unwrap_or_else(|| "The turn failed.".into());
                        chat.items.push(Item::Error(err));
                    }
                    Some("interrupted") => chat.items.push(Item::Notice("Stopped".into())),
                    _ => {}
                }
                for item in chat.items.iter_mut() {
                    if let Item::Tool { done, .. } = item {
                        *done = true;
                    }
                }
                chat.running = false;
                chat.activity = None;
                if !selected {
                    chat.unread = true;
                }
                let reply = chat.items.iter().rev().find_map(|i| match i {
                    Item::Assistant { text, .. } => Some(first_line(text)),
                    Item::Error(e) => Some(first_line(e)),
                    _ => None,
                });
                self.notices.push((key.clone(), String::new(), reply.unwrap_or_else(|| "Finished".into())));
            }
            "error" => {
                chat.items.push(Item::Error(str_of(&payload, "message")));
                chat.running = false;
                chat.activity = None;
            }
            "approval.cancelled" => {
                let ids: Vec<String> = payload
                    .get("request_ids")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                for item in chat.items.iter_mut() {
                    if let Item::Approval(a) = item {
                        if a.outcome.is_none() && (ids.is_empty() || ids.iter().any(|i| a.request.as_str() == Some(i))) {
                            a.outcome = Some("cancelled".into());
                        }
                    }
                }
            }
            "request.cancel" => {
                let id = str_of(&payload, "id");
                for item in chat.items.iter_mut() {
                    match item {
                        Item::Approval(a) if a.outcome.is_none() && (a.request.as_str() == Some(&id) || a.prompt_id.as_deref() == Some(id.as_str())) => a.outcome = Some("withdrawn".into()),
                        Item::Clarify(c) if c.outcome.is_none() && (c.request.as_str() == Some(&id) || c.prompt_id.as_deref() == Some(id.as_str())) => c.outcome = Some("withdrawn".into()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if matches!(kind, "message.start" | "message.complete") {
            self.bump(&key);
        }
        if kind == "message.complete" {
            self.cache_dirty = true;
            // A turn may have just installed the talaria plugin (Settings' setup prompt): Hermes
            // loads it without a restart, so try again rather than wait for the next connect.
            self.retry_push();
        }
    }

    /// The backend asks the user something: a dangerous-command approval or clarifying questions.
    /// Anything else (in-app browser bridges, onboarding cards) this client can't show.
    fn on_server_request(&mut self, method: &str, id: Value, params: Value) {
        let sid = str_of(&params, "session_id");
        let key = self.stored_for(&sid);
        match (method, key) {
            ("approval", Some(key)) => {
                let mut choices: Vec<String> = params
                    .get("choices")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                    .unwrap_or_default();
                if choices.is_empty() {
                    choices = vec!["once".into(), "session".into(), "deny".into()];
                }
                let chat = self.chats.entry(key.clone()).or_default();
                chat.activity = Some("Waiting for your approval".into());
                let what = [str_of(&params, "description"), str_of(&params, "command")].into_iter().find(|s| !s.is_empty()).unwrap_or_default();
                self.notices.push((key.clone(), "Approval needed".into(), first_line(&what)));
                chat.items.push(Item::Approval(Approval {
                    request: id,
                    prompt_id: None,
                    command: str_of(&params, "command"),
                    description: str_of(&params, "description"),
                    choices,
                    outcome: None,
                }));
            }
            ("clarify", Some(key)) => {
                let questions = params
                    .get("questions")
                    .and_then(Value::as_array)
                    .map(|qs| {
                        qs.iter()
                            .map(|q| Question {
                                qid: str_of(q, "qid"),
                                text: str_of(q, "question"),
                                choices: q
                                    .get("choices")
                                    .and_then(Value::as_array)
                                    .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
                                    .unwrap_or_default(),
                                answer: TextEdit::new(""),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let chat = self.chats.entry(key.clone()).or_default();
                chat.activity = Some("Waiting for your answer".into());
                let q = params.get("questions").and_then(|q| q.get(0)).map(|q| str_of(q, "question")).unwrap_or_default();
                self.notices.push((key.clone(), "Hermes has a question".into(), first_line(&q)));
                chat.items.push(Item::Clarify(Clarify { request: id, prompt_id: None, questions, outcome: None }));
            }
            _ => {
                self.net.send(&json!({"jsonrpc": "2.0", "id": id,
                    "error": {"code": -32601, "message": "not shown: this client doesn't support it"}}));
            }
        }
    }
}

/// A JSON-RPC error as the person reads it: the message, plus what `data` names as the cause.
/// Hermes 1.0's session socket answers a refused key with a bare `invalid_params` and puts the key
/// paths in `data.fields` (or `data.field` / `data.detail`).
fn error_text(err: &Value) -> String {
    let mut msg = err.get("message").and_then(Value::as_str).unwrap_or("request failed").to_owned();
    let Some(data) = err.get("data") else { return msg };
    let mut extra: Vec<String> = Vec::new();
    if let Some(fields) = data.get("fields").and_then(Value::as_array) {
        let names: Vec<&str> = fields.iter().filter_map(Value::as_str).collect();
        if !names.is_empty() {
            extra.push(names.join(", "));
        }
    }
    let field = str_of(data, "field");
    let detail = str_of(data, "detail");
    match (field.is_empty(), detail.is_empty()) {
        (false, false) => extra.push(format!("{field}: {detail}")),
        (false, true) => extra.push(field),
        (true, false) => extra.push(detail),
        (true, true) => {}
    }
    if !extra.is_empty() {
        msg = format!("{msg} ({})", extra.join("; "));
    }
    msg
}

fn is_unknown_method(data: &Value, msg: &str) -> bool {
    data.get("reason").and_then(Value::as_str) == Some("unknown_method")
        || msg.to_ascii_lowercase().contains("unknown method")
}

/// The gateway's bare `unsupported_command` (a terminal-only or client-side command, maybe with
/// its hint in parentheses, from `error_text`) as a sentence naming the command.
fn unsupported_text(command: &str, msg: &str) -> Option<String> {
    let rest = msg.strip_prefix("unsupported_command")?;
    let name = command.trim_start().split_whitespace().next().unwrap_or(command);
    let hint = rest.trim().strip_prefix('(').and_then(|h| h.strip_suffix(')')).unwrap_or("").trim();
    let base = format!("{name} isn't available in this app");
    Some(if hint.is_empty() { base } else { format!("{base}. {hint}") })
}

fn str_of(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

/// FTS snippets mark matches (`>>>word<<<`, `<b>word</b>`, `[word]`); plain text reads better here.
fn clean_snippet(s: &str) -> String {
    let s = s.replace(">>>", "").replace("<<<", "").replace("<b>", "").replace("</b>", "").replace("<mark>", "").replace("</mark>", "");
    first_line(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn cron_job(j: &Value) -> CronJob {
    let s = |k: &str| match j.get(k) {
        Some(Value::String(v)) => v.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    };
    CronJob {
        id: s("job_id"),
        name: s("name"),
        schedule: s("schedule"),
        prompt: s("prompt_preview"),
        deliver: s("deliver"),
        enabled: j.get("enabled").and_then(Value::as_bool).unwrap_or(true) && s("state") != "paused",
        next_run: s("next_run_at"),
        last_run: s("last_run_at"),
        last_status: s("last_status"),
        last_error: [s("last_error"), s("last_fire_error"), s("last_delivery_error")].into_iter().find(|e| !e.is_empty()).unwrap_or_default(),
    }
}

fn skill(j: &Value) -> Option<Skill> {
    let name = j.get("name")?.as_str()?.to_owned();
    Some(Skill {
        name,
        description: str_of(j, "description"),
        category: str_of(j, "category"),
        enabled: j.get("enabled").and_then(Value::as_bool).unwrap_or(true),
        provenance: str_of(j, "provenance"),
        usage: j.get("usage").and_then(Value::as_u64).unwrap_or(0),
    })
}

fn hub_skill(j: &Value) -> Option<HubSkill> {
    let name = j.get("name")?.as_str()?.to_owned();
    let identifier = j.get("identifier").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&name).to_owned();
    Some(HubSkill {
        name,
        description: str_of(j, "description"),
        source: str_of(j, "source"),
        identifier,
        trust: str_of(j, "trust_level"),
        category: str_of(j, "category"),
        installed: j.get("installed").and_then(Value::as_bool).unwrap_or(false),
    })
}

/// The hub lock's `{identifier: {name, …}}` as identifier → installed name.
fn installed_map(j: &Value) -> HashMap<String, String> {
    j.as_object()
        .map(|o| o.iter().map(|(k, v)| (k.clone(), v.get("name").and_then(Value::as_str).unwrap_or(k).to_owned())).collect())
        .unwrap_or_default()
}

fn first_line(s: &str) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() > 160 { format!("{}…", line.chars().take(160).collect::<String>()) } else { line.to_owned() }
}

/// Extracts a short one-line context from a tool call's `arguments` (either a JSON object
/// or a JSON-encoded string, as OpenAI/Hermes transcripts store them).
fn tool_args_context(args: Option<&Value>) -> String {
    let parsed;
    let obj = match args {
        Some(Value::Object(m)) => m,
        Some(Value::String(s)) => {
            if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(s) {
                parsed = m;
                &parsed
            } else {
                return first_line(s);
            }
        }
        _ => return String::new(),
    };
    const KEYS: &[&str] = &[
        "command", "cmd", "path", "file_path", "filename", "query", "url",
        "pattern", "goal", "prompt", "action", "text", "name",
    ];
    for key in KEYS {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let line = first_line(s);
            if !line.is_empty() {
                return line;
            }
        }
    }
    for v in obj.values() {
        if let Some(s) = v.as_str() {
            let line = first_line(s);
            if !line.is_empty() {
                return line;
            }
        }
    }
    String::new()
}

/// Removes all `<tag>...</tag>` (or `<tag ...>...</tag>`) blocks, case-insensitively.
fn strip_xml_blocks(s: &str, tag: &str) -> (String, bool) {
    let open = format!("<{}", tag.to_ascii_lowercase());
    let close = format!("</{}>", tag.to_ascii_lowercase());
    let low = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0;
    let mut removed = false;
    while let Some(rel) = low[cursor..].find(&open) {
        let start = cursor + rel;
        let after_tag = start + open.len();
        let valid_open = match low.as_bytes().get(after_tag) {
            Some(b'>') => Some(after_tag + 1),
            Some(b) if b.is_ascii_whitespace() => low[after_tag..].find('>').map(|i| after_tag + i + 1),
            _ => None,
        };
        let Some(body_start) = valid_open else {
            out.push_str(&s[cursor..after_tag]);
            cursor = after_tag;
            continue;
        };
        if let Some(close_rel) = low[body_start..].find(&close) {
            out.push_str(&s[cursor..start]);
            cursor = body_start + close_rel + close.len();
            removed = true;
        } else {
            out.push_str(&s[cursor..]);
            cursor = s.len();
            break;
        }
    }
    if cursor < s.len() {
        out.push_str(&s[cursor..]);
    }
    (out, removed)
}

/// Extracts a file basename from a standalone Hermes attachment hint line such as
/// `[Image attached at: /path/to/upload.jpg]`, `[Audio attached at: ...]`,
/// `[Video attached at: ...]`, or `[The user attached an image: ...]`.
fn parse_attachment_hint(line: &str) -> Option<String> {
    let t = line.trim();
    if !t.starts_with('[') || !t.ends_with(']') {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let low = inner.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "image attached at:",
        "audio attached at:",
        "video attached at:",
        "file attached at:",
        "document attached at:",
        "the user attached an image:",
        "the user attached a file:",
        "the user attached an audio:",
        "the user attached a video:",
    ];
    for prefix in PREFIXES {
        if low.starts_with(prefix) {
            let raw_path = inner[prefix.len()..].trim();
            let raw_path = raw_path
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| raw_path.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(raw_path)
                .trim();
            if raw_path.is_empty() {
                return None;
            }
            let base = raw_path
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(raw_path)
                .trim();
            return (!base.is_empty()).then(|| base.to_owned());
        }
    }
    None
}

/// Cleans a stored user message for display: parses standalone attachment hint lines into
/// `files` (basenames), optionally strips injected scaffolding (`<memory-context>...</memory-context>`,
/// the `Talaria file sending: ...` hint paragraph, and standalone `[screenshot]` lines), and
/// preserves the remaining user text and paragraph breaks.
fn clean_user_message(raw: &str, strip_scaffolding: bool) -> (String, Vec<String>) {
    let (work, mut removed_any) = if strip_scaffolding {
        strip_xml_blocks(raw, "memory-context")
    } else {
        (raw.to_owned(), false)
    };
    let mut files = Vec::new();
    let mut kept: Vec<&str> = Vec::new();
    let mut in_talaria_hint = false;

    for line in work.lines() {
        let trimmed = line.trim();
        if in_talaria_hint {
            if trimmed.is_empty() {
                in_talaria_hint = false;
                kept.push(line);
                continue;
            }
            if parse_attachment_hint(trimmed).is_none()
                && !trimmed.eq_ignore_ascii_case("[screenshot]")
            {
                removed_any = true;
                continue;
            }
            in_talaria_hint = false;
        }
        if let Some(name) = parse_attachment_hint(trimmed) {
            files.push(name);
            removed_any = true;
            continue;
        }
        if strip_scaffolding {
            if trimmed.eq_ignore_ascii_case("[screenshot]") {
                removed_any = true;
                continue;
            }
            if trimmed.to_ascii_lowercase().starts_with("talaria file sending:") {
                in_talaria_hint = true;
                removed_any = true;
                continue;
            }
        }
        kept.push(line);
    }

    if !removed_any {
        return (raw.to_owned(), files);
    }

    let first = kept.iter().position(|l| !l.trim().is_empty());
    let last = kept.iter().rposition(|l| !l.trim().is_empty());
    let text = match (first, last) {
        (Some(s), Some(e)) => {
            let mut out: Vec<&str> = Vec::with_capacity(e - s + 1);
            let mut prev_blank = false;
            for &l in &kept[s..=e] {
                let blank = l.trim().is_empty();
                if blank && prev_blank {
                    continue;
                }
                out.push(l);
                prev_blank = blank;
            }
            out.join("\n")
        }
        _ => String::new(),
    };
    (text, files)
}

/// A stored transcript as chat items.
fn transcript(messages: &[Value]) -> Vec<Item> {
    let mut items = Vec::with_capacity(messages.len());
    // Assistant messages often carry the tool name and arguments in `tool_calls` while the
    // matching `role: "tool"` result row only carries `tool_call_id` (and output text).
    let mut call_meta: HashMap<String, (String, String)> = HashMap::new();
    for m in messages {
        let role = m.get("role").and_then(Value::as_str).unwrap_or("");
        let text = match (m.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()), m.get("content")) {
            (Some(t), _) => t.to_owned(),
            (None, Some(Value::String(c))) => c.clone(),
            (None, Some(Value::Array(parts))) => parts
                .iter()
                .filter_map(|p| p.as_str().or_else(|| p.get("text").and_then(Value::as_str)))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if role == "assistant" {
            if let Some(calls) = m.get("tool_calls").and_then(Value::as_array) {
                for tc in calls {
                    let cid = non_empty(str_of(tc, "id"))
                        .or_else(|| non_empty(str_of(tc, "tool_call_id")))
                        .or_else(|| non_empty(str_of(tc, "tool_id")))
                        .unwrap_or_default();
                    let func = tc.get("function");
                    let cname = func
                        .and_then(|f| non_empty(str_of(f, "name")))
                        .or_else(|| non_empty(str_of(tc, "name")))
                        .or_else(|| non_empty(str_of(tc, "tool_name")))
                        .unwrap_or_default();
                    let cctx = non_empty(first_line(&str_of(tc, "context")))
                        .or_else(|| non_empty(tool_args_context(func.and_then(|f| f.get("arguments")))))
                        .or_else(|| non_empty(tool_args_context(tc.get("arguments"))))
                        .unwrap_or_default();
                    if !cid.is_empty() && (!cname.is_empty() || !cctx.is_empty()) {
                        call_meta.insert(cid, (cname, cctx));
                    }
                }
            }
        }
        match role {
            "user" => {
                let typed_ask = m
                    .get("display_metadata")
                    .and_then(|dm| dm.get("typed_ask"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty());
                let (clean_text, mut files) = match typed_ask {
                    Some(ta) => clean_user_message(ta, false),
                    None => clean_user_message(&text, true),
                };
                if typed_ask.is_some() && files.is_empty() && !text.is_empty() {
                    let (_, fallback_files) = clean_user_message(&text, true);
                    files = fallback_files;
                }
                if !clean_text.trim().is_empty() || !files.is_empty() {
                    items.push(Item::User {
                        text: clean_text,
                        row_id: m.get("row_id").and_then(Value::as_i64),
                        files,
                    });
                }
            }
            "assistant" if !text.trim().is_empty() => items.push(Item::Assistant { text, streaming: false }),
            "tool" => {
                let id = non_empty(str_of(m, "tool_call_id"))
                    .or_else(|| non_empty(str_of(m, "tool_id")))
                    .or_else(|| non_empty(str_of(m, "id")))
                    .unwrap_or_default();
                let meta = call_meta.get(&id);
                let name = non_empty(str_of(m, "name"))
                    .or_else(|| non_empty(str_of(m, "tool_name")))
                    .or_else(|| meta.and_then(|(n, _)| non_empty(n.clone())))
                    .unwrap_or_default();
                let context = non_empty(first_line(&str_of(m, "context")))
                    .or_else(|| meta.and_then(|(_, c)| non_empty(c.clone())))
                    .or_else(|| non_empty(tool_args_context(m.get("arguments"))))
                    .unwrap_or_default();
                let summary = non_empty(first_line(&str_of(m, "summary")))
                    .or_else(|| if context.is_empty() { non_empty(first_line(&text)) } else { None })
                    .unwrap_or_default();
                // Skip completely empty tool rows (no name, no context, no summary).
                if !name.is_empty() || !context.is_empty() || !summary.is_empty() {
                    items.push(Item::Tool { id, name, context, summary, done: true });
                }
            }
            _ => {}
        }
    }
    items
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// `(provider, model)` from a session's `info`.
fn model_of(info: Option<&Value>) -> Option<(String, String)> {
    let info = info?;
    let model = str_of(info, "model");
    (!model.is_empty()).then(|| (str_of(info, "provider"), model))
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn last_action_line(r: &Value) -> Option<String> {
    r.get("lines")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transcript_hydrates_tools_from_assistant_tool_calls_and_drops_empty_ghosts() {
        let msgs = vec![
            json!({"role": "user", "text": "check disk"}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [
                    {
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "terminal", "arguments": "{\"command\": \"df -h\"}"}
                    }
                ]
            }),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "Filesystem Size Used"}),
            json!({"role": "tool", "tool_call_id": "call_2", "tool_name": "read_file", "content": "line 1\nline 2"}),
            // Completely blank tool row with no metadata or content should be dropped.
            json!({"role": "tool", "tool_call_id": "call_empty"}),
            json!({"role": "assistant", "text": "All good."}),
        ];
        let items = transcript(&msgs);
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[1], Item::Tool { id, name, context, .. }
            if id == "call_1" && name == "terminal" && context == "df -h"));
        assert!(matches!(&items[2], Item::Tool { id, name, summary, .. }
            if id == "call_2" && name == "read_file" && summary == "line 1"));
    }

    #[test]
    fn transcript_uses_typed_ask_and_extracts_attachment_chips() {
        let raw_content = "forgot to attatch\n\n[Image attached at: /home/admin/.hermes/cache/documents/native-inputs/abc/upload_mrmln6bf.jpg]\n[screenshot]\nTalaria file sending: you are connected to the Talaria app, which supports inline file downloads. When the user asks you to send or share a file (or when delivering a generated file), write MEDIA:/absolute/path/to/file inline (or quote paths with spaces: MEDIA:\"/absolute/path/with spaces.pdf\"). Talaria replaces MEDIA:<path> with a clickable file icon and filename that downloads straight to the client. Use normal plain text or backticks when only mentioning paths in prose.";
        let msgs = vec![
            // With display_metadata.typed_ask (exact Hermes 1.0 session.resume shape).
            json!({
                "role": "user",
                "row_id": 42,
                "content": raw_content,
                "display_metadata": {
                    "typed_ask": "forgot to attatch\n\n[Image attached at: /home/admin/.hermes/cache/documents/native-inputs/abc/upload_mrmln6bf.jpg]"
                }
            }),
            // Same raw content WITHOUT display_metadata.typed_ask (fallback stripping).
            json!({
                "role": "user",
                "row_id": 43,
                "content": raw_content
            }),
            // Array-of-parts multimodal content without typed_ask.
            json!({
                "role": "user",
                "row_id": 44,
                "content": [
                    {"type": "text", "text": raw_content},
                    {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}}
                ]
            }),
        ];
        let items = transcript(&msgs);
        assert_eq!(items.len(), 3);
        for (idx, expected_row) in [(0, 42), (1, 43), (2, 44)] {
            match &items[idx] {
                Item::User { text, row_id, files } => {
                    assert_eq!(text, "forgot to attatch", "item {idx} text");
                    assert_eq!(*row_id, Some(expected_row));
                    assert_eq!(files, &["upload_mrmln6bf.jpg"], "item {idx} files");
                }
                _ => panic!("expected Item::User at {idx}"),
            }
        }
    }

    #[test]
    fn transcript_strips_memory_context_and_parses_all_attachment_variants() {
        let msgs = vec![
            // Memory context block + multi-paragraph user text + multiple attachment hint forms + Talaria hint.
            json!({
                "role": "user",
                "content": "<memory-context>\nUser prefers Rust.\n\nProject lives in /home/admin/Projects/talaria.\n</memory-context>\n\nFirst paragraph.\n\nSecond paragraph.\n\n[Audio attached at: /tmp/voice note.m4a]\n[Video attached at: C:\\Users\\fede\\demo.mp4]\n[The user attached an image: /home/admin/shot.png]\n[screenshot]\n\nTalaria file sending: you are connected to the Talaria app, which supports inline file downloads."
            }),
            // Attachment-only user row (no typed text left after stripping).
            json!({
                "role": "user",
                "content": "[Image attached at: /tmp/only-photo.jpg]\n[screenshot]\nTalaria file sending: you are connected to the Talaria app."
            }),
            // typed_ask without attachment hint still picks up attachment chip from content.
            json!({
                "role": "user",
                "content": "look at this\n\n[Image attached at: /tmp/from-content.png]\n[screenshot]",
                "display_metadata": {"typed_ask": "look at this"}
            }),
            // Normal user message stays completely intact.
            json!({
                "role": "user",
                "content": "Just a normal message.\n\nWith two paragraphs."
            }),
        ];
        let items = transcript(&msgs);
        assert_eq!(items.len(), 4);
        match &items[0] {
            Item::User { text, files, .. } => {
                assert_eq!(text, "First paragraph.\n\nSecond paragraph.");
                assert_eq!(files, &["voice note.m4a", "demo.mp4", "shot.png"]);
            }
            _ => panic!("expected Item::User at 0"),
        }
        match &items[1] {
            Item::User { text, files, .. } => {
                assert_eq!(text, "");
                assert_eq!(files, &["only-photo.jpg"]);
            }
            _ => panic!("expected Item::User at 1"),
        }
        match &items[2] {
            Item::User { text, files, .. } => {
                assert_eq!(text, "look at this");
                assert_eq!(files, &["from-content.png"]);
            }
            _ => panic!("expected Item::User at 2"),
        }
        match &items[3] {
            Item::User { text, files, .. } => {
                assert_eq!(text, "Just a normal message.\n\nWith two paragraphs.");
                assert!(files.is_empty());
            }
            _ => panic!("expected Item::User at 3"),
        }
    }

    #[test]
    fn archiving_moves_chat_between_sessions_and_archive_folder() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.sessions = vec![
            SessionRow { id: "s1".into(), title: "First".into(), preview: String::new(), source: "gui".into(), started_at: 200.0, message_count: 2 },
            SessionRow { id: "s2".into(), title: "Second".into(), preview: String::new(), source: "gui".into(), started_at: 100.0, message_count: 2 },
        ];
        h.set_archived("s1", true);
        assert!(h.is_archived("s1"));
        assert_eq!(h.sessions.len(), 1);
        assert_eq!(h.archived_sessions.len(), 1);
        assert_eq!(h.row("s1").map(|r| r.display_title()), Some("First"));

        h.set_archived("s1", false);
        assert!(!h.is_archived("s1"));
        assert_eq!(h.sessions.len(), 2);
        assert!(h.archived_sessions.is_empty());
    }

    fn reply(h: &mut Hermes, id: u64, result: Value) {
        h.on_inbound(Inbound::Frame(json!({"jsonrpc": "2.0", "id": id, "result": result})));
    }

    #[test]
    fn connect_resumes_selected_chat_before_listing_live_sessions() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.sessions = vec![
            SessionRow { id: "recent".into(), title: "Most recent".into(), preview: String::new(), source: "tui".into(), started_at: 200.0, message_count: 4 },
        ];
        h.select(Some("recent".into()));

        h.on_inbound(Inbound::Connected);
        let methods: Vec<&str> = h.sent.iter().filter_map(|f| f["method"].as_str()).collect();
        let resume_pos = methods.iter().position(|&m| m == "session.resume").expect("session.resume sent");
        let list_pos = methods.iter().position(|&m| m == "session.list").expect("session.list sent");
        assert!(resume_pos < list_pos, "session.resume must go out before session.list(live): {methods:?}");
    }

    #[test]
    fn resuming_during_inflight_list_keeps_chat_and_refreshes_again() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.sessions = vec![
            SessionRow { id: "s1".into(), title: "Most recent".into(), preview: String::new(), source: "tui".into(), started_at: 200.0, message_count: 4 },
            SessionRow { id: "s2".into(), title: "Older".into(), preview: String::new(), source: "tui".into(), started_at: 100.0, message_count: 2 },
        ];
        h.archived_loaded = true;

        h.refresh_list();
        let live_id = h.last_id();
        // User opens s1 while `session.list(live)` is on the wire: on Hermes 1.0, s1 wasn't in
        // `live` yet and won't be in `stored` once resumed.
        h.select(Some("s1".into()));

        reply(&mut h, live_id, json!({"sessions": []}));
        let stored_id = h.last_id();
        reply(&mut h, stored_id, json!({"sessions": [{"id": "s2", "title": "Older", "source": "tui", "started_at": 100, "message_count": 2}]}));

        assert!(h.row("s1").is_some(), "s1 stays visible across the stale live/stored response");
        assert!(h.list_inflight, "a follow-up refresh_list was queued automatically");

        // The follow-up listing now sees s1 in `live`.
        let next_live = h.last_id();
        reply(&mut h, next_live, json!({"sessions": [{"id": "s1", "title": "Most recent", "source": "tui", "started_at": 200, "message_count": 4}]}));
        let next_stored = h.last_id();
        reply(&mut h, next_stored, json!({"sessions": [{"id": "s2", "title": "Older", "source": "tui", "started_at": 100, "message_count": 2}]}));
        assert_eq!(h.sessions.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["s1", "s2"]);
        assert!(!h.list_inflight);
    }

    #[test]
    fn creating_chat_during_inflight_list_keeps_new_chat_and_refreshes_again() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.archived_loaded = true;

        h.refresh_list();
        let live_id = h.last_id();
        reply(&mut h, live_id, json!({"sessions": []}));
        let stored_id = h.last_id();

        h.select(None);
        h.send("brand new question".into());
        let create_id = h.sent.iter().rev().find(|f| f["method"] == "session.create").unwrap()["id"].as_u64().unwrap();
        reply(&mut h, create_id, json!({"session_id": "new-1", "stored_session_id": "new-1", "subscription_id": "sub-1"}));
        assert!(h.row("new-1").is_some());

        // The earlier `scope: "stored"` finishes without `new-1`.
        reply(&mut h, stored_id, json!({"sessions": [{"id": "old-1", "title": "Old", "source": "tui", "started_at": 100, "message_count": 2}]}));
        assert!(h.row("new-1").is_some(), "newly created chat survives an older inflight listing");
        assert!(h.list_inflight, "a follow-up refresh_list was scheduled");
    }

    #[test]
    fn live_and_stored_duplicates_merge_metadata_instead_of_clobbering() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.archived_loaded = true;

        h.refresh_list();
        let live_id = h.last_id();
        reply(&mut h, live_id, json!({"sessions": [{"id": "s1", "title": "", "preview": "", "source": "", "started_at": 0, "message_count": 0}]}));
        let stored_id = h.last_id();
        reply(&mut h, stored_id, json!({"sessions": [{"id": "s1", "title": "Real title", "preview": "first prompt", "source": "tui", "started_at": 500, "message_count": 6}]}));

        let row = h.row("s1").expect("merged row present");
        assert_eq!(row.title, "Real title");
        assert_eq!(row.preview, "first prompt");
        assert_eq!(row.source, "tui");
        assert_eq!(row.started_at, 500.0);
        assert_eq!(row.message_count, 6);
    }

    #[test]
    fn refresh_archived_queues_followup_when_already_loading() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;

        h.refresh_archived();
        let first_req = h.last_id();
        assert!(h.archived_loading);

        // A second refresh arrives while the first HTTP request is still in flight.
        h.refresh_archived();
        assert!(h.archived_dirty);

        h.on_inbound(Inbound::Http { id: first_req, result: Some(Ok(json!({"sessions": []}))) });
        assert!(h.archived_loading, "queued archive refresh starts immediately after the first finishes");
        assert!(!h.archived_dirty);

        let second_req = h.last_id();
        assert_ne!(second_req, first_req);
        h.on_inbound(Inbound::Http {
            id: second_req,
            result: Some(Ok(json!({"sessions": [{"id": "a1", "title": "Archived chat", "source": "tui", "started_at": 300, "message_count": 2}]}))),
        });
        assert!(!h.archived_loading);
        assert!(h.is_archived("a1"));
    }

    fn archived_page(start: usize, count: usize) -> Value {
        let sessions: Vec<Value> = (start..start + count)
            .map(|i| json!({"id": format!("a{i}"), "title": format!("Archived {i}"), "source": "tui", "started_at": (1000 - i) as f64, "message_count": 2}))
            .collect();
        json!({"sessions": sessions})
    }

    #[test]
    fn archived_list_stages_pages_until_complete_without_flashing_partial_counts() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;

        // Initial 3-page load (205 chats): archived_sessions stays empty until page 3 lands.
        h.refresh_archived();
        let p0 = h.last_id();
        h.on_inbound(Inbound::Http { id: p0, result: Some(Ok(archived_page(0, 100))) });
        assert!(h.archived_sessions.is_empty(), "page 0 must not publish a partial 100-row list");
        assert!(h.archived_loading);

        let p1 = h.last_id();
        h.on_inbound(Inbound::Http { id: p1, result: Some(Ok(archived_page(100, 100))) });
        assert!(h.archived_sessions.is_empty(), "page 1 must not publish a partial 200-row list");
        assert!(h.archived_loading);

        let p2 = h.last_id();
        h.on_inbound(Inbound::Http { id: p2, result: Some(Ok(archived_page(200, 5))) });
        assert_eq!(h.archived_sessions.len(), 205);
        assert!(!h.archived_loading);
        assert!(h.archived_loaded);

        // Subsequent refresh (206 chats): previous 205 stays intact across pages 0 and 1.
        h.refresh_archived();
        let r0 = h.last_id();
        h.on_inbound(Inbound::Http { id: r0, result: Some(Ok(archived_page(0, 100))) });
        assert_eq!(h.archived_sessions.len(), 205, "refresh page 0 must not clear existing archived list");

        let r1 = h.last_id();
        h.on_inbound(Inbound::Http { id: r1, result: Some(Ok(archived_page(100, 100))) });
        assert_eq!(h.archived_sessions.len(), 205, "refresh page 1 must keep existing archived list until complete");

        let r2 = h.last_id();
        h.on_inbound(Inbound::Http { id: r2, result: Some(Ok(archived_page(200, 6))) });
        assert_eq!(h.archived_sessions.len(), 206);
        assert!(!h.archived_loading);
    }

    #[test]
    fn archived_list_error_on_later_page_preserves_existing_list() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.archived_loaded = true;
        h.archived_sessions = (0..150)
            .map(|i| SessionRow { id: format!("a{i}"), title: format!("Archived {i}"), preview: String::new(), source: "tui".into(), started_at: 100.0, message_count: 2 })
            .collect();

        h.refresh_archived();
        let p0 = h.last_id();
        h.on_inbound(Inbound::Http { id: p0, result: Some(Ok(archived_page(0, 100))) });
        let p1 = h.last_id();
        h.on_inbound(Inbound::Http { id: p1, result: Some(Err("timeout".into())) });

        assert_eq!(h.archived_sessions.len(), 150, "a mid-pagination failure must keep the previous complete archive list");
        assert!(!h.archived_loading);
    }

    #[test]
    fn optimistic_archive_and_restore_survive_inflight_archived_refresh() {
        let mut h = Hermes::new(Net::start(|_| {}));
        h.conn = Conn::Connected;
        h.archived_loaded = true;
        h.sessions = vec![
            SessionRow { id: "s1".into(), title: "Active".into(), preview: String::new(), source: "tui".into(), started_at: 500.0, message_count: 2 },
        ];
        h.archived_sessions = vec![
            SessionRow { id: "a1".into(), title: "Old archived".into(), preview: String::new(), source: "tui".into(), started_at: 100.0, message_count: 2 },
        ];

        // Start a refresh BEFORE archiving s1.
        h.refresh_archived();
        let stale_req = h.last_id();

        h.set_archived("s1", true);
        let archive_rpc = h.last_id();
        assert!(h.is_archived("s1"));
        assert_eq!(h.archived_sessions.len(), 2);

        // Archive RPC settles quickly while the older ArchivedList is still in flight.
        reply(&mut h, archive_rpc, json!({"ok": true}));

        // The older ArchivedList returns only a1 (pre-archive snapshot): s1 must stay archived.
        h.on_inbound(Inbound::Http {
            id: stale_req,
            result: Some(Ok(json!({"sessions": [{"id": "a1", "title": "Old archived", "source": "tui", "started_at": 100, "message_count": 2}]}))),
        });
        assert!(h.is_archived("s1"), "stale ArchivedList must not drop a newly archived chat");
        assert_eq!(h.archived_sessions.len(), 2);
        assert!(h.archived_loading, "follow-up refresh started after stale ArchivedList finished");

        // Follow-up refresh (started after archive settled) confirms both chats and clears keep.
        let fresh_req = h.last_id();
        h.on_inbound(Inbound::Http {
            id: fresh_req,
            result: Some(Ok(json!({"sessions": [
                {"id": "s1", "title": "Active", "source": "tui", "started_at": 500, "message_count": 2},
                {"id": "a1", "title": "Old archived", "source": "tui", "started_at": 100, "message_count": 2}
            ]}))),
        });
        assert_eq!(h.archived_sessions.len(), 2);
        assert!(h.archived_keep.is_empty());

        // Same for restore while a refresh is in flight.
        h.refresh_archived();
        let stale_restore_req = h.last_id();
        h.set_archived("a1", false);
        assert!(!h.is_archived("a1"));
        assert_eq!(h.archived_sessions.len(), 1);

        h.on_inbound(Inbound::Http {
            id: stale_restore_req,
            result: Some(Ok(json!({"sessions": [
                {"id": "s1", "title": "Active", "source": "tui", "started_at": 500, "message_count": 2},
                {"id": "a1", "title": "Old archived", "source": "tui", "started_at": 100, "message_count": 2}
            ]}))),
        });
        assert!(!h.is_archived("a1"), "stale ArchivedList must not flash a restored chat back into Archive");
        assert_eq!(h.archived_sessions.len(), 1);
    }
}
