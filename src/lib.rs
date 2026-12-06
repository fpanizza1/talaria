//! Talaria: a small, fast native client for a remote Hermes Agent (named for Hermes' winged sandals).
//!
//! A sidebar of chats (most recent first, optionally grouped by the channel they came in on) and
//! the chat itself, talking to `hermes serve` / `hermes dashboard` over its `/api/ws` socket.

mod config;
mod demo;
mod hermes;
mod net;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rune::{AppSpec, Cx, El, KeyEvent, PointerPress, ScrollSpec, TextEdit, Tx, col, el, memo, row, text};
use rune_kit::shell::{PaneState, RowStatus, Sidebar, SidebarHeader, SidebarRow, SplitView, Toolbar};
use rune_kit::{Button, ButtonVariant, ControlSize, IconButton, IconButtonVariant, Kit, Markdown, MenuItem, SegmentedControl, TextArea, TextInput, context_menu};

use config::Config;
use hermes::{Conn, Hermes, Item, channel_label};
use net::Net;

/// Sidebar rows are virtualised, so every row (and channel header) shares one height.
const ROW: f32 = 46.0;

pub(crate) struct State {
    h: Hermes,
    cfg: Config,
    sidebar: PaneState,
    composer: TextEdit,
    filter: TextEdit,
    collapsed: HashSet<String>,
    /// How many chats each channel shows when grouped (more with "Show more").
    shown: HashMap<String, usize>,
    /// How many runs each scheduled task's card lists.
    runs_shown: HashMap<String, usize>,
    page: Page,
    form: Form,
    /// The chat a right-click menu is open for, and where.
    menu: Option<(String, PointerPress)>,
    /// The composer's model picker is open.
    pub(crate) model_menu: bool,
    /// The chat being renamed in the sidebar.
    renaming: Option<String>,
    rename: TextEdit,
    cron_form: CronForm,
    /// The scheduled task whose Delete asks to be pressed again.
    confirm_delete: Option<String>,
    /// Narrow windows (phones) show the chat list or a page full screen, not side by side:
    /// whether the list is the one showing.
    pub(crate) list_open: bool,
    /// Whether the last frame was laid out narrow, for `on_key` (which has no window size).
    narrow: std::cell::Cell<bool>,
}

/// Below this window width the sidebar and the page take turns on screen.
const NARROW: f32 = 720.0;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Page {
    Chat,
    Settings,
    Cron,
}

#[derive(Default)]
struct CronForm {
    open: bool,
    name: TextEdit,
    schedule: TextEdit,
    prompt: TextEdit,
    deliver: TextEdit,
    /// `Cron::added` when the form was last cleared.
    seen: u64,
}

struct Form {
    url: TextEdit,
    token: TextEdit,
    username: TextEdit,
    password: TextEdit,
    password_mode: bool,
    access_id: TextEdit,
    access_secret: TextEdit,
}

impl Form {
    fn from(cfg: &Config) -> Form {
        Form {
            url: TextEdit::new(cfg.url.clone()),
            token: TextEdit::new(cfg.token.clone()),
            username: TextEdit::new(cfg.username.clone()),
            password: TextEdit::new(cfg.password.clone()),
            password_mode: cfg.mode == "password",
            access_id: TextEdit::new(cfg.access_id.clone()),
            access_secret: TextEdit::new(cfg.access_secret.clone()),
        }
    }
}

impl State {
    fn connect(&mut self) {
        match self.cfg.target() {
            Some(t) => {
                self.h.conn = Conn::Connecting { attempt: 0, last_error: None };
                self.h.net().connect(t);
            }
            None => {
                self.h.net().stop();
                self.h.conn = Conn::Idle;
                self.page = Page::Settings;
                self.list_open = false;
            }
        }
    }

    fn save_form(&mut self) {
        let f = &self.form;
        self.cfg.url = config::normalize_url(&f.url.text);
        self.cfg.mode = if f.password_mode { "password" } else { "token" }.into();
        self.cfg.token = f.token.text.trim().to_owned();
        self.cfg.username = f.username.text.trim().to_owned();
        self.cfg.password = f.password.text.clone();
        self.cfg.access_id = f.access_id.text.trim().to_owned();
        self.cfg.access_secret = f.access_secret.text.trim().to_owned();
        config::save(&self.cfg);
        self.h.sessions.clear();
        self.h.chats.clear();
        self.h.selected = None;
        self.h.listed_once = false;
        self.h.cron = Default::default();
        self.page = Page::Chat;
        self.list_open = true;
        self.connect();
    }

    fn send(&mut self) {
        let text = std::mem::take(&mut self.composer.text);
        self.composer = TextEdit::new("");
        self.composer.focused = true;
        self.h.send(text);
    }

    fn open(&mut self, id: Option<String>) {
        self.h.select(id);
        self.page = Page::Chat;
        self.list_open = false;
        self.composer.focused = true;
    }

    fn on_inbound(&mut self, ev: net::Inbound) -> bool {
        let changed = self.h.on_inbound(ev);
        self.post_notices();
        if self.h.cron.added != self.cron_form.seen {
            // A task was created: close and clear the form.
            self.cron_form = CronForm { seen: self.h.cron.added, ..Default::default() };
        }
        changed
    }

    /// System notifications for what needs the user, or finished, while they're elsewhere:
    /// only when the window isn't focused. A click opens that chat.
    fn post_notices(&mut self) {
        if self.h.notices.is_empty() {
            return;
        }
        let notices = std::mem::take(&mut self.h.notices);
        if rune_notify::app_focused() {
            return;
        }
        for (chat, title, body) in notices {
            let title = if title.is_empty() { self.h.row(&chat).map(|r| r.display_title().to_owned()).unwrap_or_else(|| "Hermes".into()) } else { title };
            let n = rune_notify::Notification::new(format!("hermes-{chat}"), title).body(body).info("chat", chat);
            // Posting can wait on the system (D-Bus on Linux): keep it off the UI thread.
            std::thread::spawn(move || {
                rune_notify::post(&n);
            });
        }
    }

    fn start_rename(&mut self, id: &str) {
        let title = self.h.row(id).map(|r| r.display_title().to_owned()).unwrap_or_default();
        self.rename = TextEdit::new(title);
        self.rename.anchor = 0; // select it all
        self.rename.focused = true;
        self.renaming = Some(id.to_owned());
        self.menu = None;
    }

    fn open_cron(&mut self) {
        self.page = Page::Cron;
        self.list_open = false;
        self.h.cron_refresh();
    }
}

// ------------------------------------------------------------------------------------ sidebar

/// One line of the (virtualised) chat list.
#[derive(Clone)]
enum Entry {
    Channel { source: String, count: usize, collapsed: bool },
    Chat(usize),
    /// The "In messages" heading above full-text search hits.
    Heading(String),
    Hit(usize),
    /// "Show more" under a channel's first chats: the channel and how many are hidden.
    More { source: String, hidden: usize },
}

/// Chats a channel shows at first when grouped, and how many more each "Show more" adds.
const CHANNEL_FIRST: usize = 5;
const CHANNEL_STEP: usize = 10;

