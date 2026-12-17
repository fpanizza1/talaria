//! Full-body 48x48 pixel-art animations of the Talaria girl (matching `assets/make_icon.py`),
//! rendered directly into `rune::Pixels` handles with nearest-neighbour sampling so every pixel
//! stays crisp at any scale. A single background ticker updates each handle in place without
//! triggering full view rebuilds, and Rune wakes only windows actually showing a sprite.

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rune::{El, ImageFilter, Pixels, el};

use crate::hermes::{Chat, Item};

pub const SIZE: u32 = 48;
const W: usize = SIZE as usize;
const H: usize = SIZE as usize;

/// The pixel girl's animation states in chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pose {
    /// Pondering with hand on chin + floating `?` (reasoning, planning, memory).
    Thinking,
    /// Sitting at a computer desk typing with scrolling code (terminal, edits, general work).
    Working,
    /// Curled up napping on a pillow with rising `z Z` (waiting for approval or answer).
    Waiting,
    /// Detective stance sweeping a magnifying glass (web search, browsing, file search).
    Searching,
    /// Sitting neatly on a stool reading an open book with page flips (reading files/images).
    Reading,
    /// Perched on top of an expanded details panel with dangling legs swinging playfully.
    Sitting,
}

impl Pose {
    const ALL: [Pose; 6] = [
        Pose::Thinking,
        Pose::Working,
        Pose::Waiting,
        Pose::Searching,
        Pose::Reading,
        Pose::Sitting,
    ];

    fn idx(self) -> usize {
        match self {
            Pose::Thinking => 0,
            Pose::Working => 1,
            Pose::Waiting => 2,
            Pose::Searching => 3,
            Pose::Reading => 4,
            Pose::Sitting => 5,
        }
    }
}

/// Returns an animated nearest-neighbour pixel sprite element for `pose` and theme `dark`.
pub fn sprite(pose: Pose, dark: bool, size: f32) -> El {
    let bank = Bank::get();
    let p = bank.pixels(pose, dark);
    el().size(size, size).pixels(p).image_filter(ImageFilter::Nearest)
}

/// Maps a backend tool name to `(pose, active_verb, past_verb)`.
pub fn classify_tool(name: &str) -> (Pose, &'static str, &'static str) {
    let n = name.to_ascii_lowercase();
    if n.contains("search")
        || n.contains("browser")
        || n.contains("web_")
        || n.contains("web")
        || n.contains("grep")
        || n.contains("glob")
        || n.contains("find")
        || n.contains("fetch")
        || n.contains("crawl")
        || n.contains("lookup")
        || n.contains("arxiv")
    {
        (Pose::Searching, "Searching…", "Searched")
    } else if n.contains("read")
        || n.contains("view")
        || n.contains("vision")
        || n.contains("inspect")
        || n.contains("list_dir")
        || n.contains("pdf")
        || n.contains("cat")
    {
        (Pose::Reading, "Reading…", "Read")
    } else if n.contains("memory")
        || n.contains("todo")
        || n.contains("plan")
        || n.contains("think")
        || n.contains("reason")
        || n.contains("clarify")
        || n.contains("recall")
    {
        (Pose::Thinking, "Thinking…", "Thought")
    } else {
        (Pose::Working, "Working…", "Worked")
    }
}

