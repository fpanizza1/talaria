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
    /// Pondering at the computer with hand under chin + floating `?` (reasoning, planning, memory).
    Thinking,
    /// Sitting at the computer typing with scrolling code (terminal, edits, general work).
    Working,
    /// Resting her head on folded arms at the desk beside a standby monitor with `z Z` (waiting on user).
    Waiting,
    /// Leaning toward the monitor sweeping a magnifying glass over search results (web/file search).
    Searching,
    /// Reading a scrolling document on the monitor in reading glasses (reading files/images).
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

fn draw_head_right(g: &mut Grid, ox: i32, oy: i32, eyes: Eyes, mouth: Mouth, glasses: bool) {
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
        Eyes::Closed => {
            span(g, oy + 12, ox + 8, ox + 10, INK);
            span(g, oy + 12, ox + 14, ox + 16, INK);
            dots(g, &[(8, 14), (9, 14), (15, 14), (16, 14)], SOFT, ox, oy);
        }
        Eyes::UpRight => {
            span(g, oy + 11, ox + 8, ox + 10, INK);
            span(g, oy + 11, ox + 14, ox + 16, INK);
            span(g, oy + 12, ox + 9, ox + 10, INK);
            span(g, oy + 12, ox + 15, ox + 16, INK);
            dots(g, &[(8, 12), (14, 12), (9, 13), (15, 13)], GREY, ox, oy);
        }
        Eyes::DownRight => {
            span(g, oy + 12, ox + 8, ox + 10, INK);
            span(g, oy + 12, ox + 14, ox + 16, INK);
            span(g, oy + 13, ox + 9, ox + 10, INK);
            span(g, oy + 13, ox + 15, ox + 16, INK);
            dots(g, &[(8, 13), (14, 13)], GREY, ox, oy);
        }
        _ => {
            span(g, oy + 11, ox + 8, ox + 10, INK);
            span(g, oy + 11, ox + 14, ox + 16, INK);
            span(g, oy + 12, ox + 9, ox + 10, INK);
            span(g, oy + 12, ox + 15, ox + 16, INK);
            span(g, oy + 13, ox + 9, ox + 10, INK);
            span(g, oy + 13, ox + 15, ox + 16, INK);
            dots(g, &[(8, 12), (14, 12)], GREY, ox, oy);
        }
    }

    if glasses {
        span(g, oy + 11, ox + 11, ox + 13, GREY);
        span(g, oy + 14, ox + 8, ox + 10, GREY);
        span(g, oy + 14, ox + 14, ox + 16, GREY);
        dots(
            g,
            &[
                (7, 12), (7, 13), (11, 12), (11, 13),
                (13, 12), (13, 13), (17, 12), (17, 13),
            ],
            GREY,
            ox,
            oy,
        );
    }

    match mouth {
        Mouth::Think => dots(g, &[(12, 15), (13, 15), (14, 15)], INK, ox, oy),
        Mouth::Sleep => dots(g, &[(12, 15), (13, 15)], GREY, ox, oy),
        Mouth::Curious => {
            px(g, ox + 12, oy + 15, INK);
            px(g, ox + 13, oy + 15, GREY);
        }
        Mouth::Neutral => dots(g, &[(12, 15), (13, 15)], INK, ox, oy),
    }
}