/// A chat with no title and no messages (an abandoned "new chat", or a channel's reset stub):
/// left out of the sidebar, unless it is open or has something in it here.
fn is_empty_chat(s: &State, r: &hermes::SessionRow) -> bool {
    r.message_count == 0
        && r.title.trim().is_empty()
        && s.h.selected.as_deref() != Some(r.id.as_str())
        && s.h.chats.get(&r.id).is_none_or(|c| c.items.is_empty())
}

/// Chats started by a scheduled task: they live on the Scheduled tasks page, not in the sidebar.
fn is_cron(r: &hermes::SessionRow) -> bool {
    r.source.eq_ignore_ascii_case("cron")
}

fn entries(s: &State) -> Vec<Entry> {
    let needle = s.filter.text.trim().to_lowercase();
    let visible: Vec<usize> = (0..s.h.sessions.len())
        .filter(|&i| {
            let r = &s.h.sessions[i];
            !is_cron(r) && !is_empty_chat(s, r) && (needle.is_empty() || r.title.to_lowercase().contains(&needle) || r.preview.to_lowercase().contains(&needle))
        })
        .collect();
    let mut out = if s.cfg.group_by_channel && needle.is_empty() { grouped(s, &visible) } else { visible.iter().copied().map(Entry::Chat).collect() };
    // While filtering, the backend's full-text search adds chats whose messages match.
    if !needle.is_empty() {
        let shown: HashSet<&str> = visible.iter().map(|&i| s.h.sessions[i].id.as_str()).collect();
        let hits: Vec<usize> = (0..s.h.search_hits.len()).filter(|&i| !shown.contains(s.h.search_hits[i].id.as_str())).collect();
        if !hits.is_empty() {
            out.push(Entry::Heading("In messages".into()));
            out.extend(hits.into_iter().map(Entry::Hit));
        } else if s.h.searching {
            out.push(Entry::Heading("Searching messages…".into()));
        }
    }
    out
}

fn grouped(s: &State, visible: &[usize]) -> Vec<Entry> {
    // Channels in order of their most recent chat; chats keep their recency order within one.
    let mut order: Vec<String> = Vec::new();
    for &i in visible {
        let label = channel_label(&s.h.sessions[i].source);
        if !order.contains(&label) {
            order.push(label);
        }
    }
    let mut out = Vec::with_capacity(visible.len() + order.len());
    for label in order {
        let members: Vec<usize> = visible.iter().copied().filter(|&i| channel_label(&s.h.sessions[i].source) == label).collect();
        let collapsed = s.collapsed.contains(&label);
        out.push(Entry::Channel { source: label.clone(), count: members.len(), collapsed });
        if !collapsed {
            let limit = s.shown.get(&label).copied().unwrap_or(CHANNEL_FIRST);
            let hidden = members.len().saturating_sub(limit);
            out.extend(members.into_iter().take(limit).map(Entry::Chat));
            if hidden > 0 {
                out.push(Entry::More { source: label, hidden });
            }
        }
    }
    out
}

fn entry_key(s: &State, e: &Entry) -> String {
    match e {
        Entry::Channel { source, .. } => format!("ch:{source}"),
        Entry::Chat(i) => format!("s:{}", s.h.sessions[*i].id),
        Entry::Heading(t) => format!("h:{t}"),
        Entry::Hit(i) => format!("hit:{}", s.h.search_hits[*i].id),
        Entry::More { source, .. } => format!("more:{source}"),
    }
}

fn entry_row(s: &State, e: &Entry, k: &Kit) -> El {
    match e {
        Entry::Channel { source, count, collapsed } => {
            let label = source.clone();
            col().w_full().h(ROW).justify_end().pb(2.0).child(
                SidebarHeader::new(source.clone())
                    .count(*count)
                    .collapsed(*collapsed)
                    .on_toggle(move |s: &mut State, _| {
                        if !s.collapsed.remove(&label) {
                            s.collapsed.insert(label.clone());
                        }
                    })
                    .build(k),
            )
        }
        Entry::More { source, hidden } => {
            let label = source.clone();
            let more = (*hidden).min(CHANNEL_STEP);
            col().w_full().h(ROW).justify_center().child(
                Button::new(format!("Show {more} more"))
                    .variant(ButtonVariant::GhostMuted)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        *s.shown.entry(label.clone()).or_insert(CHANNEL_FIRST) += CHANNEL_STEP;
                    })
                    .build(k),
            )
        }
        Entry::Heading(t) => {
            col().w_full().h(ROW).justify_end().pb(6.0).px(8.0).child(text(t.clone()).font(k.ty.small_medium).color(k.c.text_faint))
        }
        Entry::Hit(i) => {
            let hit = &s.h.search_hits[*i];
            let title = if hit.title.trim().is_empty() { channel_label(&hit.source) } else { hit.title.clone() };
            let id = hit.id.clone();
            let menu_id = hit.id.clone();
            SidebarRow::new(title)
                .height(ROW)
                .subtitle(hit.snippet.clone())
                .selected(s.h.selected.as_deref() == Some(hit.id.as_str()) && s.page == Page::Chat)
                .on_select(move |s: &mut State, _| s.open(Some(id.clone())))
                .build(k)
                .on_secondary_press(move |s: &mut State, p, _| s.menu = Some((menu_id.clone(), p)))
        }
        Entry::Chat(i) => {
            let r = &s.h.sessions[*i];
            let chat = s.h.chats.get(&r.id);
            let subtitle = if s.cfg.group_by_channel {
                if r.title.trim().is_empty() { String::new() } else { r.preview.clone() }
            } else {
                channel_label(&r.source)
            };
            let (id, rename_id, menu_id) = (r.id.clone(), r.id.clone(), r.id.clone());
            let mut row = SidebarRow::new(r.display_title().to_owned())
                .height(ROW)
                .subtitle(subtitle)
                .selected(s.h.selected.as_deref() == Some(r.id.as_str()) && s.page == Page::Chat)
                .on_select(move |s: &mut State, _| s.open(Some(id.clone())))
                .on_double_click(move |s: &mut State, _| s.start_rename(&rename_id));
            if s.renaming.as_deref() == Some(r.id.as_str()) {
                row = row.renaming(
                    &s.rename,
                    |s: &mut State| &mut s.rename,
                    |s: &mut State, _| {
                        if let Some(id) = s.renaming.take() {
                            let title = s.rename.text.clone();
                            s.h.rename(&id, &title);
                        }
                    },
                    |s: &mut State, _| s.renaming = None,
                );
            }
            if let Some(c) = chat {
                if c.needs_attention() {
                    row = row.status(RowStatus::Attention);
                } else if c.running {
                    row = row.status(RowStatus::Busy);
                } else if c.unread {
                    row = row.status(RowStatus::Unread);
                }
            }
            row.build(k).on_secondary_press(move |s: &mut State, p, _| s.menu = Some((menu_id.clone(), p)))
        }
    }
}