/// Friendly label and pose for a run of one or more tool calls (active or finished).
pub fn tool_run_summary(tools: &[&Item]) -> (Pose, String) {
    let active = tools.iter().rev().find_map(|t| match t {
        Item::Tool { name, done: false, .. } => Some(name.as_str()),
        _ => None,
    });
    if let Some(name) = active {
        let (pose, verb, _) = classify_tool(name);
        return (pose, verb.to_owned());
    }
    let last_name = tools
        .iter()
        .rev()
        .find_map(|t| match t {
            Item::Tool { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .unwrap_or("");
    let (pose, _, past) = classify_tool(last_name);
    let label = if tools.len() == 1 {
        past.to_owned()
    } else {
        format!("{past} · {} steps", tools.len())
    };
    (pose, label)
}

/// Resolves the friendly pose, short display word, and optional technical status detail
/// for a running chat turn.
pub fn active_status(chat: &Chat) -> (Pose, String, Option<String>) {
    let act = chat.activity.as_deref().map(str::trim).filter(|s| !s.is_empty());

    // Waiting on user input (approval or clarifying question) always shows the sleeping girl.
    if chat.needs_attention() || act.is_some_and(|a| a.starts_with("Waiting")) {
        let waiting_label = act.filter(|a| a.starts_with("Waiting"));
        let label = waiting_label.unwrap_or("Waiting…").to_owned();
        let tech = act
            .filter(|a| !a.starts_with("Waiting") && !matches!(*a, "Thinking…" | "Working…" | "Sending…" | "Uploading…"))
            .map(str::to_owned);
        return (Pose::Waiting, label, tech);
    }

    // If a tool call in the current turn is actively running, match its category.
    if let Some(name) = active_tool_name(chat) {
        let (pose, verb, _) = classify_tool(name);
        let tech = act
            .filter(|a| !matches!(*a, "Thinking…" | "Working…" | "Sending…" | "Uploading…"))
            .map(str::to_owned);
        return (pose, verb.to_owned(), tech);
    }

    match act {
        None | Some("Thinking…") => (Pose::Thinking, "Thinking…".into(), None),
        Some("Working…") => (Pose::Working, "Working…".into(), None),
        Some("Sending…") => (Pose::Working, "Sending…".into(), None),
        Some("Uploading…") => (Pose::Working, "Uploading…".into(), None),
        Some(other) => {
            let low = other.to_ascii_lowercase();
            let (pose, label) = if low.contains("wait") {
                (Pose::Waiting, "Waiting…")
            } else if low.contains("search") || low.contains("brows") || low.contains("fetch") {
                (Pose::Searching, "Searching…")
            } else if low.contains("read") || low.contains("inspect") {
                (Pose::Reading, "Reading…")
            } else if low.contains("think") || low.contains("summar") || low.contains("plan") {
                (Pose::Thinking, "Thinking…")
            } else {
                (Pose::Working, "Working…")
            };
            (pose, label.into(), Some(other.to_owned()))
        }
    }
}

/// The name of the currently running tool in the latest turn, if any.
fn active_tool_name(chat: &Chat) -> Option<&str> {
    let start = chat
        .items
        .iter()
        .rposition(|i| i.is_turn())
        .map_or(0, |u| u + 1);
    chat.items[start..].iter().rev().find_map(|i| match i {
        Item::Tool { name, done: false, .. } => Some(name.as_str()),
        _ => None,
    })
}

// ── Pixel Buffer Bank + Background Animator ─────────────────────────────────

struct Bank {
    light: Vec<Pixels>,
    dark: Vec<Pixels>,
}

static BANK: OnceLock<Bank> = OnceLock::new();

impl Bank {
    fn get() -> &'static Bank {
        BANK.get_or_init(|| {
            let mut light = Vec::with_capacity(Pose::ALL.len());
            let mut dark = Vec::with_capacity(Pose::ALL.len());
            let mut specs = Vec::with_capacity(Pose::ALL.len() * 2);

            for pose in Pose::ALL {
                let (grids, delay_ms) = build_pose_grids(pose);
                let light_frames: Vec<Arc<[u8]>> = grids
                    .iter()
                    .map(|g| grid_to_rgba(g, &PALETTE_LIGHT))
                    .collect();
                let dark_frames: Vec<Arc<[u8]>> = grids
                    .iter()
                    .map(|g| grid_to_rgba(&add_dark_rim(g), &PALETTE_DARK))
                    .collect();

                let lp = Pixels::new();
                lp.set_shared(SIZE, SIZE, light_frames[0].clone());
                let dp = Pixels::new();
                dp.set_shared(SIZE, SIZE, dark_frames[0].clone());

                specs.push((lp.clone(), light_frames, delay_ms));
                specs.push((dp.clone(), dark_frames, delay_ms));

                light.push(lp);
                dark.push(dp);
            }

            // Advance each sprite handle smoothly on its own frame cadence.
            // Under unit tests, frame 0 is already loaded; in live runs a single daemon
            // thread drives all sprites without ever rebuilding the UI tree.
            #[cfg(not(test))]
            std::thread::Builder::new()
                .name("talaria-mascot".into())
                .spawn(move || {
                    let start = Instant::now();
                    let mut last_idx = vec![0usize; specs.len()];
                    loop {
                        std::thread::sleep(Duration::from_millis(50));
                        let elapsed = start.elapsed().as_millis() as u64;
                        for (i, (pixels, frames, delay)) in specs.iter().enumerate() {
                            if frames.len() <= 1 {
                                continue;
                            }
                            let idx = ((elapsed / *delay) as usize) % frames.len();
                            if idx != last_idx[i] {
                                last_idx[i] = idx;
                                pixels.set_shared(SIZE, SIZE, frames[idx].clone());
                            }
                        }
                    }
                })
                .ok();
            #[cfg(test)]
            let _ = (&specs, Instant::now(), Duration::from_millis(0));

            Bank { light, dark }
        })
    }

    fn pixels(&self, pose: Pose, dark: bool) -> &Pixels {
        let list = if dark { &self.dark } else { &self.light };
        &list[pose.idx()]
    }
}

// ── Palette Indices & Theme Colours ─────────────────────────────────────────

const CLEAR: u8 = 0;
const PAPER: u8 = 1;
const INK: u8 = 2;
const GREY: u8 = 3;
const SOFT: u8 = 4;
const RIM: u8 = 5;
const FX_HI: u8 = 6;
const FX_MID: u8 = 7;
const FX_LO: u8 = 8;
const SHADOW: u8 = 9;

const PALETTE_LIGHT: [[u8; 4]; 10] = [
    [0, 0, 0, 0],         // CLEAR
    [246, 244, 238, 255], // PAPER (#F6F4EE)
    [22, 20, 28, 255],    // INK (#16141C)
    [150, 148, 144, 255], // GREY (#969490)
    [214, 211, 203, 255], // SOFT (#D6D3CB)
    [0, 0, 0, 0],         // RIM (unused in light)
    [22, 20, 28, 255],    // FX_HI
    [150, 148, 144, 255], // FX_MID
    [208, 205, 198, 255], // FX_LO
    [218, 215, 208, 255], // SHADOW
];

const PALETTE_DARK: [[u8; 4]; 10] = [
    [0, 0, 0, 0],         // CLEAR
    [246, 244, 238, 255], // PAPER
    [22, 20, 28, 255],    // INK
    [150, 148, 144, 255], // GREY
    [214, 211, 203, 255], // SOFT
    [136, 134, 144, 255], // RIM (#888690)
    [246, 244, 238, 255], // FX_HI (crisp off-white on dark)
    [160, 158, 166, 255], // FX_MID
    [86, 84, 96, 255],    // FX_LO
    [10, 10, 13, 255],    // SHADOW
];

type Grid = [[u8; W]; H];

fn new_grid() -> Grid {
    [[CLEAR; W]; H]
}

fn px(g: &mut Grid, x: i32, y: i32, c: u8) {
    if x >= 0 && (x as usize) < W && y >= 0 && (y as usize) < H {
        g[y as usize][x as usize] = c;
    }
}

fn get_px(g: &Grid, x: i32, y: i32) -> u8 {
    if x >= 0 && (x as usize) < W && y >= 0 && (y as usize) < H {
        g[y as usize][x as usize]
    } else {
        CLEAR
    }
}

fn span(g: &mut Grid, y: i32, x0: i32, x1: i32, c: u8) {
    for x in x0..=x1 {
        px(g, x, y, c);
    }
}

fn rect(g: &mut Grid, x0: i32, y0: i32, x1: i32, y1: i32, c: u8) {
    for y in y0..=y1 {
        for x in x0..=x1 {
            px(g, x, y, c);
        }
    }
}

fn dots(g: &mut Grid, pts: &[(i32, i32)], c: u8, ox: i32, oy: i32) {
    for &(x, y) in pts {
        px(g, x + ox, y + oy, c);
    }
}

fn pattern(g: &mut Grid, ox: i32, oy: i32, lines: &[&str]) {
    for (r, row) in lines.iter().enumerate() {
        for (col, ch) in row.bytes().enumerate() {
            let c = match ch {
                b'#' => INK,
                b'.' => PAPER,
                b'+' => GREY,
                b'~' => SOFT,
                _ => continue,
            };
            px(g, ox + col as i32, oy + r as i32, c);
        }
    }
}

fn pattern_color(g: &mut Grid, ox: i32, oy: i32, lines: &[&str], color: u8) {
    for (r, row) in lines.iter().enumerate() {
        for (col, ch) in row.bytes().enumerate() {
            if ch == b'#' {
                px(g, ox + col as i32, oy + r as i32, color);
            }
        }
    }
}

fn add_dark_rim(src: &Grid) -> Grid {
    let mut out = *src;
    for y in 0..H as i32 {
        for x in 0..W as i32 {
            if src[y as usize][x as usize] != CLEAR {
                continue;
            }
            if get_px(src, x - 1, y) == INK
                || get_px(src, x + 1, y) == INK
                || get_px(src, x, y - 1) == INK
                || get_px(src, x, y + 1) == INK
            {
                out[y as usize][x as usize] = RIM;
            }
        }
    }
    out
}

fn grid_to_rgba(g: &Grid, pal: &[[u8; 4]; 10]) -> Arc<[u8]> {
    let mut buf = vec![0u8; W * H * 4];
    for y in 0..H {
        for x in 0..W {
            let rgba = pal[g[y][x] as usize];
            let i = (y * W + x) * 4;
            buf[i..i + 4].copy_from_slice(&rgba);
        }
    }
    Arc::from(buf)
}

// ── Shared Chibi Girl Head & Pixel Glyphs ───────────────────────────────────

#[derive(Clone, Copy)]
enum Eyes {
    Left,
    Right,
    UpRight,
    UpLeft,
    DownLeft,
    DownCenter,
    DownRight,
    Blink,
    Closed,
}

#[derive(Clone, Copy)]
enum Mouth {
    Neutral,
    Think,
    Sleep,
    Curious,
}

#[derive(Clone, Copy)]
enum Brows {
    None,
    Ponder,
}

fn draw_head(g: &mut Grid, ox: i32, oy: i32, eyes: Eyes, mouth: Mouth, brows: Brows, facing_right: bool) {
    if facing_right {
        span(g, oy, ox + 6, ox + 13, INK);
        span(g, oy + 1, ox + 4, ox + 15, INK);
        span(g, oy + 2, ox + 3, ox + 16, INK);
        span(g, oy + 3, ox + 2, ox + 17, INK);
        for y in 4..=16 {
            span(g, oy + y, ox + 1, ox + 18, INK);
        }
        span(g, oy + 17, ox, ox + 6, INK);
        span(g, oy + 17, ox + 15, ox + 19, INK);
        span(g, oy + 18, ox, ox + 4, INK);
        span(g, oy + 18, ox + 17, ox + 19, INK);

        dots(
            g,
            &[
                (3, 5), (4, 4), (5, 3), (6, 3), (7, 2), (8, 2), (9, 2), (10, 2), (11, 2),
                (12, 2), (13, 3), (14, 3), (15, 4), (16, 5),
            ],
            PAPER,
            ox,
            oy,
        );
        dots(g, &[(13, 4), (14, 5), (15, 6)], GREY, ox, oy);

        for y in 9..=13 {
            span(g, oy + y, ox + 6, ox + 17, PAPER);
        }
        span(g, oy + 14, ox + 7, ox + 16, PAPER);
        span(g, oy + 15, ox + 8, ox + 16, PAPER);
        span(g, oy + 16, ox + 9, ox + 15, PAPER);
        span(g, oy + 17, ox + 10, ox + 14, PAPER);

        dots(g, &[(7, 9), (10, 9), (14, 9), (17, 9)], INK, ox, oy);
        dots(g, &[(6, 10), (6, 11), (7, 14), (8, 15)], GREY, ox, oy);

        match eyes {
            Eyes::Blink => {
                span(g, oy + 12, ox + 8, ox + 10, INK);
                span(g, oy + 12, ox + 14, ox + 16, INK);
            }
            Eyes::DownRight => {
                span(g, oy + 11, ox + 8, ox + 10, INK);
                span(g, oy + 11, ox + 14, ox + 16, INK);
                span(g, oy + 12, ox + 9, ox + 10, INK);
                span(g, oy + 12, ox + 15, ox + 16, INK);
                span(g, oy + 13, ox + 9, ox + 10, INK);
                span(g, oy + 13, ox + 15, ox + 16, INK);
                dots(g, &[(8, 12), (14, 12)], GREY, ox, oy);
            }
            _ => {
                span(g, oy + 11, ox + 8, ox + 10, INK);
                span(g, oy + 11, ox + 14, ox + 16, INK);
                span(g, oy + 12, ox + 9, ox + 10, INK);
                span(g, oy + 12, ox + 15, ox + 16, INK);
                dots(g, &[(8, 12), (14, 12)], GREY, ox, oy);
            }
        }
        dots(g, &[(12, 15), (13, 15)], INK, ox, oy);
        return;
    }

    // Front-facing iconic Talaria bob silhouette
    span(g, oy, ox + 6, ox + 13, INK);
    span(g, oy + 1, ox + 4, ox + 15, INK);
    span(g, oy + 2, ox + 3, ox + 16, INK);
    span(g, oy + 3, ox + 2, ox + 17, INK);
    for y in 4..=16 {
        span(g, oy + y, ox + 1, ox + 18, INK);
    }
    span(g, oy + 17, ox, ox + 5, INK);
    span(g, oy + 17, ox + 14, ox + 19, INK);
    span(g, oy + 18, ox, ox + 3, INK);
    span(g, oy + 18, ox + 16, ox + 19, INK);

    dots(
        g,
        &[
            (3, 5), (4, 4), (5, 3), (6, 3), (7, 2), (8, 2), (9, 2), (10, 2), (11, 2),
            (12, 2), (13, 3), (14, 3), (15, 4), (16, 5),
        ],
        PAPER,
        ox,
        oy,
    );
    dots(g, &[(14, 5), (15, 6), (16, 7)], GREY, ox, oy);

    for y in 9..=13 {
        span(g, oy + y, ox + 4, ox + 15, PAPER);
    }
    span(g, oy + 14, ox + 5, ox + 14, PAPER);
    span(g, oy + 15, ox + 6, ox + 13, PAPER);
    span(g, oy + 16, ox + 7, ox + 12, PAPER);
    span(g, oy + 17, ox + 8, ox + 11, PAPER);

    dots(g, &[(5, 9), (8, 9), (11, 9), (14, 9)], INK, ox, oy);
    dots(g, &[(15, 10), (15, 11), (14, 14), (13, 15)], GREY, ox, oy);

    if matches!(brows, Brows::Ponder) {
        span(g, oy + 10, ox + 5, ox + 7, GREY);
        dots(g, &[(12, 10), (13, 9), (14, 10)], GREY, ox, oy);
    }

    match eyes {
        Eyes::Left | Eyes::DownLeft => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            span(g, oy + 12, ox + 5, ox + 6, INK);
            span(g, oy + 12, ox + 12, ox + 13, INK);
            span(g, oy + 13, ox + 5, ox + 6, INK);
            span(g, oy + 13, ox + 12, ox + 13, INK);
            dots(g, &[(7, 12), (14, 12)], GREY, ox, oy);
        }
        Eyes::Right | Eyes::DownRight => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            span(g, oy + 12, ox + 6, ox + 7, INK);
            span(g, oy + 12, ox + 13, ox + 14, INK);
            span(g, oy + 13, ox + 6, ox + 7, INK);
            span(g, oy + 13, ox + 13, ox + 14, INK);
            dots(g, &[(5, 12), (12, 12)], GREY, ox, oy);
        }
        Eyes::DownCenter => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            dots(g, &[(6, 12), (13, 12), (6, 13), (13, 13)], INK, ox, oy);
            dots(g, &[(5, 12), (7, 12), (12, 12), (14, 12)], GREY, ox, oy);
        }
        Eyes::UpRight => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            span(g, oy + 12, ox + 6, ox + 7, INK);
            span(g, oy + 12, ox + 13, ox + 14, INK);
            dots(g, &[(6, 13), (13, 13)], GREY, ox, oy);
        }
        Eyes::UpLeft => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            span(g, oy + 12, ox + 5, ox + 6, INK);
            span(g, oy + 12, ox + 12, ox + 13, INK);
            dots(g, &[(5, 13), (12, 13)], GREY, ox, oy);
        }
        Eyes::Blink => {
            span(g, oy + 12, ox + 5, ox + 7, INK);
            span(g, oy + 12, ox + 12, ox + 14, INK);
        }
        Eyes::Closed => {
            span(g, oy + 12, ox + 5, ox + 7, INK);
            span(g, oy + 12, ox + 12, ox + 14, INK);
            dots(g, &[(5, 14), (6, 14), (13, 14), (14, 14)], SOFT, ox, oy);
        }
    }

    match mouth {
        Mouth::Neutral => dots(g, &[(9, 15), (10, 15)], INK, ox, oy),
        Mouth::Think => dots(g, &[(9, 15), (10, 15), (11, 15)], INK, ox, oy),
        Mouth::Sleep => dots(g, &[(9, 15), (10, 15)], GREY, ox, oy),
        Mouth::Curious => {
            px(g, ox + 9, oy + 15, INK);
            px(g, ox + 10, oy + 15, GREY);
        }
    }
}