fn draw_head_front(g: &mut Grid, ox: i32, oy: i32, eyes: Eyes) {
    // Front-facing iconic Talaria bob silhouette (used by `Sitting`)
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

    match eyes {
        Eyes::Left => {
            span(g, oy + 11, ox + 5, ox + 7, INK);
            span(g, oy + 11, ox + 12, ox + 14, INK);
            span(g, oy + 12, ox + 5, ox + 6, INK);
            span(g, oy + 12, ox + 12, ox + 13, INK);
            span(g, oy + 13, ox + 5, ox + 6, INK);
            span(g, oy + 13, ox + 12, ox + 13, INK);
            dots(g, &[(7, 12), (14, 12)], GREY, ox, oy);
        }
        Eyes::Right | Eyes::DownRight | Eyes::UpRight => {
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
        Eyes::Blink | Eyes::Closed => {
            span(g, oy + 12, ox + 5, ox + 7, INK);
            span(g, oy + 12, ox + 12, ox + 14, INK);
        }
    }

    dots(g, &[(9, 15), (10, 15)], INK, ox, oy);
}

fn draw_arm_segment(g: &mut Grid, x0: i32, y0: i32, x1: i32, y1: i32) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let x = (x0 as f32 + ((x1 - x0) * i) as f32 / steps as f32).round() as i32;
        let y = (y0 as f32 + ((y1 - y0) * i) as f32 / steps as f32).round() as i32;
        rect(g, x - 1, y - 1, x + 1, y + 1, INK);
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

/// Shared computer workstation anchored pixel-for-pixel across Thinking, Working, Waiting,
/// Searching, and Reading so transitions between chat states are completely seamless.
fn draw_workstation_back(g: &mut Grid, foot_swing: i32, torso_lean_x: i32, slumped: bool) {
    draw_shadow(g, 5, 43, 42);

    pattern(
        g,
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

    if slumped {
        pattern(
            g,
            8,
            25,
            &[
                "     ######## ",
                "   ###########",
                "  ############",
                " #############",
                "##############",
                "####+###+#####",
                "##############",
                " ############ ",
            ],
        );
    } else {
        pattern(
            g,
            8 + torso_lean_x,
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
    }

    pattern(
        g,
        15,
        33,
        &["##..# ", " #..# ", " #..# ", " #..# ", " #####", " #####"],
    );
    pattern(
        g,
        19 + foot_swing,
        34,
        &[" #..# ", " #..# ", " #..# ", " #####", " #####"],
    );

    pattern(
        g,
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
        g,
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
    rect(g, 33, 16, 42, 24, PAPER);
    span(g, 25, 33, 42, SOFT);

    pattern(g, 22, 28, &[" ######### ", "#.+.+.+.+.#", "###########"]);
}

// ── Pose Frame Builders ─────────────────────────────────────────────────────

fn build_pose_grids(pose: Pose) -> (Vec<Grid>, u64) {
    match pose {
        Pose::Thinking => (thinking_frames(), 180),
        Pose::Working => (working_frames(), 150),
        Pose::Waiting => (waiting_frames(), 220),
        Pose::Searching => (searching_frames(), 170),
        Pose::Reading => (reading_frames(), 190),
        Pose::Sitting => (sitting_frames(), 200),
    }
}

fn thinking_frames() -> Vec<Grid> {
    (0..24)
        .map(|f| {
            let mut g = new_grid();
            let foot_swing = if (8..=10).contains(&f) { 1 } else { 0 };
            let head_bob = if (4..=9).contains(&f) || (18..=20).contains(&f) { 1 } else { 0 };

            draw_workstation_back(&mut g, foot_swing, 0, false);

            // Monitor: pulsing thinking dots (• • •)
            span(&mut g, 17, 34, 38, SOFT);
            let active_dot = (f / 2) % 4;
            for d in 0..3usize {
                let dx = 34 + (d as i32) * 3;
                let dy = if active_dot == d { 20 } else { 21 };
                rect(&mut g, dx, dy, dx + 1, dy + 1, if active_dot == d { INK } else { GREY });
            }
            span(&mut g, 24, 34, 41, SOFT);

            let eyes = if f == 17 {
                Eyes::Blink
            } else if (11..=15).contains(&f) {
                Eyes::Right
            } else {
                Eyes::UpRight
            };
            draw_head_right(&mut g, 4, 6 + head_bob, eyes, Mouth::Think, false);

            // Left arm resting calmly on desk edge
            pattern(&mut g, 13, 27, &["####     ", "######## ", "  #######"]);
            pattern(&mut g, 21, 27, &["####", "#..#", "####"]);

            // Right arm: elbow propped on desk, hand resting thoughtfully under chin
            draw_arm_segment(&mut g, 23, 28, 19, 25 + head_bob);
            pattern(&mut g, 17, 23 + head_bob, &["####", "#..#", "####"]);

            // Rising thought dots + floating '?'
            let q_bob = if f % 8 >= 4 { -1 } else { 0 };
            if f <= 2 {
                rect(&mut g, 25, 11, 26, 12, FX_MID);
            } else if f <= 4 {
                rect(&mut g, 25, 11, 26, 12, FX_MID);
                rect(&mut g, 27, 8, 28, 9, FX_HI);
            } else if f <= 16 {
                rect(&mut g, 25, 11, 26, 12, if f % 6 < 3 { FX_LO } else { FX_MID });
                rect(&mut g, 27, 8, 28, 9, if f % 6 < 3 { FX_MID } else { FX_LO });
                draw_question_mark(&mut g, 28, 2 + q_bob, FX_HI);
            } else if f <= 19 {
                rect(&mut g, 27, 8, 28, 9, FX_LO);
                draw_question_mark(&mut g, 28, 2 + q_bob, FX_HI);
            } else if f <= 21 {
                draw_question_mark(&mut g, 28, 2, FX_MID);
            } else {
                draw_question_mark(&mut g, 28, 3, FX_LO);
            }
            g
        })
        .collect()
}

fn working_frames() -> Vec<Grid> {
    const LENS: [i32; 14] = [5, 7, 4, 6, 3, 7, 5, 4, 6, 3, 7, 5, 4, 6];
    (0..28)
        .map(|f| {
            let mut g = new_grid();
            let typing = !((11..=13).contains(&f) || (25..=27).contains(&f));
            let foot_swing = if (4..=7).contains(&f) || (18..=20).contains(&f) { 1 } else { 0 };

            draw_workstation_back(&mut g, foot_swing, 0, false);

            // Monitor: scrolling code lines + active line typing out + blinking cursor
            let scroll_step = f / 2;
            for row in 0..3i32 {
                let sy = 17 + row * 2;
                let len = LENS[(row as usize + scroll_step) % LENS.len()];
                span(&mut g, sy, 34, (34 + len - 1).min(41), GREY);
            }
            let active_len = if typing { 2 + ((f * 2) % 6) as i32 } else { 7 };
            span(&mut g, 23, 34, (34 + active_len - 1).min(40), INK);
            if f % 4 < 2 {
                px(&mut g, (34 + active_len).min(41), 23, INK);
            }

            let eyes = if f == 21 {
                Eyes::Blink
            } else if (6..=7).contains(&f) || (16..=17).contains(&f) {
                Eyes::DownRight
            } else {
                Eyes::Right
            };
            draw_head_right(&mut g, 4, 6, eyes, Mouth::Neutral, false);

            if typing {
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
            } else {
                pattern(&mut g, 17, 25, &["#####      ", "#######    ", "  ######   "]);
                pattern(&mut g, 25, 27, &["####", "#..#", "####"]);
                pattern(&mut g, 14, 26, &["####      ", "########  ", "   #####  "]);
                pattern(&mut g, 20, 27, &["####", "#..#", "####"]);
            }
            g
        })
        .collect()
}

fn waiting_frames() -> Vec<Grid> {
    const SS_X: [i32; 24] = [35, 36, 37, 38, 39, 40, 40, 39, 38, 37, 36, 35, 34, 34, 35, 36, 37, 38, 39, 40, 39, 38, 37, 36];
    const SS_Y: [i32; 24] = [18, 19, 20, 21, 22, 22, 21, 20, 19, 18, 18, 19, 20, 21, 22, 22, 21, 20, 19, 18, 18, 19, 20, 19];
    (0..24)
        .map(|f| {
            let mut g = new_grid();
            let breath = if (6..=16).contains(&f) { -1 } else { 0 };

            draw_workstation_back(&mut g, 0, 0, true);

            // Dimmed standby screensaver monitor with gentle drifting pixel star
            rect(&mut g, 33, 16, 42, 24, SOFT);
            span(&mut g, 25, 33, 42, GREY);
            let ss_x = SS_X[f];
            let ss_y = SS_Y[f];
            rect(&mut g, ss_x, ss_y, ss_x + 1, ss_y + 1, GREY);
            px(&mut g, ss_x, ss_y, PAPER);

            // Folded arms resting on desk edge as pillow
            pattern(
                &mut g,
                17,
                27,
                &[
                    " ############ ",
                    "##############",
                    "##++++++++++##",
                    " ############ ",
                ],
            );

            draw_head_right(&mut g, 11, 12 + breath, Eyes::Closed, Mouth::Sleep, false);
            pattern(&mut g, 25, 27, &["####", "#..#", "####"]);

            match f % 12 {
                0 => draw_small_z(&mut g, 26, 7, FX_LO),
                1 | 2 => draw_small_z(&mut g, 27, 6, FX_MID),
                3 | 4 => draw_small_z(&mut g, 27, 4, FX_HI),
                5 | 6 => {
                    draw_big_z(&mut g, 26, 2, FX_HI);
                    draw_small_z(&mut g, 24, 7, FX_LO);
                }
                7 | 8 => {
                    draw_big_z(&mut g, 27, 1, FX_HI);
                    draw_small_z(&mut g, 25, 6, FX_MID);
                }
                9 | 10 => {
                    draw_big_z(&mut g, 27, 1, FX_MID);
                    draw_small_z(&mut g, 26, 5, FX_HI);
                }
                _ => {
                    draw_big_z(&mut g, 27, 1, FX_LO);
                    draw_small_z(&mut g, 26, 4, FX_MID);
                }
            }
            g
        })
        .collect()
}

fn searching_frames() -> Vec<Grid> {
    const SWEEP_X: [i32; 24] = [0, 0, 1, 2, 3, 3, 3, 3, 2, 2, 1, 0, 0, 1, 2, 3, 3, 2, 2, 1, 0, 0, 0, 0];
    const SWEEP_Y: [i32; 24] = [0, 0, 0, 0, 1, 2, 2, 2, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 0, 0, 0, 0, 0];
    const WIDTHS: [i32; 5] = [7, 5, 8, 6, 7];
    const LENS: [&str; 9] = [
        "  #####  ",
        " ##...## ",
        "##..~..##",
        "##.....##",
        "##.....##",
        "##.....##",
        "##.~~~.##",
        " ##~~~## ",
        "  #####  ",
    ];
    (0..24)
        .map(|f| {
            let mut g = new_grid();
            let dx = SWEEP_X[f];
            let dy = SWEEP_Y[f];
            let found = (5..=7).contains(&f) || (15..=16).contains(&f);

            draw_workstation_back(&mut g, 0, 1, false);

            // Monitor: search query bar + scrolling results
            rect(&mut g, 33, 16, 42, 18, SOFT);
            span(&mut g, 17, 34, 39, INK);
            let res_offset = (f / 4) % 3;
            for r in 0..3usize {
                let sy = 20 + (r as i32) * 2;
                let w = WIDTHS[(r + res_offset) % WIDTHS.len()];
                let highlight = found && r == 1;
                span(&mut g, sy, 34, (34 + w - 1).min(41), if highlight { INK } else { GREY });
            }

            let eyes = if f == 19 {
                Eyes::Blink
            } else if dy >= 2 {
                Eyes::DownRight
            } else if dy == 0 && dx <= 1 {
                Eyes::UpRight
            } else {
                Eyes::Right
            };
            let mouth = if found { Mouth::Curious } else { Mouth::Neutral };
            draw_head_right(&mut g, 5, 6, eyes, mouth, false);

            // Left hand on keyboard tapping gently on scroll
            let tap = if f % 8 == 0 || f % 8 == 1 { -1 } else { 0 };
            pattern(&mut g, 15, 26, &["####     ", "#######  ", "   ##### "]);
            pattern(&mut g, 21, 27 + tap, &["####", "#..#", "####"]);

            // Right arm dynamically connected to gripping hand + magnifying glass
            let mx = 27 + dx;
            let my = 14 + dy;
            draw_arm_segment(&mut g, 19, 26, mx - 2, my + 9);
            dots(
                &mut g,
                &[
                    (mx + 1, my + 7), (mx, my + 8), (mx - 1, my + 9), (mx - 2, my + 10),
                    (mx + 2, my + 7), (mx + 1, my + 8), (mx, my + 9), (mx - 1, my + 10),
                ],
                INK,
                0,
                0,
            );
            px(&mut g, mx + 1, my + 7, GREY);
            px(&mut g, mx, my + 8, GREY);
            pattern(&mut g, mx - 4, my + 8, &["####", "#..#", "####"]);

            // Bright magnifying lens with magnified result lines + glass glint
            pattern(&mut g, mx, my, &LENS);
            span(&mut g, my + 3, mx + 3, mx + 6, if found { INK } else { GREY });
            span(&mut g, my + 5, mx + 2, mx + 5, GREY);
            let glint = if f % 6 < 3 { 0 } else { 1 };
            dots(&mut g, &[(mx + 2 + glint, my + 2), (mx + 2, my + 3)], SOFT, 0, 0);

            if found {
                let sx = 37;
                let sy = 10;
                dots(&mut g, &[(sx, sy - 1), (sx, sy + 1), (sx - 1, sy), (sx + 1, sy)], FX_MID, 0, 0);
                px(&mut g, sx, sy, FX_HI);
            }
            g
        })
        .collect()
}

fn reading_frames() -> Vec<Grid> {
    const ROW_LENS: [i32; 6] = [7, 6, 7, 5, 7, 6];
    (0..24)
        .map(|f| {
            let mut g = new_grid();
            let nod = if f == 11 || f == 23 { 1 } else { 0 };
            let scroll_click = f == 10 || f == 22;
            let foot_swing = if (6..=10).contains(&f) { 1 } else { 0 };

            draw_workstation_back(&mut g, foot_swing, 0, false);

            // Monitor: structured document page + right-side scrollbar
            for y in 16..=24 {
                px(&mut g, 42, y, SOFT);
            }
            let scroll_thumb_y = 16 + ((f * 6) / 24) as i32;
            px(&mut g, 42, scroll_thumb_y, INK);
            px(&mut g, 42, (scroll_thumb_y + 1).min(24), INK);

            let page_phase = f % 12;
            let active_row = (page_phase / 3).min(3);
            let page_shift = if f >= 12 { 1 } else { 0 };
            for r in 0..4usize {
                let sy = 17 + (r as i32) * 2;
                let len = ROW_LENS[(r + page_shift * 2) % ROW_LENS.len()];
                let col = if r == active_row { INK } else { GREY };
                span(&mut g, sy, 34, (34 + len - 1).min(40), col);
            }

            let eyes = if f == 16 {
                Eyes::Blink
            } else if active_row == 0 {
                Eyes::UpRight
            } else if active_row == 3 {
                Eyes::DownRight
            } else {
                Eyes::Right
            };
            draw_head_right(&mut g, 4, 6 + nod, eyes, Mouth::Neutral, true);

            // Calm reading arms: left arm resting quietly on desk edge, right hand gently scrolling
            pattern(&mut g, 13, 27, &["#####    ", "######## ", "  ###### "]);
            pattern(&mut g, 20, 27, &["####", "#..#", "####"]);
            pattern(&mut g, 17, 26, &["#####      ", "#########  ", "   ########"]);
            pattern(&mut g, 27, if scroll_click { 28 } else { 27 }, &["####", "#..#", "####"]);

            if scroll_click {
                dots(&mut g, &[(29, 25), (30, 26)], FX_MID, 0, 0);
            }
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

            draw_head_front(&mut g, 14, 7, eyes);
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
    fn computer_poses_share_workstation_anchor_and_long_loops() {
        let computer_poses = [
            Pose::Thinking,
            Pose::Working,
            Pose::Waiting,
            Pose::Searching,
            Pose::Reading,
        ];
        // Anchor pixels on chair backrest, chair leg, desk tabletop, desk legs, monitor stand, and floor shadow
        let anchors = [(5, 30), (7, 38), (30, 31), (24, 38), (42, 38), (38, 28), (10, 43)];
        let (work_grids, _) = build_pose_grids(Pose::Working);
        let expected: Vec<u8> = anchors.iter().map(|&(x, y)| work_grids[0][y][x]).collect();

        for pose in computer_poses {
            let (grids, delay) = build_pose_grids(pose);
            assert!(grids.len() >= 24, "{pose:?} should have a longer loop (>= 24 frames)");
            assert!(
                grids.len() as u64 * delay >= 3500,
                "{pose:?} loop duration should be >= 3.5s so blinks are infrequent"
            );
            for (fi, g) in grids.iter().enumerate() {
                let got: Vec<u8> = anchors.iter().map(|&(x, y)| g[y][x]).collect();
                assert_eq!(got, expected, "{pose:?} frame {fi} shifted workstation anchor");
            }
        }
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