fn sidebar(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let new_chat = SidebarRow::new("New chat")
        .icon(&rune_kit::glyphs::PLUS)
        // (No keyboard shortcut to show on a phone.)
        .detail(if cfg!(target_os = "android") { "" } else { "Ctrl+N" })
        .height(32.0)
        .selected(s.h.selected.is_none() && s.page == Page::Chat)
        .on_select(|s: &mut State, _| s.open(None))
        .build(k)
        .key("new-chat");
    let scheduled = SidebarRow::new("Scheduled tasks")
        .icon(&CLOCK)
        .height(32.0)
        .selected(s.page == Page::Cron)
        .on_select(|s: &mut State, _| s.open_cron())
        .build(k)
        .key("scheduled");
    let filter = TextInput::new(&s.filter)
        .placeholder("Search chats")
        .width(None)
        .leading_icon(&rune_kit::glyphs::SEARCH)
        .clear_button()
        .on_edit(|s: &mut State| &mut s.filter)
        .on_change(|s: &mut State, _| {
            let q = s.filter.text.clone();
            s.h.search(&q);
        })
        .build(k)
        .key("filter");
    let group = SegmentedControl::new(&["Recent", "By channel"], Some(usize::from(s.cfg.group_by_channel)))
        .label("Group chats")
        .width(None)
        .on_pick(|s: &mut State, i, _| {
            s.cfg.group_by_channel = i == 1;
            config::save(&s.cfg);
        })
        .build(k)
        .key("group");

    let (dot, status) = match &s.h.conn {
        Conn::Connected => (c.success.icon, host_of(&s.cfg.url)),
        Conn::Connecting { last_error: Some(e), .. } => (c.warning.icon, format!("Reconnecting… {e}")),
        Conn::Connecting { .. } => (c.warning.icon, "Connecting…".to_owned()),
        Conn::Failed(e) => (c.danger.icon, e.clone()),
        Conn::Idle => (c.text_faint, "Not connected".to_owned()),
    };
    let footer = SidebarRow::new(status)
        .avatar(el().size(8.0, 8.0).radius(4.0).fill(dot))
        .height(32.0)
        .selected(s.page == Page::Settings)
        .on_select(|s: &mut State, _| {
            s.form = Form::from(&s.cfg);
            s.page = Page::Settings;
            s.list_open = false;
        })
        .build(k)
        .key("connection");

    let list = Rc::new(entries(s));
    let mut sb = Sidebar::new()
        .label("Chats")
        .header_gap(6.0)
        .header(new_chat)
        .header(scheduled)
        .header(filter)
        .header(group)
        .row_height(ROW);
    if let Some(t) = &s.h.toast {
        sb = sb.footer(toast(t, k));
    }
    sb = sb.footer(footer);
    if list.is_empty() {
        let note = match (&s.h.conn, s.h.listed_once) {
            (Conn::Connected, true) if s.h.searching => "Searching…",
            (Conn::Connected, true) if !s.filter.text.trim().is_empty() => "No matching chats",
            (Conn::Connected, true) => "No chats yet",
            _ => "",
        };
        sb = sb.child(text(note).font(k.ty.small).color(c.text_faint).px(8.0).py(8.0).key("empty"));
        return sb.build(k);
    }
    let (keys, rows) = (list.clone(), list);
    let kit = k.clone();
    sb.virtual_rows(
        keys.len(),
        move |s: &State, i| Cow::Owned(keys.get(i).map(|e| entry_key(s, e)).unwrap_or_default()),
        move |s: &State, i| rows.get(i).map(|e| entry_row(s, e, &kit)).unwrap_or_else(el),
    )
    .build(k)
}

static CLOCK: rune::Icon = rune::Icon {
    name: "hermes-clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.6" stroke="currentColor" stroke-width="1.2" fill="none"/><path d="M8 5V8L10 9.5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round" fill="none"/>"#,
};

fn toast(t: &hermes::Toast, k: &Kit) -> El {
    let c = &k.c;
    let mut r = row()
        .key("toast")
        .w_full()
        .gap(8.0)
        .center_y()
        .px(10.0)
        .py(6.0)
        .radius(8.0)
        .fill(if t.error { c.danger.bg } else { c.layer_02 })
        .child(text(t.text.clone()).font(k.ty.small).color(if t.error { c.danger.fg } else { c.text_muted }).wrap().shrink().grow(1.0));
    if let Some(id) = t.undo_archive.clone() {
        r = r.child(
            Button::new("Undo")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| s.h.set_archived(&id, false))
                .build(k),
        );
    }
    r.child(
        Button::new("×").variant(ButtonVariant::GhostMuted).control_size(ControlSize::Small).help("Dismiss").on_press(|s: &mut State| s.h.toast = None).build(k),
    )
}

fn host_of(url: &str) -> String {
    url.split("://").nth(1).unwrap_or(url).trim_end_matches('/').to_owned()
}

// ------------------------------------------------------------------------------------ chat