fn draw_question_mark(g: &mut Grid, x: i32, y: i32, c: u8) {
    pattern_color(g, x, y, &[" ## ", "#  #", "  # ", " #  ", "    ", " #  "], c);
}

fn draw_small_z(g: &mut Grid, x: i32, y: i32, c: u8) {
    pattern_color(g, x, y, &["###", "  #", " # ", "#  ", "###"], c);
}

fn draw_big_z(g: &mut Grid, x: i32, y: i32, c: u8) {
    pattern_color(g, x, y, &["#####", "   # ", "  #  ", " #   ", "#####"], c);
}

fn draw_shadow(g: &mut Grid, x0: i32, x1: i32, y: i32) {
    span(g, y, x0 + 1, x1 - 1, SHADOW);
    span(g, y + 1, x0, x1, SHADOW);
}

// ── Pose Frame Builders ─────────────────────────────────────────────────────

fn build_pose_grids(pose: Pose) -> (Vec<Grid>, u64) {
    match pose {
        Pose::Thinking => (thinking_frames(), 220),
        Pose::Working => (working_frames(), 150),
        Pose::Waiting => (waiting_frames(), 270),
        Pose::Searching => (searching_frames(), 190),
        Pose::Reading => (reading_frames(), 220),
        Pose::Sitting => (sitting_frames(), 200),
    }
}

