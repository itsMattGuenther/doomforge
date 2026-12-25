//! The screens. Three steps (pick, tune, use) and two reference pages. Each shows what you're
//! doing on the left, what it means in plain English on the right, and what to do next below.
use crate::{
    App, Run, apps,
    forge::{Outcome, Step, Trial, reason},
    help::{self, Fit, gb, percent, words},
    theme::{Rgb, THEME, Theme, mix},
};
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Span,
    widgets::{Block, Widget},
};

pub const PICK: usize = 0;
pub const TUNE: usize = 1;
pub const USE: usize = 2;
pub const RIG: usize = 3;
pub const WORDS: usize = 4;
pub const VIEWS: usize = 5;
pub const MIN: (u16, u16) = (80, 24);
/// Narrower than this, the explanations have no room next to the work.
const WIDE: u16 = 100;

fn rgb(c: Rgb) -> Color {
    Color::Rgb(c.0, c.1, c.2)
}
fn ink(c: Rgb) -> Style {
    Style::new().fg(rgb(c))
}
fn bold(c: Rgb) -> Style {
    ink(c).add_modifier(Modifier::BOLD)
}
/// Dark letters on a lit background.
fn solid(t: &Theme, c: Rgb) -> Style {
    bold(t.bg).bg(rgb(c))
}
fn len(s: &str) -> u16 {
    s.chars().count() as u16
}

/// Writes text and returns the column after it.
fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if y < area.height && x < area.width {
        buf.set_stringn(area.x + x, area.y + y, text, (area.width - x) as usize, style);
    }
    x + len(text)
}
fn put_right(buf: &mut Buffer, area: Rect, y: u16, text: &str, style: Style) {
    put(buf, area, area.width.saturating_sub(len(text)), y, text, style);
}
/// Lights up a row.
fn fill(buf: &mut Buffer, area: Rect, y: u16, c: Rgb) {
    if y < area.height {
        buf.set_style(Rect { y: area.y + y, height: 1, ..area }, Style::new().bg(rgb(c)));
    }
}

/// Breaks plain text into lines.
fn split(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for part in text.lines() {
        let mut line = String::new();
        for word in part.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            // a path can be longer than a whole line, and half a path is no use to anyone
            while line.chars().count() > width.max(1) {
                let rest = line.chars().skip(width.max(1)).collect();
                lines.push(line.chars().take(width.max(1)).collect());
                line = rest;
            }
        }
        lines.push(line);
    }
    lines
}
/// Writes wrapped text and returns the row after it.
fn para(buf: &mut Buffer, area: Rect, mut y: u16, text: &str, style: Style) -> u16 {
    for line in split(text, area.width as usize) {
        put(buf, area, 0, y, &line, style);
        y += 1;
    }
    y
}

/// A piece of explanation. When space is short, the text with the lowest `keep` goes first.
struct Section {
    head: String,
    text: String,
    keep: u8,
    alone: bool, // the heading stays when the text goes
}
fn section(head: impl Into<String>, text: impl Into<String>, keep: u8) -> Section {
    Section { head: head.into(), text: text.into(), keep, alone: false }
}
/// A section whose heading still says something when there's no room for the rest.
fn fact(head: impl Into<String>, text: impl Into<String>, keep: u8) -> Section {
    Section { alone: true, ..section(head, text, keep) }
}
fn sections(buf: &mut Buffer, t: &Theme, area: Rect, y: u16, mut all: Vec<Section>) {
    let height = |s: &Section| {
        let text = if s.text.is_empty() { 0 } else { split(&s.text, area.width as usize).len() as u16 };
        let head = !s.head.is_empty() as u16;
        head + text + (head + text > 0) as u16
    };
    while y + all.iter().map(height).sum::<u16>() > area.height + 1 {
        let Some(least) = all.iter_mut().filter(|s| !s.text.is_empty()).min_by_key(|s| s.keep) else { break };
        least.text.clear();
        if !least.alone {
            least.head.clear();
        }
    }
    let mut y = y;
    for s in all.iter().filter(|s| height(s) > 0) {
        if !s.head.is_empty() {
            put(buf, area, 0, y, &s.head, bold(t.good));
            y += 1;
        }
        if !s.text.is_empty() {
            y = para(buf, area, y, &s.text, ink(t.text));
        }
        y += 1;
    }
}

/// A box with a title. Returns the space inside. The one you're working in is `live`, the others step back.
fn panel(buf: &mut Buffer, t: &Theme, area: Rect, title: &str, live: bool) -> Rect {
    if area.width < 4 || area.height < 3 {
        return Rect { width: 0, height: 0, ..area };
    }
    let (edge, name) = if live { (t.border, t.title) } else { (mix(t.border, t.bg, 0.5), t.dim) };
    let block = Block::bordered().border_type(t.borders).border_style(ink(edge)).title(Span::styled(format!(" {title} "), bold(name)));
    let inner = block.inner(area);
    block.render(area, buf);
    Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner }
}

fn meter(t: &Theme, part: f64, width: usize) -> String {
    let n = ((part.clamp(0.0, 1.0) * width as f64).round() as usize).min(width);
    t.meter.0.repeat(n) + &t.meter.1.repeat(width - n)
}

