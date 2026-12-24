//! The look, as data: colors, borders, banner and how strong the old-monitor effects are.
use ratatui::widgets::BorderType;

pub type Rgb = (u8, u8, u8);

pub struct Theme {
    pub bg: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub title: Rgb,
    pub accent: Rgb, // selections and live values
    pub border: Rgb,
    pub good: Rgb,
    pub bad: Rgb,
    pub hot: Rgb, // top of the banner, and its color when the music hits
    pub cold: Rgb, // bottom of the banner
    pub borders: BorderType,
    pub meter: (&'static str, &'static str), // full, empty
    pub banner: &'static [&'static str],
    pub tagline: &'static str,
    pub fx: Fx,
}

#[derive(Clone, Copy)]
pub struct Fx {
    pub scanlines: f32, // how much every other row darkens, 0 is off
    pub glow: f32,      // light that bleeds out of bold text
    pub vignette: f32,  // how dark the edges get
    pub band: bool,     // the refresh bar rolling down the glass
    pub glitch: bool,   // rows knocked sideways at high intensity
}

const TUBE: Fx = Fx { scanlines: 0.09, glow: 0.13, vignette: 0.17, band: true, glitch: true };

const BLOCK_BANNER: &[&str] = &[
    "██████╗  ██████╗  ██████╗ ███╗   ███╗███████╗ ██████╗ ██████╗  ██████╗ ███████╗",
    "██╔══██╗██╔═══██╗██╔═══██╗████╗ ████║██╔════╝██╔═══██╗██╔══██╗██╔════╝ ██╔════╝",
    "██║  ██║██║   ██║██║   ██║██╔████╔██║█████╗  ██║   ██║██████╔╝██║  ███╗█████╗  ",
    "██║  ██║██║   ██║██║   ██║██║╚██╔╝██║██╔══╝  ██║   ██║██╔══██╗██║   ██║██╔══╝  ",
    "██████╔╝╚██████╔╝╚██████╔╝██║ ╚═╝ ██║██║     ╚██████╔╝██║  ██║╚██████╔╝███████╗",
    "╚═════╝  ╚═════╝  ╚═════╝ ╚═╝     ╚═╝╚═╝      ╚═════╝ ╚═╝  ╚═╝ ╚═════╝ ╚══════╝",
];

pub const THEME: Theme = Theme {
    bg: (13, 6, 4),
    text: (240, 206, 164),
    dim: (168, 112, 72),
    title: (255, 194, 84),
    accent: (255, 150, 50),
    border: (200, 48, 26),
    good: (255, 222, 138),
    bad: (255, 70, 40),
    hot: (255, 176, 64),
    cold: (150, 18, 12),
    borders: BorderType::Plain,
    meter: ("█", "░"),
    banner: BLOCK_BANNER,
    tagline: "TUNE OR DIE",
    fx: TUBE,
};

pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)) as u8;
    (m(a.0, b.0), m(a.1, b.1), m(a.2, b.2))
}