fn thinking_frames() -> Vec<Grid> {
    (0..8)
        .map(|f| {
            let mut g = new_grid();
            let ox = 11;
            let bob = if f == 2 || f == 3 { 1 } else { 0 };
            let oy = 4 + bob;
            let foot_tap = f == 3 || f == 4;
            let eyes = match f {
                4 | 5 => Eyes::UpLeft,
                6 => Eyes::Blink,
                _ => Eyes::UpRight,
            };

            draw_shadow(&mut g, 14, 28, 40);

            pattern(
                &mut g,
                15,
                34,
                &[" #..# ", " #..# ", " #..# ", " #..# ", "##### ", "##### "],
            );
            if foot_tap {
                pattern(
                    &mut g,
                    21,
                    34,
                    &[" #..# ", " #..# ", " #..# ", " #..##", " #####", " #### "],
                );
            } else {
                pattern(
                    &mut g,
                    21,
                    34,
                    &[" #..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"],
                );
            }

            pattern(
                &mut g,
                14,
                22 + bob,
                &[
                    "    ######    ",
                    "   ########   ",
                    "  ##########  ",
                    "  ##########  ",
                    "  ##++++++##  ",
                    "  ##########  ",
                    " ############ ",
                    " ############ ",
                    "####+####+####",
                    "####+####+####",
                    "##############",
                    "##############",
                ],
            );
            pattern(&mut g, 18, 21 + bob, &[" #..# ", "  ##  "]);
            draw_head(&mut g, ox, oy, eyes, Mouth::Think, Brows::Ponder, false);

            pattern(&mut g, 23, 25 + bob, &["###", "#.#", "###"]);
            let hy = oy + 16 + if f == 2 { -1 } else { 0 };
            pattern(&mut g, 18, hy + 4, &[" ### ", "###+ ", "###+ ", "#### "]);
            pattern(
                &mut g,
                17,
                hy,
                &["     ###", " ## #..#", "#..##..#", " #...## ", "  ####  "],
            );

            match f {
                0 => rect(&mut g, 34, 15, 35, 16, FX_MID),
                1 => {
                    rect(&mut g, 34, 15, 35, 16, FX_MID);
                    rect(&mut g, 36, 12, 37, 13, FX_HI);
                }
                2 => {
                    rect(&mut g, 34, 15, 35, 16, FX_LO);
                    rect(&mut g, 36, 12, 37, 13, FX_MID);
                    draw_question_mark(&mut g, 37, 5, FX_HI);
                }
                3 | 4 => {
                    rect(&mut g, 34, 15, 35, 16, FX_MID);
                    draw_question_mark(&mut g, 37, 4, FX_HI);
                }
                5 => {
                    draw_question_mark(&mut g, 37, 4, FX_HI);
                    px(&mut g, 36, 12, FX_LO);
                }
                6 => draw_question_mark(&mut g, 37, 5, FX_MID),
                _ => draw_question_mark(&mut g, 37, 5, FX_LO),
            }
            g
        })
        .collect()
}