fn item_view(chat_key: &str, i: usize, item: &Item, k: &Kit, dark: bool) -> El {
    let c = &k.c;
    match item {
        Item::User(t) => memo(format!("u/{chat_key}/{i}"), (t.len(), dark), || {
            row().w_full().justify_end().child(
                col()
                    .max_w(560.0)
                    .shrink()
                    .px(14.0)
                    .py(10.0)
                    .radius(14.0)
                    .fill(c.layer_02)
                    .child(text(t.clone()).font(k.ty.body).color(c.text_base).wrap().wrap_anywhere().selectable(true)),
            )
        }),
        Item::Assistant { text: t, streaming: false } => memo(format!("a/{chat_key}/{i}"), (t.len(), dark), || {
            col().w_full().child(Markdown::new(t.clone()).selectable(true).wrap_anywhere(true).build(k))
        }),
        Item::Assistant { text: t, streaming: true } => col().w_full().child(Markdown::new(t.clone()).streaming(true).wrap_anywhere(true).build(k)),
        Item::Tool { name, context, summary, done, .. } => {
            let mark = if *done { el().size(6.0, 6.0).radius(3.0).fill(c.text_faint) } else { rune_kit::Spinner::new().build(k) };
            let mut line = row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(row().size(14.0, 14.0).center().child(mark))
                .child(text(name.clone()).font(k.ty.mono).color(c.text_muted));
            let detail = if !summary.is_empty() { summary } else { context };
            if !detail.is_empty() {
                line = line.child(text(detail.clone()).font(k.ty.small).color(c.text_faint).truncate());
            }
            line
        }
        Item::Notice(t) => row().w_full().center().child(text(t.clone()).font(k.ty.small).color(c.text_faint)),
        Item::Error(t) => col()
            .w_full()
            .px(12.0)
            .py(8.0)
            .radius(8.0)
            .fill(c.danger.bg)
            .border(1.0, c.danger.border)
            .child(text(t.clone()).font(k.ty.ui).color(c.danger.fg).wrap().wrap_anywhere().selectable(true)),
        Item::Approval(a) => {
            let mut card = card(k).child(text("Approval needed").font(k.ty.ui_medium).color(c.text_base));
            if !a.description.is_empty() {
                card = card.child(text(a.description.clone()).font(k.ty.ui).color(c.text_muted).wrap());
            }
            if !a.command.is_empty() {
                card = card.child(
                    col().w_full().px(10.0).py(8.0).radius(6.0).fill(c.layer_02).child(
                        text(a.command.clone()).font(k.ty.mono).color(c.text_base).wrap().selectable(true),
                    ),
                );
            }
            match &a.outcome {
                Some(o) => card.child(text(format!("Answered: {}", choice_label(o))).font(k.ty.small).color(c.text_faint)),
                None => {
                    let key = chat_key.to_owned();
                    let buttons = a.choices.iter().fold(row().gap(8.0).flex_wrap(), |r, choice| {
                        let (key, choice2) = (key.clone(), choice.clone());
                        r.child(
                            Button::new(choice_label(choice))
                                .variant(if choice == "deny" { ButtonVariant::Outline } else if choice == "once" { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                                .on_press(move |s: &mut State| s.h.answer_approval(&key, i, &choice2))
                                .build(k),
                        )
                    });
                    card.child(buttons)
                }
            }
        }
        Item::Clarify(q) => {
            let mut card = card(k).child(text("Hermes has a question").font(k.ty.ui_medium).color(c.text_base));
            for (qi, question) in q.questions.iter().enumerate() {
                card = card.child(text(question.text.clone()).font(k.ty.ui).color(c.text_base).wrap());
                if q.outcome.is_some() {
                    if !question.answer.text.is_empty() {
                        card = card.child(text(question.answer.text.clone()).font(k.ty.ui).color(c.text_muted).wrap());
                    }
                    continue;
                }
                if !question.choices.is_empty() {
                    let key = chat_key.to_owned();
                    card = card.child(question.choices.iter().fold(row().gap(6.0).flex_wrap(), |r, choice| {
                        let (key, choice2) = (key.clone(), choice.clone());
                        r.child(
                            Button::new(choice.clone())
                                .variant(if question.answer.text == *choice { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                                .control_size(ControlSize::Small)
                                .on_press(move |s: &mut State| {
                                    if let Some(qn) = clarify_question(s, &key, i, qi) {
                                        *qn = TextEdit::new(choice2.clone());
                                    }
                                })
                                .build(k),
                        )
                    }));
                }
                let key = chat_key.to_owned();
                card = card.child(
                    TextInput::new(&question.answer)
                        .placeholder("Your answer")
                        .on_edit(move |s: &mut State| {
                            // The item can't disappear while its field is on screen.
                            clarify_question(s, &key, i, qi).expect("clarify field")
                        })
                        .build(k)
                        .key(format!("clarify/{chat_key}/{i}/{qi}")),
                );
            }
            match &q.outcome {
                Some(o) => card.child(text(o.clone()).font(k.ty.small).color(c.text_faint)),
                None => {
                    let (k1, k2) = (chat_key.to_owned(), chat_key.to_owned());
                    card.child(
                        row()
                            .gap(8.0)
                            .child(Button::new("Send answers").variant(ButtonVariant::Contrast).on_press(move |s: &mut State| s.h.answer_clarify(&k1, i, false)).build(k))
                            .child(Button::new("Skip").variant(ButtonVariant::Ghost).on_press(move |s: &mut State| s.h.answer_clarify(&k2, i, true)).build(k)),
                    )
                }
            }
        }
    }
    .key(format!("item/{chat_key}/{i}"))
}

fn clarify_question<'a>(s: &'a mut State, chat: &str, item: usize, q: usize) -> Option<&'a mut TextEdit> {
    match s.h.chats.get_mut(chat)?.items.get_mut(item)? {
        Item::Clarify(c) => c.questions.get_mut(q).map(|q| &mut q.answer),
        _ => None,
    }
}

fn choice_label(choice: &str) -> String {
    match choice {
        "once" => "Allow once".into(),
        "session" => "Allow for this chat".into(),
        "always" => "Always allow".into(),
        "deny" => "Deny".into(),
        other => other.to_owned(),
    }
}

fn card(k: &Kit) -> El {
    col().w_full().gap(10.0).padding(14.0).radius(10.0).fill(k.c.layer_01).border(1.0, k.c.border_base)
}

fn chat_pane(s: &State, k: &Kit, dark: bool, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let key = s.h.selected.clone().unwrap_or_default();
    let chat = s.h.current();

    // Side margin: narrower on a phone, where every point of width counts.
    let side = if s.narrow.get() { 12.0 } else { 24.0 };
    let mut body = col().w_full().max_w(780.0).gap(18.0).px(side).py(20.0);
    match chat {
        Some(chat) if chat.loading && chat.items.is_empty() => {
            body = body.child(row().w_full().center().py(40.0).child(rune_kit::Spinner::new().build(k)));
        }
        Some(chat) if !chat.items.is_empty() => {
            for (i, item) in chat.items.iter().enumerate() {
                body = body.child(item_view(&key, i, item, k, dark));
            }
            if chat.running {
                let label = chat.activity.clone().unwrap_or_else(|| "Working…".into());
                body = body.child(
                    row()
                        .key("activity")
                        .gap(8.0)
                        .center_y()
                        .child(rune_kit::Spinner::new().build(k))
                        .child(text(label).font(k.ty.small).color(c.text_faint)),
                );
            }
        }
        _ => {
            let hint = if s.h.selected.is_none() { "Start a new chat with Hermes" } else { "This chat is empty" };
            body = body.child(col().w_full().items_center().pt(120.0).gap(6.0).child(
                text(hint).font(k.ty.body).color(c.text_muted),
            ));
        }
    }
    let transcript = col()
        .key(format!("transcript/{key}"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .scroll(ScrollSpec { stick_bottom: true })
        .child(body);

    let running = chat.is_some_and(|c| c.running);
    let connected = s.h.conn == Conn::Connected;
    let empty = s.composer.text.trim().is_empty();
    // One round button, as in OpenCode: an arrow that sends, a square that stops a running turn.
    let action = if running {
        IconButton::new(&STOP).variant(IconButtonVariant::Contrast).label("Stop").help("Stop the reply").on_press(|s: &mut State| s.h.stop()).build(k)
    } else if empty || !connected {
        IconButton::new(&ARROW_UP).variant(IconButtonVariant::Neutral).label("Send").build(k)
    } else {
        IconButton::new(&ARROW_UP).variant(IconButtonVariant::Contrast).label("Send").help("Send (Enter)").on_press_tx(|s: &mut State, _| s.send()).build(k)
    };
    let editor = TextArea::new(&s.composer)
        .placeholder(if connected { "Message Hermes" } else { "Waiting for the connection…" })
        .plain()
        .auto_grow(1, 12)
        // A word wider than the box (a URL, a token, a long run typed on a phone keyboard)
        // breaks mid-word instead of running off the edge, as the messages do.
        .wrap_anywhere()
        .width(None)
        .on_edit(|s: &mut State| &mut s.composer)
        .on_submit(|s: &mut State, _| s.send())
        .build(k)
        .key("composer");
    let bar = row().w_full().center_y().gap(8.0).child(model_picker(s, k, layer)).child(el().grow(1.0)).child(action);
    let composer = col()
        .w_full()
        .gap(6.0)
        .px(12.0)
        .pt(10.0)
        .pb(8.0)
        .radius(14.0)
        .fill(c.layer_01)
        .border(1.0, if s.composer.focused { c.text_faint } else { c.border_base })
        // Inset so the text lines up with the model button's label below it.
        .child(col().w_full().pl(2.0).child(editor))
        .child(bar);

    col()
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(transcript)
        .child(row().w_full().justify_center().px(side).pb(16.0).pt(4.0).child(col().w_full().max_w(780.0).child(composer)))
}

/// The composer's model button and its menu: every model of every provider the backend has
/// credentials for, grouped by provider, the chat's current one checked.
fn model_picker(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let c = &k.c;
    let current = s.h.current_model();
    let label = match &current {
        Some((_, m)) => m.clone(),
        None if s.h.models.loading => "Loading models…".into(),
        None => "Model".into(),
    };
    let trigger = Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Small)
        .trailing(rune::icon(&CHEVRON_DOWN, 12.0).color(c.text_faint))
        .expanded(s.model_menu)
        .help("Model for this chat")
        .on_press(|s: &mut State| {
            s.model_menu = !s.model_menu;
            if s.model_menu && (!s.h.models.loaded || s.h.models.error.is_some()) {
                s.h.load_models();
            }
        })
        .build(k);
    let mut menu = rune_kit::Menu::new("model").trigger(trigger).open(s.model_menu).placement(rune_kit::Placement::TopStart).min_width(260.0).max_width(380.0);
    let m = &s.h.models;
    if let Some(e) = &m.error {
        menu = menu.item(MenuItem::new("Couldn't load the models").description(e.clone()).disabled(true)).item(
            MenuItem::new("Try again").on_select(|s: &mut State| {
                s.h.load_models();
            }),
        );
    } else if m.loading || !m.loaded {
        menu = menu.item(MenuItem::new("Loading models…").disabled(true));
    } else if m.providers.is_empty() {
        menu = menu.item(MenuItem::new("No providers are set up on this Hermes").disabled(true));
    }
    for p in &m.providers {
        menu = menu.group_label(if p.name.is_empty() { p.slug.clone() } else { p.name.clone() });
        for model in &p.models {
            let on = current.as_ref().is_some_and(|(cp, cm)| cm == model && (cp.is_empty() || *cp == p.slug));
            let (slug, model) = (p.slug.clone(), model.clone());
            menu = menu.item(MenuItem::new(model.clone()).key(format!("model-{slug}-{model}")).checked(on).on_select(move |s: &mut State| {
                s.model_menu = false;
                s.h.pick_model(&slug, &model);
            }));
        }
    }
    menu.on_close(|s: &mut State| s.model_menu = false).build(k, layer)
}

static ARROW_UP: rune::Icon = rune::Icon {
    name: "talaria-arrow-up",
    view: 16.0,
    body: r#"<path d="M8 13V3.5M3.75 7.5L8 3.25L12.25 7.5" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

static STOP: rune::Icon = rune::Icon {
    name: "talaria-stop",
    view: 16.0,
    body: r#"<rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor"/>"#,
};

static CHEVRON_DOWN: rune::Icon = rune::Icon {
    name: "talaria-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.5 6.5L8 10L11.5 6.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

// ------------------------------------------------------------------------------------ scheduled tasks

/// `2026-12-06T09:00:00+00:00` → `2026-12-06 09:00`.
fn short_time(iso: &str) -> String {
    let t = iso.replace('T', " ");
    t.get(..16).map(str::to_owned).unwrap_or(t)
}

fn cron_page(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let cron = &s.h.cron;
    let mut body = col().w_full().max_w(780.0).gap(12.0).px(24.0).py(20.0);

    let mut head = row().w_full().center_y().gap(8.0).child(
        text("Prompts Hermes runs on a schedule, delivering the reply where you choose.").font(k.ty.small).color(c.text_muted).grow(1.0).shrink().wrap(),
    );
    head = head.child(Button::new("Refresh").variant(ButtonVariant::Ghost).control_size(ControlSize::Small).on_press(|s: &mut State| s.h.cron_refresh()).build(k));
    if !s.cron_form.open {
        head = head.child(
            Button::new("New task")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .on_press(|s: &mut State| {
                    s.cron_form.open = true;
                    s.cron_form.name.focused = true;
                })
                .build(k),
        );
    }
    body = body.child(head.key("cron-head"));
    if s.cron_form.open {
        body = body.child(cron_form(s, k).key("cron-form"));
    }
    if let Some(e) = &cron.error {
        body = body.child(text(e.clone()).font(k.ty.small).color(c.danger.fg).wrap().selectable(true).key("cron-error"));
    }
    if !cron.loaded {
        body = body.child(row().w_full().center().py(40.0).child(rune_kit::Spinner::new().build(k)).key("cron-loading"));
    } else if cron.jobs.is_empty() && cron.error.is_none() {
        body = body.child(col().w_full().items_center().pt(80.0).child(text("No scheduled tasks").font(k.ty.body).color(c.text_muted)).key("cron-empty"));
    }
    // Each task's runs (Hermes titles them "<task name> · <when>"), newest first.
    let runs: Vec<&hermes::SessionRow> = s.h.sessions.iter().filter(|r| is_cron(r)).collect();
    let mut claimed = HashSet::new();
    for job in &cron.jobs {
        let mine: Vec<&hermes::SessionRow> = runs.iter().copied().filter(|r| run_of(r, job)).collect();
        claimed.extend(mine.iter().map(|r| r.id.clone()));
        body = body.child(cron_card(s, job, &mine, k).key(format!("job/{}", job.id)));
    }
    let other: Vec<&hermes::SessionRow> = runs.into_iter().filter(|r| !claimed.contains(&r.id)).collect();
    if !other.is_empty() && cron.loaded {
        let mut c2 = card(k).gap(6.0).child(text("Other runs").font(k.ty.ui_medium).color(c.text_base));
        c2 = c2.child(run_list(s, "other", &other, false, k));
        body = body.child(c2.key("other-runs"));
    }
    col().w_full().h_full().min_h(0.0).items_center().scroll(ScrollSpec { stick_bottom: false }).child(body)
}

/// Whether a scheduled task started this chat: its title is the task's name (then " · <when>").
fn run_of(r: &hermes::SessionRow, job: &hermes::CronJob) -> bool {
    let t = r.title.trim();
    [job.name.trim(), job.id.trim()].into_iter().filter(|n| !n.is_empty()).any(|n| t == n || t.starts_with(&format!("{n} ·")) || t.starts_with(&format!("{n} -")))
}

/// Runs as small buttons that open them, newest first; the first few, then "Show more".
fn run_list(s: &State, key: &str, runs: &[&hermes::SessionRow], strip_name: bool, k: &Kit) -> El {
    const FIRST: usize = 4;
    let limit = s.runs_shown.get(key).copied().unwrap_or(FIRST);
    let mut list = row().w_full().gap(4.0).flex_wrap();
    for r in runs.iter().take(limit) {
        let t = r.display_title();
        let label = if strip_name { t.split_once(" · ").map(|(_, when)| when).unwrap_or(t) } else { t };
        let id = r.id.clone();
        let mut b = Button::new(label.to_owned()).variant(ButtonVariant::Neutral).control_size(ControlSize::Small).help("Open this run");
        if s.h.chats.get(&r.id).is_some_and(|c| c.unread) {
            b = b.trailing(el().size(6.0, 6.0).radius(3.0).fill(k.c.info.icon));
        }
        list = list.child(b.on_press(move |s: &mut State| s.open(Some(id.clone()))).build(k).key(format!("run/{}", r.id)));
    }
    if runs.len() > limit {
        let key = key.to_owned();
        list = list.child(
            Button::new(format!("Show {} more", (runs.len() - limit).min(12)))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| *s.runs_shown.entry(key.clone()).or_insert(FIRST) += 12)
                .build(k),
        );
    }
    list
}

fn cron_card(s: &State, job: &hermes::CronJob, runs: &[&hermes::SessionRow], k: &Kit) -> El {
    let c = &k.c;
    let busy = s.h.cron.busy.contains(&job.id);
    let (badge, badge_fg) = if !job.enabled {
        ("Paused", c.text_faint)
    } else if !job.last_error.is_empty() || matches!(job.last_status.as_str(), "error" | "failed") {
        ("Failing", c.danger.fg)
    } else {
        ("Active", c.success.fg)
    };
    let title = if job.name.trim().is_empty() { job.id.clone() } else { job.name.clone() };
    let mut card = card(k).gap(6.0).child(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(text(title).font(k.ty.ui_medium).color(c.text_base).truncate().shrink())
            .child(text(badge).font(k.ty.small_medium).color(badge_fg)),
    );
    let mut when = vec![job.schedule.clone()];
    if job.enabled && !job.next_run.is_empty() {
        when.push(format!("next {}", short_time(&job.next_run)));
    }
    if !job.last_run.is_empty() {
        when.push(format!("last {}", short_time(&job.last_run)));
    }
    if !job.deliver.is_empty() {
        when.push(format!("to {}", job.deliver));
    }
    card = card.child(text(when.join("  ·  ")).font(k.ty.small).color(c.text_muted).wrap());
    if !job.prompt.is_empty() {
        card = card.child(text(job.prompt.clone()).font(k.ty.ui).color(c.text_base).wrap().max_lines(3));
    }
    if !job.last_error.is_empty() {
        card = card.child(text(job.last_error.clone()).font(k.ty.small).color(c.danger.fg).wrap().max_lines(3).selectable(true));
    }
    let (id1, id2, id3) = (job.id.clone(), job.id.clone(), job.id.clone());
    let enabled = job.enabled;
    let confirming = s.confirm_delete.as_deref() == Some(job.id.as_str());
    let mut actions = row().gap(6.0).pt(4.0).center_y().child(
        Button::new("Run now")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .help("Run it once now, delivering as scheduled")
            .on_press(move |s: &mut State| s.h.cron_run(&id1))
            .build(k),
    );
    actions = actions
        .child(
            Button::new(if enabled { "Pause" } else { "Resume" })
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| s.h.cron_act(if enabled { "pause" } else { "resume" }, &id2))
                .build(k),
        )
        .child(
            Button::new(if confirming { "Delete for good?" } else { "Delete" })
                .variant(if confirming { ButtonVariant::Danger } else { ButtonVariant::GhostMuted })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    if s.confirm_delete.as_deref() == Some(id3.as_str()) {
                        s.confirm_delete = None;
                        s.h.cron_act("remove", &id3);
                    } else {
                        s.confirm_delete = Some(id3.clone());
                    }
                })
                .build(k),
        );
    if busy {
        actions = actions.child(rune_kit::Spinner::new().build(k));
    }
    if !runs.is_empty() {
        card = card.child(text("Runs").font(k.ty.small_medium).color(c.text_muted).pt(4.0)).child(run_list(s, &job.id, runs, true, k));
    }
    card.child(actions)
}

fn cron_form(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let f = &s.cron_form;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small_medium).color(c.text_muted);
    let ready = !f.schedule.text.trim().is_empty() && !f.prompt.text.trim().is_empty() && s.h.conn == Conn::Connected && !s.h.cron.adding;
    let mut form = card(k)
        .gap(6.0)
        .child(text("New scheduled task").font(k.ty.ui_medium).color(c.text_base))
        .child(label("Name"))
        .child(TextInput::new(&f.name).placeholder("Morning briefing").width(None).on_edit(|s: &mut State| &mut s.cron_form.name).build(k).key("cron-name"))
        .child(label("Schedule").pt(4.0))
        .child(
            TextInput::new(&f.schedule)
                .placeholder("every 2h  ·  0 9 * * *  ·  30m")
                .width(None)
                .on_edit(|s: &mut State| &mut s.cron_form.schedule)
                .build(k)
                .key("cron-schedule"),
        )
        .child(label("Prompt").pt(4.0))
        .child(
            TextArea::new(&f.prompt)
                .placeholder("What Hermes should do each time")
                .auto_grow(3, 10)
                .return_inserts_newline(true)
                .width(None)
                .on_edit(|s: &mut State| &mut s.cron_form.prompt)
                .build(k)
                .key("cron-prompt"),
        )
        .child(label("Deliver to").pt(4.0))
        .child(
            TextInput::new(&f.deliver)
                .placeholder("local (keep it here), or telegram, discord, whatsapp…")
                .width(None)
                .on_edit(|s: &mut State| &mut s.cron_form.deliver)
                .build(k)
                .key("cron-deliver"),
        );
    if let Some(e) = &s.h.cron.add_error {
        form = form.child(text(e.clone()).font(k.ty.small).color(c.danger.fg).wrap().selectable(true));
    }
    let create = Button::new(if s.h.cron.adding { "Creating…" } else { "Create" }).variant(ButtonVariant::Contrast).control_size(ControlSize::Small);
    let create = if ready {
        create.on_press(|s: &mut State| {
            let f = &s.cron_form;
            let (n, sc, p, d) = (f.name.text.clone(), f.schedule.text.clone(), f.prompt.text.clone(), f.deliver.text.clone());
            let deliver = if d.trim().is_empty() { "local".to_owned() } else { d };
            s.h.cron_add(&n, &sc, &p, &deliver);
        })
    } else {
        create
    };
    form.child(
        row()
            .gap(8.0)
            .pt(6.0)
            .child(create.build(k))
            .child(Button::new("Cancel").variant(ButtonVariant::Ghost).control_size(ControlSize::Small).on_press(|s: &mut State| s.cron_form = CronForm { seen: s.cron_form.seen, ..Default::default() }).build(k)),
    )
}

