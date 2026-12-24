//! The old monitor. Runs over the finished screen, so it works with every view and theme.
use crate::theme::{Fx, Rgb, Theme};
use ratatui::{
    buffer::{Buffer, Cell},
    style::{Color, Modifier},
};

/// What the tube is doing this frame.
pub struct Moment {
    pub seconds: f32,        // since the start
    pub open: f32,           // 0 to 1, how far the picture has opened (power on and off)
    pub glitch: Option<u32>, // a random number when a glitch hits
}

fn rgb(c: Color, fallback: Rgb) -> Rgb {
    if let Color::Rgb(r, g, b) = c { (r, g, b) } else { fallback }
}
fn scale(c: Rgb, k: f32) -> Rgb {
    let s = |v: u8| (v as f32 * k).min(255.0) as u8;
    (s(c.0), s(c.1), s(c.2))
}

pub fn tube(buf: &mut Buffer, theme: &Theme, fx: Option<Fx>, truecolor: bool, m: &Moment) {
    let (w, h) = (buf.area.width as usize, buf.area.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    if let Some(fx) = fx {
        if m.open < 1.0 {
            close(buf, theme, w, h, m.open);
        }
        if let (true, Some(r)) = (fx.glitch, m.glitch) {
            let (row, by) = ((r / 8) as usize % h, 1 + (r % 2) as usize);
            let line = &mut buf.content[row * w..(row + 1) * w];
            if r & 4 == 0 { line.rotate_left(by) } else { line.rotate_right(by) }
        }
        let band = (m.seconds * 26.0) as usize % (h * 3);
        for y in 0..h {
            let line = &mut buf.content[y * w..(y + 1) * w];
            let mut gain = if y % 2 == 1 { 1.0 - fx.scanlines } else { 1.0 };
            if fx.band {
                gain += [0.20, 0.13, 0.06].get(y.abs_diff(band)).copied().unwrap_or(0.0);
            }
            light(line, theme.bg, fx, gain);
        }
    }
    if !truecolor {
        for cell in &mut buf.content {
            cell.fg = indexed(cell.fg);
            cell.bg = indexed(cell.bg);
        }
    }
}

fn light(line: &mut [Cell], bg: Rgb, fx: Fx, gain: f32) {
    let w = line.len();
    let bright = |c: &Cell| (c.modifier.contains(Modifier::BOLD) && c.symbol() != " ").then(|| rgb(c.fg, bg));
    let source: Vec<Option<Rgb>> = line.iter().map(bright).collect();
    for x in 0..w {
        let edge = 1.0 - fx.vignette * (1.0 - x.min(w - 1 - x) as f32 / 4.0).max(0.0);
        let level = gain * edge;
        let near = |i: Option<usize>| i.and_then(|i| source.get(i).copied().flatten());
        let glow = near(Some(x)).map(|c| (c, fx.glow)).or(near(x.checked_sub(1)).or(near(Some(x + 1))).map(|c| (c, fx.glow / 2.0)));
        let cell = &mut line[x];
        let mut back = scale(rgb(cell.bg, bg), gain);
        if let Some((c, k)) = glow {
            let add = scale(c, k * level);
            back = (back.0.saturating_add(add.0), back.1.saturating_add(add.1), back.2.saturating_add(add.2));
        }
        let front = scale(rgb(cell.fg, bg), level);
        cell.fg = Color::Rgb(front.0, front.1, front.2);
        cell.bg = Color::Rgb(back.0, back.1, back.2);
    }
}

/// Power on: a line grows from the middle, then the picture opens up. Power off is the reverse.
fn close(buf: &mut Buffer, theme: &Theme, w: usize, h: usize, open: f32) {
    let mid = h / 2;
    let tall = ((open - 0.35) / 0.65 * (mid + 1) as f32).max(0.0);
    let wide = (open / 0.35).min(1.0) * w as f32 / 2.0;
    for y in 0..h {
        for x in 0..w {
            let cell = &mut buf.content[y * w + x];
            if open < 0.35 && y == mid && (x as f32 - w as f32 / 2.0).abs() < wide {
                cell.set_symbol("━").set_fg(Color::Rgb(255, 240, 220));
                cell.modifier = Modifier::BOLD;
            } else if y.abs_diff(mid) as f32 >= tall {
                cell.reset();
                cell.set_bg(Color::Rgb(theme.bg.0, theme.bg.1, theme.bg.2));
            }
        }
    }
}

/// Nearest of the 256 colors, for terminals without truecolor.
fn indexed(c: Color) -> Color {
    let Color::Rgb(r, g, b) = c else { return c };
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let step = |v: u8| if v < 48 { 0 } else { ((v - 35) / 40).min(5) };
    if hi - lo < 12 || hi < 48 {
        let grey = (r as u16 + g as u16 + b as u16) / 3;
        return Color::Indexed(if grey < 5 { 16 } else { 232 + ((grey.max(3) - 3) / 10).min(23) as u8 });
    }
    Color::Indexed(16 + 36 * step(r) + 6 * step(g) + step(b))
}