fn working_frames() -> Vec<Grid> {
    const LENS: [i32; 8] = [5, 7, 4, 6, 3, 7, 5, 4];
    (0..6)
        .map(|f| {
            let mut g = new_grid();
            let eyes = if f == 4 {
                Eyes::Blink
            } else if f % 2 == 0 {
                Eyes::Right
            } else {
                Eyes::DownRight
            };
            let foot_swing = if f == 1 || f == 2 { 1 } else { 0 };

            draw_shadow(&mut g, 5, 43, 42);

            pattern(
                &mut g,
                4,
                23,
                &[
                    "###           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "#+#           ",
                    "##############",
                    " #++++++++++# ",
                    "  ###    ###  ",
                    "  #+#    #+#  ",
                    "  #+#    #+#  ",
                    "  #+#    #+#  ",
                    "  #+#    #+#  ",
                    "  #+#    #+#  ",
                    "  #+#    #+#  ",
                    "  ###    ###  ",
                ],
            );

            pattern(
                &mut g,
                8,
                24,
                &[
                    "  ####..##  ",
                    " ########## ",
                    " ########## ",
                    " ###########",
                    " ###########",
                    "############",
                    "############",
                    "####+###+###",
                    "############",
                ],
            );

            pattern(
                &mut g,
                15,
                33,
                &["##..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"],
            );
            pattern(
                &mut g,
                19 + foot_swing,
                34,
                &[" #..# ", " #..# ", " #..# ", " #####", " #####"],
            );

            pattern(
                &mut g,
                21,
                30,
                &[
                    "########################",
                    "#++++++++++++++++++++++#",
                    "########################",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                    "  ##                ##  ",
                ],
            );

            pattern(
                &mut g,
                31,
                14,
                &[
                    "  ########### ",
                    " ##.........##",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #...........#",
                    " #############",
                    "    #######   ",
                    "   #########  ",
                    "  ########### ",
                ],
            );
            rect(&mut g, 33, 16, 42, 24, PAPER);
            span(&mut g, 25, 33, 42, SOFT);
            for row in 0..4i32 {
                let sy = 17 + row * 2;
                let len = LENS[(row as usize + f) % LENS.len()];
                span(&mut g, sy, 34, (34 + len - 1).min(41), if row == 3 { INK } else { GREY });
            }
            if f % 2 == 0 {
                px(&mut g, 41, 23, INK);
            }

            pattern(&mut g, 22, 28, &[" ######### ", "#.+.+.+.+.#", "###########"]);
            draw_head(&mut g, 4, 6, eyes, Mouth::Neutral, Brows::None, true);

            let left_up = f % 2 == 0;
            let r_hand_y = if left_up { 27 } else { 25 };
            pattern(&mut g, 17, 25, &["#####      ", "#######    ", "  ######   "]);
            pattern(&mut g, 25, r_hand_y, &["####", "#..#", "####"]);

            let l_hand_y = if left_up { 25 } else { 27 };
            pattern(&mut g, 14, 26, &["####      ", "########  ", "   #####  "]);
            pattern(&mut g, 20, l_hand_y, &["####", "#..#", "####"]);

            if left_up {
                dots(&mut g, &[(26, 24), (28, 23)], FX_MID, 0, 0);
            } else {
                dots(&mut g, &[(21, 23), (23, 24)], FX_MID, 0, 0);
            }
            g
        })
        .collect()
}