// ------------------------------------------------------------------------------------ settings

fn settings_page(s: &State, k: &Kit) -> El {
    let c = &k.c;
    let f = &s.form;
    let label = |t: &str| text(t.to_owned()).font(k.ty.small_medium).color(c.text_muted);
    let mut form = col()
        .w_full()
        .max_w(460.0)
        .gap(8.0)
        .child(text("Connect to Hermes").font(k.ty.body_medium).color(c.text_base))
        .child(
            text("Point this at a running hermes serve or hermes dashboard on another machine.")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap()
                .pb(8.0),
        )
        .child(label("Backend URL"))
        .child(
            TextInput::new(&f.url)
                .label("Backend URL")
                .placeholder("http://homelab.lan:9119")
                .width(None)
                .on_edit(|s: &mut State| &mut s.form.url)
                .on_submit(|s: &mut State, _| s.save_form())
                .build(k)
                .key("url"),
        )
        .child(label("Authentication").pt(8.0))
        .child(
            SegmentedControl::new(&["Session token", "Username & password"], Some(usize::from(f.password_mode)))
                .label("Authentication")
                .width(None)
                .on_pick(|s: &mut State, i, _| s.form.password_mode = i == 1)
                .build(k)
                .key("auth-mode"),
        );
    if f.password_mode {
        form = form
            .child(
                TextInput::new(&f.username)
                    .label("Username")
                    .placeholder("Username")
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.form.username)
                    .build(k)
                    .key("user"),
            )
            .child(
                TextInput::new(&f.password)
                    .label("Password")
                    .placeholder("Password")
                    .secure()
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.form.password)
                    .on_submit(|s: &mut State, _| s.save_form())
                    .build(k)
                    .key("pass"),
            )
            .child(
                text("The backend's built-in username/password sign-in (HERMES_DASHBOARD_BASIC_AUTH_*).")
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .wrap(),
            );
    } else {
        form = form
            .child(
                TextInput::new(&f.token)
                    .label("Session token")
                    .placeholder("Session token")
                    .secure()
                    .width(None)
                    .on_edit(|s: &mut State| &mut s.form.token)
                    .on_submit(|s: &mut State, _| s.save_form())
                    .build(k)
                    .key("token"),
            )
            .child(
                text("The backend's HERMES_DASHBOARD_SESSION_TOKEN.").font(k.ty.small).color(c.text_faint).wrap(),
            );
    }
    form = form
        .child(label("Cloudflare Access (optional)").pt(8.0))
        .child(
            TextInput::new(&f.access_id)
                .label("Access client ID")
                .placeholder("Client ID")
                .width(None)
                .on_edit(|s: &mut State| &mut s.form.access_id)
                .build(k)
                .key("access-id"),
        )
        .child(
            TextInput::new(&f.access_secret)
                .label("Access client secret")
                .placeholder("Client secret")
                .secure()
                .width(None)
                .on_edit(|s: &mut State| &mut s.form.access_secret)
                .on_submit(|s: &mut State, _| s.save_form())
                .build(k)
                .key("access-secret"),
        )
        .child(
            text("For a backend behind Cloudflare Access: a service token (Zero Trust › Access › Service auth) that the application's Service Auth policy allows.")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        );
    let mut buttons = row().gap(8.0).pt(8.0).child(
        Button::new("Connect").variant(ButtonVariant::Contrast).on_press(|s: &mut State| s.save_form()).build(k).key("connect"),
    );
    if s.cfg.target().is_some() {
        buttons = buttons
            .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(|s: &mut State| {
                s.page = Page::Chat;
                s.list_open = true;
            }).build(k).key("cancel"));
    }
    form = form.child(buttons);
    let problem = match &s.h.conn {
        Conn::Failed(e) => Some(e.clone()),
        Conn::Connecting { last_error: Some(e), .. } => Some(e.clone()),
        _ => None,
    };
    if let Some(e) = problem {
        form = form.child(text(e).font(k.ty.small).color(c.danger.fg).wrap().selectable(true).pt(4.0));
    }
    // Scrolls: on a phone the form outgrows the screen, more so above the soft keyboard.
    col()
        .key("settings-body")
        .w_full()
        .h_full()
        .min_h(0.0)
        .items_center()
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().w_full().items_center().padding(24.0).pt(48.0).child(form))
}