fn sparkline(values: &[f64], width: usize) -> String {
    let shown = &values[values.len().saturating_sub(width)..];
    let top = shown.iter().cloned().fold(1.0, f64::max);
    shown.iter().map(|v| ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'][((v / top * 7.99) as usize).min(7)]).collect()
}

/// Which rows of a long list to show so the picked one stays on screen.
fn window(picked: usize, height: usize, len: usize) -> std::ops::Range<usize> {
    let start = picked.saturating_sub(height / 2).min(len.saturating_sub(height));
    start..(start + height).min(len)
}

/// Digits in the same lettering as the banner.
const DIGITS: [[&str; 6]; 10] = [
    [" ██████╗ ", "██╔═████╗", "██║██╔██║", "████╔╝██║", "╚██████╔╝", " ╚═════╝ "],
    [" ██╗", "███║", "╚██║", " ██║", " ██║", " ╚═╝"],
    ["██████╗ ", "╚════██╗", " █████╔╝", "██╔═══╝ ", "███████╗", "╚══════╝"],
    ["██████╗ ", "╚════██╗", " █████╔╝", " ╚═══██╗", "██████╔╝", "╚═════╝ "],
    ["██╗  ██╗", "██║  ██║", "███████║", "╚════██║", "     ██║", "     ╚═╝"],
    ["███████╗", "██╔════╝", "███████╗", "╚════██║", "███████║", "╚══════╝"],
    [" ██████╗ ", "██╔════╝ ", "███████╗ ", "██╔═══██╗", "╚██████╔╝", " ╚═════╝ "],
    ["███████╗", "╚════██║", "    ██╔╝", "   ██╔╝ ", "   ██║  ", "   ╚═╝  "],
    [" █████╗ ", "██╔══██╗", "╚█████╔╝", "██╔══██╗", "╚█████╔╝", " ╚════╝ "],
    [" █████╗ ", "██╔══██╗", "╚██████║", " ╚═══██║", " █████╔╝", " ╚════╝ "],
];
/// A banner-size number, six rows high. Returns the column after it.
fn huge(buf: &mut Buffer, area: Rect, mut x: u16, y: u16, n: f64, top: Rgb, bottom: Rgb) -> u16 {
    for d in format!("{n:.0}").bytes().filter(u8::is_ascii_digit).map(|b| (b - b'0') as usize) {
        for (r, row) in DIGITS[d].iter().enumerate() {
            put(buf, area, x, y + r as u16, row, bold(mix(top, bottom, r as f32 / 5.0)));
        }
        x += len(DIGITS[d][0]);
    }
    x
}
fn words_a_second(buf: &mut Buffer, t: &Theme, area: Rect, x: u16, y: u16) -> u16 {
    put(buf, area, x + 1, y + 3, "words", bold(t.text));
    put(buf, area, x + 1, y + 4, "a second", bold(t.text))
}

/// The left side is for the work, the right side for the explanation. In a narrow window the
/// explanation goes underneath, with this many rows.
fn sides(area: Rect, below: u16) -> [Rect; 2] {
    if area.width < WIDE - 2 {
        let below = below.min(area.height);
        return Layout::vertical([Constraint::Length(area.height - below), Constraint::Length(below)]).areas(area);
    }
    let left = (area.width * 55 / 100).clamp(64, 110);
    Layout::horizontal([Constraint::Length(left), Constraint::Min(0)]).areas(area)
}

pub fn draw(frame: &mut Frame, app: &App) {
    let (area, t) = (frame.area(), &THEME);
    let buf = frame.buffer_mut();
    buf.set_style(area, ink(t.text).bg(rgb(t.bg)));
    if area.width < MIN.0 || area.height < MIN.1 {
        let text = format!("DOOMFORGE needs {}x{}. This window is {}x{}: make it bigger or the font smaller. Q quits. Or run: doomforge --tune NAME", MIN.0, MIN.1, area.width, area.height);
        let low = Rect { y: area.height / 2, height: area.height - area.height / 2, ..area };
        para(buf, low, 0, &text, bold(t.title));
        return;
    }
    let tall = area.height >= 42;
    let head = if tall { t.banner.len() as u16 + 5 } else { 4 };
    let mut advice = next_step(app);
    advice.text = split(&advice.text, area.width as usize - 14).into_iter().take(4).collect::<Vec<_>>().join("\n");
    let bar = advice.text.lines().count() as u16 + if tall { 2 } else { 0 };
    let [top, body, next, foot] = Layout::vertical([Constraint::Length(head), Constraint::Min(0), Constraint::Length(bar), Constraint::Length(2)]).areas(area);
    header(buf, app, top, tall);
    let body = Rect { x: 1, width: body.width - 2, ..body };
    match app.view {
        PICK => models(buf, app, body),
        TUNE => forge(buf, app, body),
        USE => results(buf, app, body),
        RIG => rig(buf, app, body),
        _ => glossary(buf, app, body),
    }
    next_bar(buf, t, Rect { x: 1, width: next.width - 2, ..next }, &advice, tall);
    footer(buf, app, foot);
}

fn header(buf: &mut Buffer, app: &App, area: Rect, tall: bool) {
    let t = &THEME;
    let mut y = 0;
    if tall {
        let wide = t.banner.iter().map(|r| len(r)).max().unwrap_or(0);
        let last = (t.banner.len() - 1).max(1) as f32;
        for (i, row) in t.banner.iter().enumerate() {
            // the real loudness of the music heats up the banner
            let depth = i as f32 / last * 1.15 - app.music.level() * 0.5;
            put(buf, area, area.width.saturating_sub(wide) / 2, 1 + i as u16, row, bold(mix(t.hot, t.cold, depth)));
        }
        y = t.banner.len() as u16 + 1;
        put(buf, area, area.width.saturating_sub(len(t.tagline)) / 2, y, t.tagline, bold(t.title));
        y += 1;
    } else {
        put(buf, area, 1, y, "D O O M F O R G E", bold(t.hot));
        put(buf, area, 21, y, t.tagline, ink(t.title));
    }
    y += 1;
    // the job as a path, with the reference pages off to the side
    let mut x = 2;
    let steps = [
        ("PICK A MODEL", app.view == TUNE || app.view == USE),
        (if app.run.is_some() { "TUNING NOW" } else { "TUNE IT" }, app.view == USE && app.run.is_none() && !app.mine().is_empty()),
        (if app.chat.is_some() { "RUNNING NOW" } else { "USE IT" }, false),
    ];
    for (i, (name, past)) in steps.into_iter().enumerate() {
        let label = if past { format!(" ✓ {name} ") } else { format!(" {} {name} ", i + 1) };
        let busy = (i == TUNE && app.run.is_some()) || (i == USE && app.chat.is_some());
        let style = if i == app.view {
            solid(t, t.accent)
        } else if past || busy {
            bold(t.good)
        } else {
            ink(t.dim)
        };
        x = put(buf, area, x, y, &label, style);
        if i < 2 {
            x = put(buf, area, x + 1, y, "━━▶", if past { bold(t.accent) } else { ink(mix(t.dim, t.bg, 0.25)) }) + 1;
        }
    }
    if area.width < WIDE {
        put(buf, area, area.width - 9, y, "4 PC  ? ", ink(t.dim));
    }
    let mut x = if area.width < WIDE { area.width } else { area.width - 32 };
    for (view, key, name) in [(RIG, "4", "My PC"), (WORDS, "?", "What is this?")] {
        x = if app.view == view { put(buf, area, x, y, &format!(" {key} {name} "), solid(t, t.accent)) } else { cap(buf, area, x, y, t, key, name) } + 2;
    }
    put(buf, area, 0, y + 1, &"━".repeat(area.width as usize), ink(t.border));
}

/// A key and what it does.
fn cap(buf: &mut Buffer, area: Rect, x: u16, y: u16, t: &Theme, key: &str, what: &str) -> u16 {
    let x = put(buf, area, x, y, &format!(" {key} "), bold(t.title).bg(rgb(mix(t.bg, t.border, 0.45))));
    put(buf, area, x + 1, y, what, ink(t.text))
}

fn footer(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    put(buf, area, 0, 0, &"━".repeat(area.width as usize), ink(mix(t.border, t.bg, 0.4)));
    let narrow = area.width < WIDE;
    let room = match app.found.models.get(app.pick[PICK]) {
        Some(m) if narrow => format!("remembers {} tokens", help::thousands(app.context_for(m) as f64)),
        _ => "its memory".into(),
    };
    let (copy, other, keep) = if narrow { ("copy", "apps", "keep on") } else { ("copy command", "other apps", "keep available") };
    let mut keys = match app.view {
        PICK => vec![("Enter", "tune it"), ("↑↓", "pick"), ("←→", room.as_str())],
        TUNE if app.run.is_some() => vec![("X", "stop")],
        USE if app.mine().is_empty() => vec![],
        USE if app.chat.is_some() => vec![("Enter", "chat"), ("X", "stop it"), ("Y", copy), ("A", other)],
        USE => vec![("Enter", if app.kept { "chat" } else { "start it" }), ("↑↓", "pick"), ("Y", copy), ("A", other), ("K", if app.kept { "turn off" } else { keep })],
        RIG | WORDS => vec![("↑↓", "pick")],
        _ => vec![],
    };
    keys.extend([("M", "music"), ("+-", "volume"), ("Q", "quit")]);
    // the least useful ones go first when space is short
    for extra in ["+-", "↑↓", "M"] {
        let long: usize = keys.iter().map(|(key, what)| key.chars().count() + what.chars().count() + 5).sum();
        if long + 18 > area.width as usize {
            keys.retain(|k| k.0 != extra);
        }
    }
    let mut x = 1;
    for (key, what) in keys {
        x = cap(buf, area, x, 1, t, key, what) + 2;
    }
    let status = app.music.status(area.width.saturating_sub(x + 1) as usize);
    let area = Rect { width: area.width - 1, ..area };
    put_right(buf, area, 1, &status, if app.music.playing() { bold(t.accent) } else { ink(t.dim) });
}

enum Mood {
    Act,
    Wait,
    Trouble,
}
struct Advice {
    tag: &'static str,
    text: String,
    mood: Mood,
}

/// What to do now, in one sentence. Something that just happened comes first.
fn next_step(app: &App) -> Advice {
    let act = |text: String| Advice { tag: "NEXT", text, mood: Mood::Act };
    let wait = |text: String| Advice { tag: "NOW", text, mood: Mood::Wait };
    if let Some(n) = &app.notice {
        return Advice { tag: if n.bad { "OOPS" } else { "NOTE" }, text: n.text.clone(), mood: if n.bad { Mood::Trouble } else { Mood::Act } };
    }
    if app.view == WORDS {
        return act("Pick a word with the arrow keys. Press 1 to go back to your models.".into());
    }
    let mine = app.mine();
    if app.view == USE && !mine.is_empty() {
        let name = app.title_of(&mine[app.pick[USE].min(mine.len() - 1)].model);
        if app.kept && app.run.is_none() {
            return act(format!("Your tuned models are available to other apps at http://127.0.0.1:{}. Press A to see how, or ENTER to chat.", apps::PORT));
        }
        return match &app.chat {
            Some(c) if c.model != mine[app.pick[USE].min(mine.len() - 1)].model => {
                act(format!("{} is running. Press ENTER to stop it and start {name} instead.", app.title_of(&c.model)))
            }
            Some(c) if c.ready => wait(format!("{name} is running at http://127.0.0.1:{}. It stops when you press X or close DOOMFORGE. Press K to keep it available.", crate::forge::CHAT_PORT)),
            Some(_) => wait(format!("Starting {name}. Your browser opens by itself when it's ready.")),
            None if app.run.is_some() => wait("A model is being tuned. You can start this one when that's done.".into()),
            None => act(format!("Press ENTER to start {name} and chat with it in your browser.")),
        };
    }
    if let Some(name) = app.run.as_ref().filter(|_| app.view == TUNE).and_then(|r| r.busy.as_ref()) {
        return Advice { tag: "BUSY", text: format!("{name} is using your graphics card too, so this time may be off. Close it if you can."), mood: Mood::Trouble };
    }
    if let Some(run) = &app.run {
        return wait(match app.view {
            TUNE => "Nothing to do. Leave it running, and close games so the times are fair.".into(),
            _ => format!("{} is being tuned. Press 2 to watch.", run.model.title),
        });
    }
    if app.engine.is_none() {
        return act(match app.view {
            RIG => "Pick Engine with the arrow keys to see how to add the missing piece.".into(),
            _ => "One piece is missing: the engine that runs models. Press 4 and pick Engine to see how to add it.".into(),
        });
    }
    if app.found.models.is_empty() {
        return act("Get a model first: a file that ends in .gguf. LM Studio is an easy way. DOOMFORGE finds it when you start it again.".into());
    }
    if let (Some(card), Some(engine)) = (&app.idle, &app.engine) {
        return Advice { tag: "OOPS", text: help::idle_card(card, engine), mood: Mood::Trouble };
    }
    match app.view {
        PICK => {
            let m = &app.found.models[app.pick[PICK].min(app.found.models.len() - 1)];
            match Fit::guess(m, &app.rig, app.others_mib) {
                _ if m.missing.is_some() => act(format!("{} isn't complete: {}. Download it again.", m.title, m.missing.as_deref().unwrap_or(""))),
                Fit::TooBig => act(format!("{} is too big for this PC. Pick one marked ✓ or ~.", m.title)),
                _ => match app.saved_for(m) {
                    Some(s) if s.outcome.context != app.context_for(m) => act(format!(
                        "{} was tuned with room for {} tokens, and you picked {}. Press ENTER to tune it again.",
                        m.title, help::thousands(s.outcome.context as f64), help::thousands(app.context_for(m) as f64))),
                    Some(s) if app.stale(s).is_some() => act(format!("{} was tuned before something changed. Press ENTER to tune it again, or 3 to use it as it is.", m.title)),
                    Some(s) if s.outcome.no_winner() => act(format!("No winner for {}. Press 3 for details or ENTER to try again.", m.title)),
                    Some(_) => act(format!("{} is already tuned. Press 3 to use it, or ENTER to tune it again.", m.title)),
                    None if app.rig.gpu.is_some() => act(format!("Press ENTER to tune {}. About 5 minutes on a fast card, longer on a slow one. Your fans will get loud.", m.title)),
                    None => act(format!("Press ENTER to tune {}. Without a graphics card this can take an hour. X stops it.", m.title)),
                },
            }
        }
        _ => act("Press 1, pick a model and press ENTER to tune it.".into()),
    }
}

/// One bright bar that always says what to do now.
fn next_bar(buf: &mut Buffer, t: &Theme, area: Rect, advice: &Advice, tall: bool) {
    let c = match advice.mood {
        Mood::Act => t.accent,
        Mood::Wait => mix(t.bg, t.border, 0.55),
        Mood::Trouble => t.bad,
    };
    let style = if let Mood::Wait = advice.mood { bold(t.title).bg(rgb(c)) } else { solid(t, c) };
    let from = tall as u16;
    if tall {
        put(buf, area, 0, 0, &"▄".repeat(area.width as usize), ink(c));
        put(buf, area, 0, area.height - 1, &"▀".repeat(area.width as usize), ink(c));
    }
    for (i, line) in advice.text.lines().enumerate() {
        let y = from + i as u16;
        fill(buf, area, y, c);
        put(buf, area, 2, y, if i == 0 { advice.tag } else { "" }, style);
        put(buf, area, 9, y, line, style);
    }
}

fn fit_ink(t: &Theme, f: Fit) -> Rgb {
    match f {
        Fit::Fits => t.good,
        Fit::Tight => t.accent,
        Fit::Spills => t.dim,
        Fit::TooBig => t.bad,
    }
}
fn lit(t: &Theme) -> Rgb {
    mix(t.bg, t.border, 0.42)
}
/// A row in a list you pick from.
fn pick_row(buf: &mut Buffer, t: &Theme, area: Rect, y: u16, text: &str, on: bool) {
    if on {
        fill(buf, area, y, lit(t));
    }
    put(buf, area, 0, y, &format!("{} {text}", if on { "▶" } else { " " }), if on { bold(t.title) } else { ink(t.text) });
}

fn models(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    let [left, right] = sides(area, 8);
    let list = panel(buf, t, left, &format!("YOUR MODELS ({})", app.found.models.len()), true);
    let info = panel(buf, t, right, "IN PLAIN ENGLISH", false);
    if app.found.models.is_empty() {
        para(buf, list, 0, &help::no_models(&app.found), ink(t.text));
        return sections(buf, t, info, 0, vec![section("What's a model?", help::GLOSSARY[0].1, 9)]);
    }
    let picked = app.pick[PICK].min(app.found.models.len() - 1);
    let end = list.width.saturating_sub(35);
    for (x, name) in [(2, "MODEL"), (end, "SIZE"), (end + 10, "ON YOUR CARD"), (end + 24, "SPEED")] {
        put(buf, list, x, 0, name, ink(t.title));
    }
    for (row, i) in window(picked, list.height.saturating_sub(1) as usize, app.found.models.len()).enumerate() {
        let (m, y, on) = (&app.found.models[i], row as u16 + 1, i == picked);
        let room = end.saturating_sub(3) as usize;
        let mut name: String = m.title.chars().take(room).collect();
        if m.title.chars().count() > room {
            name.pop();
            name.push('…');
        }
        pick_row(buf, t, list, y, &name, on);
        let style = |c: Rgb| if on { bold(c) } else { ink(c) };
        put(buf, list, end, y, &help::size(m.size), style(if on { t.title } else { t.text }));
        let fit = Fit::guess(m, &app.rig, app.others_mib);
        let fits = if m.missing.is_some() { "✗ incomplete" } else { fit.label() };
        put(buf, list, end + 10, y, fits, style(if m.missing.is_some() { t.bad } else { fit_ink(t, fit) }));
        match app.saved_for(m) {
            Some(s) if s.outcome.no_winner() => put(buf, list, end + 24, y, "not settled", bold(t.hot)),
            Some(s) => put(buf, list, end + 24, y, &format!("{:.0} words/s", words(s.outcome.after.write)), bold(t.good)),
            None => put(buf, list, end + 24, y, "not tuned", ink(if on { t.dim } else { mix(t.dim, t.bg, 0.2) })),
        };
    }

    let m = &app.found.models[picked];
    let fit = Fit::guess(m, &app.rig, app.others_mib);
    let mut y = para(buf, info, 0, &m.title, bold(t.title));
    if info.height > 18 {
        y += 1;
    }
    // how full the card would be, drawn instead of described
    let (need, all) = (help::need_mib(m), app.rig.vram_mib);
    if all > 0 {
        put(buf, info, 0, y, "It needs", ink(t.dim));
        let short = if need > all { "won't all fit".into() } else { format!("~{:.1} of {}", need as f64 / 1024.0, gb(all)) };
        put_right(buf, info, y, &short, bold(fit_ink(t, fit)));
        put(buf, info, 0, y + 1, &meter(t, need as f64 / all as f64, info.width as usize), ink(fit_ink(t, fit)));
        y += 2;
    }
    let context = app.context_for(m);
    let shrunk = if m.quant.is_empty() { "Shrunk by an unknown amount".into() } else { format!("Shrunk to {}", m.quant) };
    let guesser = help::guesser(m, app.engine.as_ref());
    let all = vec![
        section("", match fit {
            Fit::TooBig => fit.plain(),
            _ if app.rig.shared => "It fits in the memory your graphics chip and processor share.",
            _ if app.rig.gpu.is_none() => "It runs on your processor, because there's no graphics card your engine can use. It works, but slowly.",
            _ => fit.plain(),
        }, 9),
        fact(shrunk, help::quant(&m.quant), 5),
        fact(format!("Remembers {} tokens  ←→", help::thousands(context as f64)), help::context(context), 6),
        fact(guesser.0, guesser.1, 7),
        section(if m.experts > 0 { "A team of experts" } else { "One big brain" }, help::experts(m.experts), 1),
    ];
    sections(buf, t, info, y, all);
}

/// Every test, why it was kept or dropped, and the ones still to come.
fn scoreboard(buf: &mut Buffer, t: &Theme, area: Rect, trials: &[Trial], plan: &[Step], now: Option<usize>) {
    let bar = if area.width >= 90 { 20 } else { 0 };
    let label = if bar > 0 { 32 } else { 30 };
    let top = trials.iter().filter_map(|t| t.speed.as_ref()).map(|s| s.write).fold(1.0, f64::max);
    let total = trials.len().max(plan.len());
    for (y, i) in window(now.unwrap_or(0), area.height as usize, total).enumerate() {
        let y = y as u16;
        let Some(trial) = trials.get(i) else {
            let here = now == Some(i);
            let style = if here { bold(t.accent) } else { ink(mix(t.dim, t.bg, 0.25)) };
            put(buf, area, 0, y, &format!("{} {}", if here { "▶" } else { "·" }, plan[i].label), style);
            put(buf, area, label, y, if here { "racing now" } else { "waiting" }, style);
            continue;
        };
        let style = if trial.kept { bold(t.good) } else { ink(t.text) };
        let because = if trial.kept { bold(t.good) } else { ink(t.dim) };
        put(buf, area, 0, y, &format!("{} {}", if trial.kept { "■" } else { "□" }, trial.label), style);
        let Some(s) = &trial.speed else {
            put(buf, area, label, y, &reason(i, trials), because);
            continue;
        };
        let mut x = label;
        if bar > 0 {
            x = put(buf, area, x, y, &meter(t, s.write / top, bar), ink(if trial.kept { t.accent } else { t.dim })) + 2;
        }
        x = put(buf, area, x, y, &format!("{:>3.0} words/s", words(s.write)), style) + 1 + (bar > 0) as u16;
        put(buf, area, x, y, &reason(i, trials), because);
    }
}

fn forge(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    let Some(run) = &app.run else {
        let inside = panel(buf, t, area, "THE FORGE IS COLD", true);
        let inside = Rect { width: inside.width.min(90), ..inside };
        let all = vec![
            section("What happens here", "DOOMFORGE starts your model over and over with different speed settings and times each one.", 9),
            section("How it decides", DECIDES, 8),
            section("What to expect", "About 5 minutes on a fast graphics card, much longer without one. It tells you once it knows your PC's pace. Your card will get loud. You can stop at any time.", 7),
        ];
        return sections(buf, t, inside, 0, all);
    };
    let Run { model, plan, at, phase, part, live, trials, since, .. } = run;
    let label = run.label();
    let [top, rest] = Layout::vertical([Constraint::Length(10), Constraint::Min(0)]).areas(area);
    let now = panel(buf, t, top, &format!("FORGING {}", model.title), true);

    let left = Rect { width: 37, ..now };
    put(buf, left, 0, 0, "BEST SETTINGS SO FAR", ink(t.dim));
    let speed = |t: &Trial| t.speed.as_ref().map_or(0.0, |s| s.write);
    // the rematch isn't a new best, it's a check of the old one
    let best = trials.iter().rev().find(|t| t.kept).or(trials.first());
    match (best, trials.first()) {
        (Some(best), Some(stock)) => {
            let x = huge(buf, left, 0, 1, words(speed(best)), t.hot, t.border);
            words_a_second(buf, t, left, x, 1);
            let gain = percent(speed(best), speed(stock));
            let text = match best.kept {
                true if gain >= 3.0 => format!("{gain:.0}% faster than stock"),
                true => "same writing speed, reads faster".into(),
                false => "that's stock, the one to beat".into(),
            };
            put(buf, left, 0, 7, &text, bold(t.good));
        }
        _ => {
            para(buf, left, 2, "Timing the stock settings first, so there's something to beat.", ink(t.text));
        }
    }
    for y in 0..now.height {
        put(buf, now, 38, y, "│", ink(mix(t.border, t.bg, 0.5)));
    }
    let r = Rect { x: now.x + 41, width: now.width - 41, ..now };
    put(buf, r, 0, 0, "TRYING NOW", ink(t.dim));
    if let Some(left) = run.seconds_left() {
        put_right(buf, r, 0, &format!("about {:.0} min left", (left / 60.0).ceil().max(1.0)), ink(t.dim));
    }
    put(buf, r, 0, 1, label, bold(t.good));
    if !phase.is_empty() {
        para(buf, r, 2, &format!("{phase}: {}", help::phase(phase)), ink(t.text));
    }
    if let Some(v) = live.last() {
        put(buf, r, 0, 4, &format!("{:.0} words/s", words(*v)), bold(t.accent));
        put(buf, r, 14, 4, &sparkline(live, r.width.saturating_sub(14) as usize), ink(t.good));
    }
    // one block for each test
    let tests = plan.len().max(1) as u16;
    let wide = r.width / tests;
    for i in 0..tests {
        let done = match (i as usize).cmp(at) {
            std::cmp::Ordering::Less => 1.0,
            std::cmp::Ordering::Equal => *part as f64,
            std::cmp::Ordering::Greater => 0.0,
        };
        put(buf, r, i * wide, 6, &meter(t, done, wide.saturating_sub(1) as usize), ink(t.accent));
    }
    let secs = since.elapsed().as_secs();
    put(buf, r, 0, 7, &format!("test {} of {tests}   {}:{:02}", at + 1, secs / 60, secs % 60), bold(t.title));

    let [board, info] = sides(rest, 0);
    let board = panel(buf, t, board, "SCOREBOARD", false);
    scoreboard(buf, t, board, trials, plan, Some(*at));
    let info = panel(buf, t, info, "IN PLAIN ENGLISH", false);
    let all = vec![section(label, help::step(label), 9), section("How it decides", DECIDES, 4), section("Is it still the same model?", help::SAME, 3)];
    sections(buf, t, info, 0, all);
}

const DECIDES: &str = "A setting stays only if it's clearly faster than the best so far. At the end the winner races stock once more with new questions, and takes a quiz to show that it still answers correctly.";

fn results(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    let mine = app.mine();
    if mine.is_empty() {
        let inside = panel(buf, t, area, "NOTHING TUNED YET", true);
        let inside = Rect { width: inside.width.min(90), ..inside };
        let all = vec![
            section("What happens here", "Once a model is tuned, you start it from this page and chat with it in your browser.", 9),
            section("In your other apps", "It can also keep your tuned models available to the apps you already use, or write down the settings for Ollama and LM Studio.", 8),
            section("Who sees it", "Only you. What DOOMFORGE learns about your machine stays on your machine. Nothing is sent anywhere.", 8),
        ];
        return sections(buf, t, inside, 0, all);
    }
    let picked = app.pick[USE].min(mine.len() - 1);
    let saved = mine[picked];
    let o: &Outcome = &saved.outcome;
    let tests = o.trials.len() as u16 + 2;
    let spare = area.height.saturating_sub(10 + tests).clamp(3, 8);
    let short = area.height < 24;
    let race = if app.guide { 0 } else if short { 3 } else { 10 }; // the explanations matter more than big numbers
    let list = if short && mine.len() == 1 { 0 } else { (mine.len() as u16 + 2).min(spare) };
    let [list, race, rest] = Layout::vertical([Constraint::Length(list), Constraint::Length(race), Constraint::Min(0)]).areas(area);
    let inside = panel(buf, t, list, &format!("TUNED ON THIS MACHINE ({} of {})", picked + 1, mine.len()), mine.len() > 1);
    for (y, i) in window(picked, inside.height as usize, mine.len()).enumerate() {
        pick_row(buf, t, inside, y as u16, &app.title_of(&mine[i].model), i == picked);
        if app.chat.as_ref().is_some_and(|c| c.model == mine[i].model) {
            put_right(buf, inside, y as u16, "running ", bold(t.good));
        }
    }
    let title = if list.height == 0 { app.title_of(&saved.model) + ": BEFORE AND AFTER" } else { "BEFORE AND AFTER".into() };
    let inside = panel(buf, t, race, &title, true);
    before_and_after(buf, t, inside, o);

    if app.guide {
        let inside = panel(buf, t, rest, &format!("USE {} IN YOUR OTHER APPS", app.title_of(&saved.model)), true);
        let all = apps::guide(saved, (!app.kept).then_some("press K")).into_iter().zip([9, 8, 7, 6]);
        return sections(buf, t, inside, 0, all.map(|((app, what), keep)| section(app, what, keep)).collect());
    }
    let [tried, info] = sides(rest, rest.height);
    let tried = panel(buf, t, tried, "EVERYTHING IT TRIED", false);
    scoreboard(buf, t, tried, &o.trials, &[], None);
    let info = panel(buf, t, info, "IN PLAIN ENGLISH", false);
    let mut all = vec![section("", help::verdict(o), 10)];
    let mut say = |head: &str, text: Option<String>, keep: u8| all.extend(text.filter(|t| !t.is_empty()).map(|t| section(head, t, keep)));
    say("Not settled", help::unsettled(o), 9);
    say("Good to know", o.note.clone(), 9);
    say("Something got in the way", help::disturbed(o), 9);
    say("Out of date", app.stale(saved), 9);
    say("What made it faster", Some(help::found(o)), 8);
    say("Does it still answer correctly?", help::quiz(o), 7);
    say("Not always the same", help::range(o), 3);
    say("Its memory", Some(help::room(o.context, app.model_at(&saved.model).map(|m| m.max_context))), 4);
    say("Pictures", app.model_at(&saved.model).and_then(|m| m.eyes.as_ref()).map(|_| "This model can look at pictures with an extra file. DOOMFORGE leaves that out, because it takes graphics memory.".into()), 1);
    sections(buf, t, info, 0, all);
}

/// The result in a few words, and what it means.
fn headline(o: &Outcome) -> (String, &'static str) {
    if o.args.is_empty() {
        if o.stock_was_fastest() {
            return ("STOCK WINS".into(), "Nothing beat the defaults twice.");
        }
        return ("NOT SETTLED".into(), "No winner. Keeping the defaults for now.");
    }
    let title = match (percent(o.after.write, o.before.write), percent(o.after.read, o.before.read)) {
        (writes @ 3.0.., _) => format!("{writes:.0}% FASTER"),
        (_, reads @ 10.0..) => format!("READS {reads:.0}% FASTER"),
        _ => format!("EDITS {:.1}x AS FAST", o.after.edit / o.before.edit.max(0.1)),
    };
    let incomplete = o.unknown() > 0 || o.trials.iter().any(|t| t.busy.is_some());
    (title, if incomplete { "Beat stock twice. Some tests were inconclusive." } else { "Beat stock twice." })
}

fn before_and_after(buf: &mut Buffer, t: &Theme, area: Rect, o: &Outcome) {
    let (b, a) = (&o.before, &o.after);
    let (title, text) = headline(o);
    let color = if o.no_winner() { t.hot } else { t.good };
    if area.height < 8 {
        let old = if o.args.is_empty() { String::new() } else { format!("{:.0} ━━▶ ", words(b.write)) };
        let x = put(buf, area, 0, 0, &format!("Writes {old}{:.0} words a second", words(a.write)), ink(t.text));
        put(buf, area, x + 3, 0, &title, bold(color));
        return;
    }
    let (writes, reads) = (percent(a.write, b.write), percent(a.read, b.read));
    let x;
    if o.args.is_empty() {
        put(buf, area, 0, 0, "WRITING ANSWERS", ink(t.dim));
        x = huge(buf, area, 0, 1, words(a.write), t.hot, t.border);
        put(buf, area, 0, 7, &format!("Reading your messages: {} words a second.", help::thousands(words(a.read))), ink(t.dim));
    } else {
        // show the speed that improved, if its long numbers fit
        let reading = writes < 3.0 && reads >= 10.0 && area.width >= 114;
        let (write, read) = (("Writing answers", b.write, a.write, writes), ("Reading your messages", b.read, a.read, reads));
        let (main, other) = if reading { (read, write) } else { (write, read) };
        put(buf, area, 0, 0, &format!("{}: BEFORE", main.0.to_uppercase()), ink(t.dim));
        let old = huge(buf, area, 0, 1, words(main.1), t.dim, mix(t.dim, t.bg, 0.6)).max(26);
        put(buf, area, old + 2, 3, "━━━━▶", bold(t.accent));
        put(buf, area, old + 9, 0, "AFTER", ink(t.dim));
        x = huge(buf, area, old + 9, 1, words(main.2), t.hot, t.border);
        let line = if other.3.abs() < 5.0 {
            format!("{}: about the same, {} words a second.", other.0, help::thousands(words(other.2)))
        } else {
            format!("{}: {} words a second before, {} now.", other.0, help::thousands(words(other.1)), help::thousands(words(other.2)))
        };
        put(buf, area, 0, 7, &line, ink(t.dim));
    }
    let x = words_a_second(buf, t, area, x, 1) + 4;
    let side = Rect { x: area.x + x, width: area.width.saturating_sub(x), ..area };
    put(buf, side, 0, 1, &title, bold(color));
    let y = para(buf, side, 2, text, ink(t.text));
    if y <= 4 {
        para(buf, side, y.max(4), "You read about 4 words a second.", ink(t.dim));
    }
}

fn rig(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    let rows = help::rig_rows(&app.rig, app.engine.as_ref(), &app.found, &app.running);
    let [top, low] = Layout::vertical([Constraint::Length(rows.len() as u16 + 2), Constraint::Min(6)]).areas(area);
    let list = panel(buf, t, top, "WHAT YOU'RE WORKING WITH", true);
    let picked = app.pick[RIG].min(rows.len() - 1);
    for (i, (name, value, _)) in rows.iter().enumerate() {
        pick_row(buf, t, list, i as u16, name, i == picked);
        put(buf, list, 20, i as u16, value, if i == picked { bold(t.good) } else { ink(t.text) });
    }
    let [left, right] = sides(low, low.height);
    let dash = panel(buf, t, left, "RIGHT NOW", false);
    match app.gauges {
        Some(g) => {
            let bar = dash.width.saturating_sub(47) as usize;
            // not every card reports everything
            let row = |name, value: Option<f64>, full: f64, text: &dyn Fn(f64) -> String| (name, value.unwrap_or(0.0) / full, value.map_or("not reported".into(), text));
            let rows = [
                row("Graphics memory in use", g.used_mib.map(|m| m as f64), app.rig.vram_mib.max(1) as f64, &|m| format!("{} of {}", gb(m as u64), gb(app.rig.vram_mib))),
                row("How hard the card works", g.load, 100.0, &|n| format!("{n:.0}%")),
                row("Temperature", g.temp_c, 100.0, &|n| format!("{n:.0} °C")),
                row("Power", g.watts, 600.0, &|n| format!("{n:.0} watts")),
            ];
            for (i, (name, part, value)) in rows.iter().enumerate() {
                let y = i as u16 * if dash.height >= 8 { 2 } else { 1 };
                put(buf, dash, 0, y, name, ink(t.dim));
                put(buf, dash, 25, y, &meter(t, *part, bar), ink(t.accent));
                put(buf, dash, 26 + bar as u16, y, value, bold(t.good));
            }
        }
        None => {
            para(buf, dash, 0, "No live readings from this graphics card.", ink(t.dim));
        }
    }
    let info = panel(buf, t, right, "IN PLAIN ENGLISH", false);
    sections(buf, t, info, 0, vec![section(rows[picked].0, rows[picked].2.as_str(), 9)]);
}

fn glossary(buf: &mut Buffer, app: &App, area: Rect) {
    let t = &THEME;
    let [left, right] = Layout::horizontal([Constraint::Length(34), Constraint::Min(0)]).areas(area);
    let list = panel(buf, t, left, "THE WORDS", true);
    let picked = app.pick[WORDS].min(help::GLOSSARY.len() - 1);
    for (y, i) in window(picked, list.height as usize, help::GLOSSARY.len()).enumerate() {
        pick_row(buf, t, list, y as u16, help::GLOSSARY[i].0, i == picked);
    }
    let info = panel(buf, t, right, "IN PLAIN ENGLISH", false);
    let info = Rect { width: info.width.min(80), ..info };
    sections(buf, t, info, 0, vec![section(help::GLOSSARY[picked].0, help::GLOSSARY[picked].1, 9)]);
}