fn waiting_frames() -> Vec<Grid> {
    (0..8)
        .map(|f| {
            let mut g = new_grid();
            let breath = if (2..=5).contains(&f) { -1 } else { 0 };

            draw_shadow(&mut g, 5, 42, 39);

            pattern(
                &mut g,
                4,
                31,
                &[
                    "   ############   ",
                    " ##............## ",
                    "#................#",
                    "#..............~~#",
                    "#..~~~........~~~#",
                    "#................#",
                    " ##~~~~~~~~~~~~## ",
                    "   ############   ",
                ],
            );

            pattern(
                &mut g,
                20,
                26 + breath,
                &[
                    "   #########      ",
                    "  ###########     ",
                    " ##############   ",
                    " ####+++++++####  ",
                    " ###+++++++++#### ",
                    " ###+#######+#### ",
                    " ################ ",
                    "  ##############  ",
                    "   ############   ",
                ],
            );

            pattern(
                &mut g,
                32,
                32,
                &[
                    "    ###   ",
                    "  ##..##  ",
                    " #.....#  ",
                    "##..####  ",
                    "#.####### ",
                    " ######## ",
                    "  ######  ",
                ],
            );
            pattern(&mut g, 35, 36, &["##### ", "##### "]);
            px(&mut g, 36, 35, PAPER);

            draw_head(&mut g, 6, 17 + breath, Eyes::Closed, Mouth::Sleep, Brows::None, false);
            pattern(&mut g, 19, 30 + breath, &[" #### ", "#....#", "#..+.#", " #### "]);

            match f {
                0 => draw_small_z(&mut g, 28, 18, FX_MID),
                1 => draw_small_z(&mut g, 30, 15, FX_HI),
                2 => draw_small_z(&mut g, 32, 12, FX_HI),
                3 => {
                    draw_big_z(&mut g, 33, 8, FX_HI);
                    draw_small_z(&mut g, 28, 19, FX_LO);
                }
                4 => {
                    draw_big_z(&mut g, 35, 5, FX_HI);
                    draw_small_z(&mut g, 30, 16, FX_MID);
                }
                5 => {
                    draw_big_z(&mut g, 36, 4, FX_MID);
                    draw_small_z(&mut g, 32, 13, FX_HI);
                }
                6 => {
                    draw_big_z(&mut g, 37, 3, FX_LO);
                    draw_small_z(&mut g, 33, 10, FX_MID);
                }
                _ => draw_small_z(&mut g, 34, 9, FX_LO),
            }
            g
        })
        .collect()
}