// ------------------------------------------------------------------------------------ app

/// Points between the window's edge and the panes.
const FRAME: f32 = 8.0;

/// rune-kit's type is sized for desktop (13 pt UI text), small on a phone held at arm's length,
/// where Android's own UI uses 14 to 16 dp: there it is 1.2 times larger.
///
/// (Not `Cx::zoom`, which would scale the controls too: Rune's Android host hands touches over
/// unzoomed, so taps would land off target by the zoom.)
const TEXT_SCALE: f32 = if cfg!(target_os = "android") { 1.2 } else { 1.0 };

/// The kit, its type scaled by [`TEXT_SCALE`].
fn kit(dark: bool) -> Kit {
    let mut k = Kit::neutral(dark);
    if TEXT_SCALE != 1.0 {
        let t = &mut k.ty;
        for s in [
            &mut t.ui,
            &mut t.ui_medium,
            &mut t.ui_compact,
            &mut t.small,
            &mut t.small_medium,
            &mut t.body,
            &mut t.body_medium,
            &mut t.text_small,
            &mut t.text_small_medium,
            &mut t.text_xsmall,
            &mut t.text_xsmall_medium,
            &mut t.mono,
        ] {
            s.size *= TEXT_SCALE;
            s.line_height *= TEXT_SCALE;
        }
    }
    k
}

