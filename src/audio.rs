//! The soundtrack: five intensity tiers, 0 (idle) to 4 (heaviest). The riffs are built in.
//! A file in the music folder whose name starts with a tier number replaces that riff. With the
//! tempo in its name ("3-thrash-130bpm.mp3") the switch waits for the end of the bar; without
//! one, the tracks crossfade.
use rodio::{ChannelCount, Decoder, DeviceSinkBuilder, MixerDeviceSink, SampleRate, Source, source::UniformSourceIterator};
use std::{
    fs::File,
    io::{BufReader, Cursor, Read, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

const RATE: u32 = 44100;
const BUILT_IN: [(&str, &[u8]); 5] = [
    ("0-doom-80bpm", include_bytes!("../assets/0-doom-80bpm.ogg")),
    ("1-groove-95bpm", include_bytes!("../assets/1-groove-95bpm.ogg")),
    ("2-gallop-112bpm", include_bytes!("../assets/2-gallop-112bpm.ogg")),
    ("3-thrash-130bpm", include_bytes!("../assets/3-thrash-130bpm.ogg")),
    ("4-inferno-148bpm", include_bytes!("../assets/4-inferno-148bpm.ogg")),
];

type Samples = Box<dyn Iterator<Item = f32> + Send>;

struct Track {
    samples: Samples,
    again: Box<dyn Fn() -> Result<Samples, String> + Send>, // opens it from the start, to loop
    tier: u32,
    bpm: u32,   // 0: unknown
    bar: usize, // frames, 0: unknown
    pos: usize, // frames since the start of the file
}

impl Track {
    fn open(tier: usize, own: Option<&Path>) -> Result<Track, String> {
        let (name, again): (String, Box<dyn Fn() -> Result<Samples, String> + Send>) = match own {
            Some(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let (path, label) = (path.to_path_buf(), name.clone());
                let open = move || {
                    let file = File::open(&path).map_err(|e| format!("{label}: {e}"))?;
                    let len = file.metadata().map_or(0, |m| m.len());
                    decode(BufReader::new(file), len).map_err(|e| format!("{label}: {e}"))
                };
                (name, Box::new(open))
            }
            None => {
                let (name, data) = BUILT_IN[tier];
                (name.into(), Box::new(move || decode(Cursor::new(data), data.len() as u64)))
            }
        };
        let bpm = tempo(&name);
        let bar = if bpm > 0 { (RATE as f64 * 240.0 / bpm as f64).round() as usize } else { 0 };
        Ok(Track { samples: again()?, again, tier: tier as u32, bpm, bar, pos: 0 })
    }

    fn frame(&mut self) -> [f32; 2] {
        let mut left = self.samples.next();
        if left.is_none() {
            if let Ok(fresh) = (self.again)() {
                self.samples = fresh;
                self.pos = 0;
                left = self.samples.next();
            }
        }
        self.pos += 1;
        [left.unwrap_or(0.0), self.samples.next().unwrap_or(0.0)]
    }
}

fn decode(data: impl Read + Seek + Send + Sync + 'static, len: u64) -> Result<Samples, String> {
    let mut decoder = Decoder::builder().with_data(data).with_byte_len(len).build().map_err(|e| e.to_string())?;
    let (channels, rate) = (ChannelCount::new(2).unwrap(), SampleRate::new(RATE).unwrap());
    if decoder.channels() == channels && decoder.sample_rate() == rate {
        return Ok(Box::new(decoder));
    }
    // Ogg files report an empty first span, and the converter below gets stuck on that.
    // Reading one frame gets the decoder going.
    for _ in 0..decoder.channels().get() {
        decoder.next();
    }
    Ok(Box::new(UniformSourceIterator::new(decoder, channels, rate)))
}

fn tempo(name: &str) -> u32 {
    let name = name.to_lowercase();
    let Some(end) = name.find("bpm") else { return 0 };
    let before = name[..end].trim_end();
    let digits = before.len() - before.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    before[before.len() - digits..].parse().ok().filter(|b| (30..=400).contains(b)).unwrap_or(0)
}

#[derive(Default)]
struct Shared {
    next: Mutex<Option<Track>>,
    ready: AtomicBool,
    volume: AtomicU32, // these three hold f32 bits or plain numbers the screen shows
    level: AtomicU32,
    tier: AtomicU32,
    bpm: AtomicU32,
}

struct Mix {
    shared: Arc<Shared>,
    now: Track,
    old: Option<Track>,
    fade: (usize, usize), // frames left, frames in total
    held: Option<f32>,
    gain: f32,
    heard: (f32, usize),
}

impl Iterator for Mix {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.held.take() {
            return Some(right);
        }
        let on_bar = self.now.bar == 0 || self.now.pos % self.now.bar == 0;
        if on_bar && self.old.is_none() && self.shared.ready.load(Relaxed) {
            if let Some(track) = self.shared.next.try_lock().ok().and_then(|mut n| n.take()) {
                self.shared.ready.store(false, Relaxed);
                let frames = if self.now.bar > 0 { RATE as usize / 30 } else { RATE as usize * 7 / 10 };
                self.fade = (frames, frames);
                self.shared.tier.store(track.tier, Relaxed);
                self.shared.bpm.store(track.bpm, Relaxed);
                self.old = Some(std::mem::replace(&mut self.now, track));
            }
        }
        let [mut l, mut r] = self.now.frame();
        if let Some(old) = &mut self.old {
            let k = self.fade.0 as f32 / self.fade.1 as f32;
            let [ol, or] = old.frame();
            (l, r) = (l * (1.0 - k) + ol * k, r * (1.0 - k) + or * k);
            self.fade.0 -= 1;
            if self.fade.0 == 0 {
                self.old = None;
            }
        }
        self.heard.0 += l * l;
        self.heard.1 += 1;
        if self.heard.1 == 1024 {
            self.shared.level.store((self.heard.0 / 1024.0).sqrt().to_bits(), Relaxed);
            self.heard = (0.0, 0);
        }
        self.gain += (f32::from_bits(self.shared.volume.load(Relaxed)) - self.gain) * 0.002;
        self.held = Some(r * self.gain);
        Some(l * self.gain)
    }
}

impl Source for Mix {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(2).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub struct Music {
    shared: Arc<Shared>,
    own: [Option<PathBuf>; 5],
    sink: Option<MixerDeviceSink>,
    want: usize,
    pub volume: f32,
    pub problem: Option<String>,
}

impl Music {
    pub fn new(folder: &Path, volume: f32) -> Music {
        let mut own: [Option<PathBuf>; 5] = Default::default();
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            let known = path.extension().is_some_and(|e| ["wav", "mp3", "ogg", "flac"].contains(&e.to_string_lossy().to_lowercase().as_str()));
            let first = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.chars().next());
            if let Some(tier) = first.and_then(|c| c.to_digit(10)).filter(|t| known && *t < 5) {
                own[tier as usize].get_or_insert(path);
            }
        }
        Music { shared: Arc::default(), own, sink: None, want: 0, volume, problem: None }
    }

    pub fn playing(&self) -> bool {
        self.sink.is_some()
    }

    pub fn toggle(&mut self) {
        self.problem = None;
        if self.sink.take().is_some() {
            self.shared.level.store(0, Relaxed);
            return;
        }
        if let Err(why) = self.start() {
            self.problem = Some(why);
        }
    }

    fn start(&mut self) -> Result<(), String> {
        let now = self.open(self.want)?;
        *self.shared.next.lock().unwrap() = None;
        self.shared.ready.store(false, Relaxed);
        self.shared.tier.store(now.tier, Relaxed);
        self.shared.bpm.store(now.bpm, Relaxed);
        self.set_volume(self.volume);
        let mut sink = DeviceSinkBuilder::open_default_sink().map_err(|_| "no sound device".to_string())?;
        sink.log_on_drop(false);
        sink.mixer().add(Mix { shared: self.shared.clone(), now, old: None, fade: (0, 1), held: None, gain: 0.0, heard: (0.0, 0) });
        self.sink = Some(sink);
        Ok(())
    }

    /// A broken track of your own falls back to the built-in riff.
    fn open(&mut self, tier: usize) -> Result<Track, String> {
        if let Some(path) = &self.own[tier] {
            match Track::open(tier, Some(path)) {
                Ok(track) => return Ok(track),
                Err(why) => {
                    self.problem = Some(why);
                    self.own[tier] = None;
                }
            }
        }
        Track::open(tier, None)
    }

    pub fn intensity(&mut self, tier: usize) {
        let tier = tier.min(4);
        if tier == self.want {
            return;
        }
        self.want = tier;
        if self.playing() {
            if let Ok(track) = self.open(tier) {
                *self.shared.next.lock().unwrap() = Some(track);
                self.shared.ready.store(true, Relaxed);
            }
        }
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = (volume.clamp(0.0, 1.0) * 10.0).round() / 10.0;
        self.shared.volume.store(self.volume.to_bits(), Relaxed);
    }

    /// Loudness of what is playing right now, about 0 to 1.
    pub fn level(&self) -> f32 {
        if self.playing() { (f32::from_bits(self.shared.level.load(Relaxed)) * 2.6).min(1.0) } else { 0.0 }
    }

    /// What is playing, in at most `room` characters.
    pub fn status(&self, room: usize) -> String {
        let text = match (&self.problem, self.playing()) {
            (Some(why), _) => format!("♪ {why}"),
            (None, false) => "♪ muted (M)".into(),
            _ => {
                let bpm = self.shared.bpm.load(Relaxed);
                let tempo = if bpm > 0 { format!("  {bpm} BPM") } else { String::new() };
                let (tier, volume) = (self.shared.tier.load(Relaxed), self.volume * 100.0);
                let full = format!("♪ intensity {tier}/4{tempo}  vol {volume:.0}%");
                if full.chars().count() <= room { full } else { format!("♪ {tier}/4  vol {volume:.0}%") }
            }
        };
        text.chars().take(room).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tempo_comes_from_the_name() {
        assert_eq!(tempo("3-thrash-130bpm.mp3"), 130);
        assert_eq!(tempo("2 riff 95 BPM.wav"), 95);
        assert_eq!(tempo("4-song.mp3"), 0);
    }

    /// Every built-in riff decodes, loops past its end without a hole, and is not silent.
    #[test]
    fn built_in_riffs_loop() {
        for tier in 0..5 {
            let mut t = Track::open(tier, None).unwrap();
            assert!(t.bar > 0);
            let frames = t.bar * 9; // longer than any riff
            let (mut quiet, mut longest) = (0, 0);
            for _ in 0..frames {
                let [l, r] = t.frame();
                quiet = if l.abs() + r.abs() < 1e-4 { quiet + 1 } else { 0 };
                longest = longest.max(quiet);
            }
            assert!(longest < RATE as usize / 50, "tier {tier}: silent for {longest} frames");
        }
    }

    /// Climbing through the tiers: each switch lands on a bar, and the sound never stops or jumps.
    #[test]
    fn tiers_switch_on_the_bar() {
        let shared = Arc::new(Shared::default());
        shared.volume.store(1f32.to_bits(), Relaxed);
        let mut mix =
            Mix { shared: shared.clone(), now: Track::open(0, None).unwrap(), old: None, fade: (0, 1), held: None, gain: 1.0, heard: (0.0, 0) };
        for tier in 1..5 {
            for _ in 0..RATE * 2 {
                mix.next(); // one second into the riff, off the bar
            }
            let (bar, before) = (mix.now.bar, mix.now.pos);
            *shared.next.lock().unwrap() = Some(Track::open(tier, None).unwrap());
            shared.ready.store(true, Relaxed);
            let (mut frames, mut quiet) = (0, 0);
            while shared.tier.load(Relaxed) != tier as u32 {
                quiet = if mix.next().unwrap().abs() + mix.next().unwrap().abs() < 1e-4 { quiet + 1 } else { 0 };
                assert!(quiet < 1000);
                frames += 1;
                assert!(frames <= bar + 1);
            }
            assert_eq!((before + frames - 1) % bar, 0);
        }
    }

    /// Your own track in any format: made here with ffmpeg, skipped where that isn't installed.
    #[test]
    fn other_formats_play() {
        for name in ["df-48k.ogg", "df-mono.mp3", "df-22k.flac"] {
            let path = std::env::temp_dir().join(format!("{}-{name}", std::process::id()));
            let (rate, channels) = [("48000", "2"), ("44100", "1"), ("22050", "2")][["ogg", "mp3", "flac"].iter().position(|e| name.ends_with(e)).unwrap()];
            let made = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=440:duration=1", "-ar", rate, "-ac", channels])
                .arg(&path)
                .status();
            if !made.is_ok_and(|s| s.success()) {
                return;
            }
            let mut t = Track::open(0, Some(&path)).unwrap();
            let loud = (0..RATE * 2).filter(|_| t.frame()[0].abs() > 0.01).count();
            std::fs::remove_file(&path).unwrap();
            assert!(loud > RATE as usize * 3 / 2, "{name}: only {loud} frames with sound");
        }
    }
}