fn searching_frames() -> Vec<Grid> {
    const SWEEP: [i32; 8] = [-1, 0, 1, 2, 2, 1, 0, -1];
    const LENS: [&str; 11] = [
        "   #####   ",
        "  ##~~~##  ",
        " ##~~~~~## ",
        "##~~~~~~~##",
        "##~~~~~~~##",
        "##~~~~~~~##",
        "##~~~~~~~##",
        "##~~~~~~~##",
        " ##~~~~~## ",
        "  ##~~~##  ",
        "   #####   ",
    ];
    (0..8)
        .map(|f| {
            let mut g = new_grid();
            let dx = SWEEP[f];
            let step_l = if f == 1 || f == 2 { -1 } else { 0 };
            let step_r = if f == 5 || f == 6 { -1 } else { 0 };
            let eyes = if dx <= 0 { Eyes::Left } else { Eyes::Right };
            let mouth = if f == 3 || f == 4 { Mouth::Curious } else { Mouth::Neutral };

            draw_shadow(&mut g, 13, 30, 40);

            pattern(
                &mut g,
                14,
                34 + step_l,
                &[" #..# ", " #..# ", " #..# ", " #..# ", "##### ", "##### "],
            );
            pattern(
                &mut g,
                21,
                34 + step_r,
                &[" #..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"],
            );

            pattern(
                &mut g,
                14,
                22,
                &[
                    "   ###..###   ",
                    "  ####..####  ",
                    "  ##########  ",
                    "  ##########  ",
                    " ############ ",
                    " ############ ",
                    " ############ ",
                    "####+####+####",
                    "####+####+####",
                    "##############",
                    "##############",
                ],
            );
            pattern(&mut g, 12, 24, &[" ###", "### ", "##  ", "#.# ", "### "]);
            draw_head(&mut g, 11, 4, eyes, mouth, Brows::None, false);

            let mx = 22 + dx;
            let my = 11;
            pattern(&mut g, 25, 23, &["###    ", " ##### ", "  #####", "    ###"]);
            pattern(&mut g, mx + 8, my + 8, &["##    ", "###   ", " ###  ", "  ### ", "   ###"]);
            dots(&mut g, &[(mx + 9, my + 9), (mx + 10, my + 10), (mx + 11, my + 11)], GREY, 0, 0);
            pattern(&mut g, mx + 8, my + 10, &[" ### ", "#...#", "#..+#", " ### "]);
            pattern(&mut g, mx, my, &LENS);

            let px_off = if dx <= 0 { 0 } else { 1 };
            span(&mut g, my + 3, mx + 3, mx + 7, INK);
            rect(&mut g, mx + 3 + px_off, my + 4, mx + 6 + px_off, my + 6, INK);
            px(&mut g, mx + 4 + px_off, my + 4, PAPER);
            span(&mut g, my + 6, mx + 4 + px_off, mx + 5 + px_off, GREY);

            let glint = if f % 4 < 2 { 0 } else { 1 };
            dots(&mut g, &[(mx + 3 + glint, my + 2), (mx + 2 + glint, my + 3)], PAPER, 0, 0);

            if f == 3 || f == 4 {
                let sx = mx + 12;
                let sy = my + 1;
                dots(&mut g, &[(sx, sy - 1), (sx, sy + 1), (sx - 1, sy), (sx + 1, sy)], FX_MID, 0, 0);
                px(&mut g, sx, sy, FX_HI);
            }
            g
        })
        .collect()
}

fn reading_frames() -> Vec<Grid> {
    (0..8)
        .map(|f| {
            let mut g = new_grid();
            let eyes = match f {
                0 | 7 => Eyes::DownLeft,
                1 | 4 | 5 => Eyes::DownCenter,
                2 | 6 => Eyes::DownRight,
                _ => Eyes::Blink,
            };
            let foot_tap = if f == 2 || f == 6 { -1 } else { 0 };

            draw_shadow(&mut g, 14, 33, 41);

            pattern(
                &mut g,
                15,
                34,
                &[
                    "##################",
                    "#++++++++++++++++#",
                    "##################",
                    "  ##          ##  ",
                    "  ##          ##  ",
                    "  ##          ##  ",
                    "  ##          ##  ",
                ],
            );

            pattern(
                &mut g,
                16,
                22,
                &[
                    "   ###..###   ",
                    "  ####..####  ",
                    "  ##########  ",
                    "  ##########  ",
                    " ############ ",
                    " ############ ",
                    " ############ ",
                    "##############",
                    "###+######+###",
                    "##############",
                    "##############",
                    " ############ ",
                ],
            );

            pattern(
                &mut g,
                18,
                34,
                &[" #..# ", " #..# ", " #..# ", " #..# ", "##### ", "##### "],
            );
            pattern(
                &mut g,
                24,
                34 + foot_tap,
                &[" #..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"],
            );

            draw_head(&mut g, 14, 4, eyes, Mouth::Neutral, Brows::None, false);

            pattern(
                &mut g,
                13,
                24,
                &[
                    "  ########  ########  ",
                    " #........##........# ",
                    "#..+++++..##..+++++..#",
                    "#.........##.........#",
                    "#..++++...##..++++...#",
                    "#.........##.........#",
                    "#..+++++..##..+++....#",
                    "#.........##.........#",
                    "###########+##########",
                    " ##########+######### ",
                    "  ##################  ",
                ],
            );

            if f == 4 {
                pattern(
                    &mut g,
                    24,
                    20,
                    &[
                        "  ##### ",
                        " #....# ",
                        "#..++.# ",
                        "#.....# ",
                        "#..++.# ",
                        "#.....# ",
                        "#..++.# ",
                        "#.....# ",
                    ],
                );
                span(&mut g, 31, 25, 29, SOFT);
            } else if f == 5 {
                pattern(
                    &mut g,
                    16,
                    20,
                    &[
                        " #####  ",
                        " #....# ",
                        " #.++.# ",
                        " #.....#",
                        " #.++..#",
                        " #.....#",
                        " #.++..#",
                        " #.....#",
                    ],
                );
                span(&mut g, 31, 18, 22, SOFT);
            }

            pattern(&mut g, 11, 27, &[" ##", "#.#", "#.#", " ##"]);
            pattern(&mut g, 34, 27, &["## ", "#.#", "#.#", "## "]);
            g
        })
        .collect()
}