/// The system bars and cutouts (`[top, right, bottom, left]`) and the soft keyboard's overlap.
/// All zero on desktop.
fn insets(cx: &Cx<State>) -> ([f32; 4], f32) {
    (cx.safe_area(), cx.keyboard_inset())
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let dark = cx.system_dark();
    let k = kit(dark);
    // Popups (the model picker, the chat menu) mount here, over everything.
    let mut layer = Vec::new();
    let ([top, right, bottom, left], keyboard) = insets(cx);
    let (window_w, window_h) = cx.window_size();
    let narrow = window_w - left - right < NARROW;
    s.narrow.set(narrow);
    if narrow && s.list_open {
        // Phone layout, the chat list: the sidebar, full screen.
        let h = (window_h - top - bottom.max(keyboard) - 2.0 * FRAME).max(0.0);
        let list = col().w_full().h_full().fill(k.c.bg_deep).px(12.0).py(FRAME).child(sidebar(s, &k).w_full().h(h));
        return finish(s, cx, &k, list, layer);
    }
    let main = match s.page {
        Page::Settings => settings_page(s, &k),
        Page::Cron => cron_page(s, &k),
        Page::Chat => chat_pane(s, &k, dark, &mut layer),
    };
    let title = match s.h.selected.as_deref() {
        _ if s.page == Page::Settings => "Connection".to_owned(),
        _ if s.page == Page::Cron => "Scheduled tasks".to_owned(),
        None => "New chat".to_owned(),
        Some(id) => s.h.row(id).map(|r| r.display_title().to_owned()).unwrap_or_else(|| "Chat".into()),
    };
    let mut toolbar = Toolbar::new().title(title);
    if let Some(r) = s.h.selected.as_deref().and_then(|id| s.h.row(id)).filter(|_| s.page == Page::Chat) {
        toolbar = toolbar.trailing(text(channel_label(&r.source)).font(k.ty.small).color(k.c.text_faint).key("channel"));
    }
    if narrow {
        // Phone layout, a page: full screen, with a way back to the chat list (as Back does).
        let back = IconButton::new(&rune_kit::glyphs::CHEVRON_LEFT)
            .label("Chats")
            .help("Back to chats")
            .on_press(|s: &mut State| s.list_open = true)
            .build(&k)
            .key("to-list");
        let page = SplitView::new(main).toolbar(toolbar.leading(back)).frame_inset(FRAME).toolbar_in_panel().build(&k);
        return finish(s, cx, &k, page, layer);
    }
    let body = SplitView::new(main)
        .sidebar(&s.sidebar, |s: &mut State| &mut s.sidebar, {
            // The split view keeps a title-bar strip (TOOLBAR_HEIGHT) atop the sidebar for its
            // toggle button, which this app doesn't show: slide the sidebar up over the strip
            // (hit tests follow the offset) and make it that much taller to keep its footer down.
            const STRIP: f32 = 48.0;
            let (_, window_h) = cx.window_size();
            // (The split view sizes the element it's given to its pane, so the height goes on a child.)
            col().child(sidebar(s, &k).h((window_h - FRAME).max(0.0)).offset(0.0, -STRIP))
        })
        .toolbar(toolbar)
        .titlebar_inset(cx.titlebar_inset())
        .frame_inset(FRAME)
        .toolbar_in_panel()
        .hide_sidebar_toggle()
        .sidebar_padding(12.0, 10.0)
        .reduced_motion(cx.is_reduced_motion())
        .build(&k);
    finish(s, cx, &k, body, layer)
}

/// The view's last layer: the chat menu, and Android's system bars and soft keyboard.
fn finish(s: &State, cx: &mut Cx<State>, k: &Kit, body: El, mut layer: Vec<El>) -> El {
    // The right-click menu on a chat in the sidebar.
    let target = s.menu.as_ref().map(|(id, _)| id.clone()).unwrap_or_default();
    let (rename_id, archive_id) = (target.clone(), target);
    let listed = s.menu.as_ref().is_some_and(|(id, _)| s.h.row(id).is_some());
    let mut menu = context_menu("chat-menu", body, s.menu.as_ref().map(|(_, p)| *p));
    if listed {
        menu = menu.item(MenuItem::new("Rename").on_select(move |s: &mut State| s.start_rename(&rename_id)));
    }
    let body = menu
        .item(MenuItem::new("Archive").on_select(move |s: &mut State| {
            s.menu = None;
            s.h.set_archived(&archive_id, true);
        }))
        .on_close(|s: &mut State| s.menu = None)
        .build(k, &mut layer);
    // Android: keep clear of the status/navigation bars and cutouts, and lift the composer above
    // the soft keyboard (all zero on desktop).
    let ([top, right, bottom, left], keyboard) = insets(cx);
    let bottom = bottom.max(keyboard);
    let body = if top + right + bottom + left > 0.0 {
        // The page gets the height between the bars as a definite size: a percentage height
        // inside the padded frame doesn't reach through the menu's anchor to the page's scroll
        // areas, which then collapse to nothing.
        let (_, h) = cx.window_size();
        let inner = col().w_full().h((h - top - bottom).max(0.0)).child(body.grow(1.0).min_h(0.0));
        col().w_full().h_full().fill(k.c.page).pt(top).pr(right).pb(bottom).pl(left).child(inner)
    } else {
        body
    };
    rune_kit::root(body, layer)
}

fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.is_command('n') {
        s.open(None);
        return true;
    }
    // Narrow layout: Escape (Android's Back) goes from a page back to the chat list; from the
    // list it falls through, and Back leaves the app.
    if s.narrow.get() && !s.list_open && ev.key == rune::Key::Escape && ev.mods == rune::Mods::default() {
        s.list_open = true;
        return true;
    }
    false
}

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// The icon as a file, for Windows toasts (which take a path): written once to the temp folder.
fn icon_file() -> std::path::PathBuf {
    let p = std::env::temp_dir().join("talaria-icon.png");
    if std::fs::metadata(&p).map(|m| m.len() != ICON_PNG.len() as u64).unwrap_or(true) {
        let _ = std::fs::write(&p, ICON_PNG);
    }
    p
}

/// Builds and runs the app: `main` on desktop, `JNI_OnLoad` (via `android_main!`) on Android.
pub fn run() {
    let mut spec = AppSpec::new("Talaria", (1120.0, 740.0), || unreachable!(), view);
    spec.min_size = Some((560.0, 400.0));
    spec.on_key = Some(on_key);
    spec.scenes = demo::SCENES;
    let app = rune::App::new(spec);
    let handle = app.handle();
    let net = Net::start({
        let handle = handle.clone();
        move |ev| handle.update_if(move |s: &mut State, _| s.on_inbound(ev))
    });
    let cfg = config::load();
    // The pixel-art icon: from the executable's resource on Windows (crisp at every size), else the PNG.
    #[cfg(windows)]
    rune::set_app_icon_resource(1);
    #[cfg(not(windows))]
    let _ = rune::set_app_icon(ICON_PNG);
    // Notifications post under this identity (on Windows, a per-user registration of the name).
    let _ = rune_notify::register(&rune_notify::Identity::new("talaria", "Talaria").icon(icon_file()));
    rune_notify::on_click({
        let handle = handle.clone();
        move |click| {
            if let Some(chat) = click.get("chat").map(str::to_owned) {
                handle.update(move |s: &mut State, _| {
                    s.open(Some(chat));
                    rune_notify::bring_to_front();
                });
            }
        }
    });
    app.init(move || {
        let mut composer = TextEdit::new("");
        composer.focused = true;
        let mut s = State {
            h: Hermes::new(net),
            form: Form::from(&cfg),
            cfg,
            sidebar: PaneState::new(290.0).range(200.0, 520.0),
            composer,
            filter: TextEdit::new(""),
            collapsed: HashSet::new(),
            shown: HashMap::new(),
            runs_shown: HashMap::new(),
            page: Page::Chat,
            menu: None,
            renaming: None,
            model_menu: false,
            rename: TextEdit::new(""),
            cron_form: CronForm::default(),
            confirm_delete: None,
            list_open: true,
            narrow: std::cell::Cell::new(false),
        };
        s.h.select(None);
        s
    })
    .on_ready(move |_| handle.update(|s, _| s.connect()))
    .run();
}


// Android: `RuneView` loads libtalaria.so, whose `JNI_OnLoad` starts the app.
rune::android_main!(run);