fn sitting_frames() -> Vec<Grid> {
    const SWING_L: [u8; 8] = [0, 1, 2, 1, 0, 0, 0, 0];
    const SWING_R: [u8; 8] = [0, 0, 0, 0, 0, 1, 2, 1];
    (0..8)
        .map(|f| {
            let mut g = new_grid();
            let eyes = match f {
                5 => Eyes::Blink,
                0..=2 => Eyes::Left,
                3 | 4 => Eyes::DownCenter,
                _ => Eyes::Right,
            };

            pattern(
                &mut g,
                16,
                25,
                &[
                    "   ###..###   ",
                    "  ####..####  ",
                    "  ##########  ",
                    "  ##########  ",
                    " ############ ",
                    " ############ ",
                    " ############ ",
                    "##############",
                    "###+######+###",
                    "##############",
                    "##############",
                    "##############",
                ],
            );

            pattern(
                &mut g,
                12,
                29,
                &["  ###", " ### ", " ##  ", " ##  ", " ##  ", "#### ", "#..# ", "#### "],
            );
            pattern(
                &mut g,
                30,
                29,
                &["###  ", " ### ", "  ## ", "  ## ", "  ## ", " ####", " #..#", " ####"],
            );

            match SWING_L[f] {
                0 => pattern(&mut g, 17, 37, &[" #..# ", " #..# ", " #..# ", " #..# ", " #..# ", "##### ", "##### "]),
                1 => pattern(&mut g, 17, 37, &[" #..# ", " #..# ", " #..# ", " #..# ", "##### ", "##### "]),
                _ => pattern(&mut g, 17, 37, &[" #..# ", " #..# ", " #..# ", "##### ", "##### "]),
            }
            match SWING_R[f] {
                0 => pattern(&mut g, 24, 37, &[" #..# ", " #..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"]),
                1 => pattern(&mut g, 24, 37, &[" #..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"]),
                _ => pattern(&mut g, 24, 37, &[" #..# ", " #..# ", " #..# ", " #####", " #####"]),
            }

            draw_head(&mut g, 14, 7, eyes, Mouth::Neutral, Brows::None, false);
            g
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_poses_produce_valid_rgba_frames() {
        for pose in Pose::ALL {
            let (grids, delay) = build_pose_grids(pose);
            assert!(grids.len() >= 6, "{pose:?} should have at least 6 frames");
            assert!(delay >= 100, "{pose:?} delay should be readable");
            for g in &grids {
                let light = grid_to_rgba(g, &PALETTE_LIGHT);
                let dark = grid_to_rgba(&add_dark_rim(g), &PALETTE_DARK);
                assert_eq!(light.len(), W * H * 4);
                assert_eq!(dark.len(), W * H * 4);
                assert!(light.iter().skip(3).step_by(4).any(|&a| a == 255));
                assert!(dark.iter().skip(3).step_by(4).any(|&a| a == 255));
            }
        }
    }

    #[test]
    fn dark_rim_never_outlines_floating_symbols() {
        let mut g = new_grid();
        draw_question_mark(&mut g, 10, 10, FX_HI);
        let rimmed = add_dark_rim(&g);
        assert_eq!(rimmed, g, "FX_HI symbols must stay crisp without a rim");
    }

    #[test]
    fn tool_classification_maps_technical_names_to_friendly_words() {
        assert_eq!(classify_tool("web_search"), (Pose::Searching, "Searching…", "Searched"));
        assert_eq!(classify_tool("browser_navigate"), (Pose::Searching, "Searching…", "Searched"));
        assert_eq!(classify_tool("read_file"), (Pose::Reading, "Reading…", "Read"));
        assert_eq!(classify_tool("vision_analyze"), (Pose::Reading, "Reading…", "Read"));
        assert_eq!(classify_tool("memory"), (Pose::Thinking, "Thinking…", "Thought"));
        assert_eq!(classify_tool("terminal"), (Pose::Working, "Working…", "Worked"));
        assert_eq!(classify_tool("write_file"), (Pose::Working, "Working…", "Worked"));
    }

    #[test]
    fn active_status_hides_technical_status_in_detail() {
        let mut chat = Chat::default();
        chat.running = true;
        chat.activity = Some("Iteration budget reached (60/60) — asking Hermes to summarize what it found so far".into());
        let (pose, label, detail) = active_status(&chat);
        assert_eq!(pose, Pose::Thinking);
        assert_eq!(label, "Thinking…");
        assert!(detail.is_some());
    }
}
