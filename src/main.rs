//! DOOMFORGE: tunes local AI models to the machine it runs on.
mod audio;
mod forge;
mod fx;
mod gguf;
mod help;
mod rig;
mod store;
mod theme;
mod ui;

use forge::{Chat, Event, Forge, Outcome, Trial};
use gguf::Model;
use ratatui::crossterm::event::{self, Event as Input, KeyCode, KeyEventKind, KeyModifiers};
use rig::{Gauges, Rig};
use std::{
    env, fs,
    io::{self, IsTerminal},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};
use store::{Config, Saved};
use theme::THEME;

const USAGE: &str = "DOOMFORGE tunes local AI models to your machine.

Usage: doomforge [options]

  --models DIR     where your .gguf models are (remembered; repeat for more folders)
  --llama DIR      the folder with llama.cpp's llama-server (remembered)
  --music DIR      your own tracks, named 0-... (calm) to 4-... (heaviest)
  --no-music       start muted
  --no-fx          no old-monitor effects
  --list           print the models it finds
  --tune NAME      tune the model whose name contains NAME, without the screens
  --context N      how many tokens the model keeps in mind, for --tune";

const CONTEXTS: [u64; 6] = [8192, 16384, 32768, 65536, 131072, 262144];
/// More than this in use by other programs, and the timings may not be fair.
const BUSY_MIB: u64 = 4608;

static STOP: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Relaxed);
}

/// A tuning run, as the screen sees it.
pub struct Run {
    pub model: Model,
    pub plan: Vec<String>, // the tests by name
    pub at: usize,         // which one is running
    pub phase: &'static str,
    pub part: f32, // how much of this test is done
    pub live: Vec<f64>,
    pub trials: Vec<Trial>,
    pub since: Instant,
    pub busy: Option<String>, // another program that's using the card during this test
    begun: Instant, // when this test started
    forge: Forge,
}

impl Run {
    pub fn label(&self) -> &str {
        self.plan.get(self.at).map_or("", |l| l)
    }

    /// Judged by how long the finished tests took, so there's no answer during the first one.
    pub fn seconds_left(&self) -> Option<f32> {
        let each = (self.begun - self.since).as_secs_f32() / self.at as f32;
        let left = self.plan.len().saturating_sub(self.at) as f32 * each - self.begun.elapsed().as_secs_f32();
        (self.at > 0).then_some(left.max(0.0))
    }
}

/// Something that just happened, said once.
pub struct Notice {
    pub bad: bool,
    pub text: String,
}

pub struct App {
    pub rig: Rig,
    pub gauges: Option<Gauges>,
    pub others_mib: u64, // graphics memory other programs use
    pub models: Vec<Model>,
    pub llama: Option<PathBuf>,
    pub saved: Vec<Saved>,
    pub run: Option<Run>,
    pub chat: Option<Chat>,
    pub view: usize,
    pub pick: [usize; ui::VIEWS],
    pub notice: Option<Notice>,
    pub music: audio::Music,
    config: Config,
    sure: Option<&'static str>, // what a second press of the same key confirms
}

struct Options {
    config: Config,
    music: Option<PathBuf>,
    muted: bool,
    fx: bool,
    list: bool,
    tune: Option<String>,
}

fn options() -> Result<Option<Options>, String> {
    let mut o = Options { config: store::load_config()?, music: None, muted: false, fx: true, list: false, tune: None };
    let (mut args, mut models, mut remember) = (env::args().skip(1), Vec::new(), false);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        let folder = |v: String| fs::canonicalize(&v).map_err(|e| format!("{v}: {e}"));
        match arg.as_str() {
            "--models" => models.push(folder(value()?)?),
            "--llama" => {
                let mut dir = folder(value()?)?;
                if dir.is_file() {
                    dir.pop();
                }
                if !dir.join("llama-server").is_file() {
                    return Err(format!("there is no llama-server in {}", dir.display()));
                }
                o.config.llama = Some(dir);
                remember = true;
            }
            "--music" => o.music = Some(value()?.into()),
            "--context" => o.config.context = value()?.parse().ok().filter(|n| *n >= CONTEXTS[0]).ok_or(format!("--context needs a number, at least {}", CONTEXTS[0]))?,
            "--tune" => o.tune = Some(value()?),
            "--list" => o.list = true,
            "--no-music" => o.muted = true,
            "--no-fx" => o.fx = false,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("doomforge {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => return Err(format!("unknown option {arg} (try --help)")),
        }
    }
    if !models.is_empty() {
        o.config.models = models;
        remember = true;
    }
    if remember {
        store::save_config(&o.config)?;
    }
    Ok(Some(o))
}

fn main() -> ExitCode {
    match start() {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("doomforge: {why}");
            ExitCode::FAILURE
        }
    }
}

fn start() -> Result<(), String> {
    let Some(o) = options()? else { return Ok(()) };
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    let places = if o.config.models.is_empty() { store::usual_places() } else { o.config.models.clone() };
    let models = gguf::scan(&places);
    if o.list {
        for m in &models {
            println!("{:>8}  {}", help::size(m.size), m.name);
        }
        return Ok(());
    }
    let music = o.music.clone().unwrap_or(store::data_dir().join("music"));
    let mut app = App {
        rig: Rig::detect(),
        gauges: None,
        others_mib: 0,
        models,
        llama: store::find_llama(&o.config),
        saved: store::load_results()?,
        run: None,
        chat: None,
        view: ui::PICK,
        pick: [0; ui::VIEWS],
        notice: None,
        music: audio::Music::new(&music, o.config.volume),
        config: o.config,
        sure: None,
    };
    if let Some(name) = o.tune {
        return app.tune_plainly(&name);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err("the screens need a terminal (or use --tune)".into());
    }
    let errors = quiet_stderr();
    if app.config.music && !o.muted {
        app.music.toggle();
    }
    let result = ratatui::run(|terminal| app.screens(terminal, o.fx));
    drop(app);
    if let Some(original) = errors {
        unsafe { libc::dup2(original, 2) };
    }
    result.map_err(|e| e.to_string())
}

/// The sound system likes to print to the terminal, over our picture. Send that to a file.
fn quiet_stderr() -> Option<i32> {
    fs::create_dir_all(store::data_dir()).ok()?;
    let file = fs::File::create(store::data_dir().join("errors.log")).ok()?;
    let original = unsafe { libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 3) };
    if original < 0 || unsafe { libc::dup2(file.as_raw_fd(), 2) } < 0 {
        return None;
    }
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        unsafe { libc::dup2(original, 2) };
        hook(info);
    }));
    Some(original)
}

/// Reads the graphics card in the background: asking the driver is too slow for the screen.
fn watch_card() -> Receiver<Gauges> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        while let Some(g) = rig::gauges() {
            if tx.send(g).is_err() {
                break;
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
    rx
}

impl App {
    /// Results that were measured on this machine, newest first.
    pub fn mine(&self) -> Vec<&Saved> {
        self.saved.iter().rev().filter(|s| s.rig.same(&self.rig)).collect()
    }

    pub fn saved_for(&self, m: &Model) -> Option<&Saved> {
        self.mine().into_iter().find(|s| s.model == m.path)
    }

    pub fn context_for(&self, m: &Model) -> u64 {
        self.config.context.min(m.max_context)
    }

    fn screens(&mut self, terminal: &mut ratatui::DefaultTerminal, effects: bool) -> io::Result<()> {
        let truecolor = env::var("COLORTERM").is_ok_and(|v| v == "truecolor" || v == "24bit");
        let card = watch_card();
        let start = Instant::now();
        let mut closing: Option<Instant> = None;
        let mut dice = 0x9E3779B9u32;
        loop {
            for g in card.try_iter() {
                self.gauges = Some(g);
                if self.run.is_none() && self.chat.is_none() {
                    self.others_mib = g.vram_used_mib;
                }
            }
            self.listen();
            self.tend_chat();
            let open = match closing {
                Some(t) => 1.0 - t.elapsed().as_secs_f32() / 0.35,
                None => (start.elapsed().as_secs_f32() / 0.7).min(1.0),
            };
            if open <= 0.0 || (closing.is_some() && !effects) || STOP.load(Relaxed) {
                return Ok(());
            }
            dice ^= dice << 13;
            dice ^= dice >> 17;
            dice ^= dice << 5;
            let wild = self.intensity() >= 3 && dice % 12 == 0;
            let moment = fx::Moment { seconds: start.elapsed().as_secs_f32(), open, glitch: wild.then_some(dice >> 8) };
            terminal.draw(|frame| {
                ui::draw(frame, self);
                fx::tube(frame.buffer_mut(), &THEME, effects.then_some(THEME.fx), truecolor, &moment);
            })?;
            let next = Instant::now() + Duration::from_millis(66);
            while event::poll(next.saturating_duration_since(Instant::now()))? {
                if let Input::Key(key) = event::read()? {
                    if key.kind != KeyEventKind::Release && closing.is_none() {
                        let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
                        if ctrl_c || self.key(key.code) {
                            closing = Some(Instant::now());
                        }
                    }
                }
            }
        }
    }

    /// 0 when idle, then 1 to 4 as the run gets deeper.
    fn intensity(&self) -> usize {
        self.run.as_ref().map_or(0, |r| 1 + (r.at * 4 / r.plan.len().max(1)).min(3))
    }

    /// A model's friendly name, also when its file is gone.
    pub fn title_of(&self, path: &Path) -> String {
        let known = self.models.iter().find(|m| m.path == path).map(|m| m.title.clone());
        known.unwrap_or_else(|| gguf::friendly(&path.file_stem().unwrap_or_default().to_string_lossy()))
    }

    fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { bad: false, text: text.into() });
    }
    fn trouble(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { bad: true, text: text.into() });
    }

    /// True when the key means quit.
    fn key(&mut self, code: KeyCode) -> bool {
        let (sure, last) = (self.sure.take(), ui::VIEWS - 1);
        self.notice = None;
        let code = if let KeyCode::Char(c) = code { KeyCode::Char(c.to_ascii_lowercase()) } else { code };
        match code {
            KeyCode::Char('q') | KeyCode::Esc => {
                if (self.run.is_none() && self.chat.is_none()) || sure == Some("quit") {
                    return true;
                }
                let what = if self.run.is_some() { "A model is being tuned" } else { "Your model is still running" };
                self.ask("quit", &format!("{what}. Press Q again to stop it and quit."));
            }
            KeyCode::Char('x') if self.run.is_some() => {
                if sure == Some("stop") {
                    self.run.as_ref().unwrap().forge.cancel();
                } else {
                    self.ask("stop", "Stop this run and lose its times? Press X again.");
                }
            }
            KeyCode::Char('x') if self.chat.take().is_some() => self.say("Stopped. Your graphics card is free again."),
            KeyCode::Char('y') if self.view == ui::USE => self.copy(),
            KeyCode::Char(c @ '1'..='4') => self.view = c as usize - '1' as usize,
            KeyCode::Char('?' | '5') => self.view = ui::WORDS,
            KeyCode::Tab => self.view = if self.view == last { 0 } else { self.view + 1 },
            KeyCode::BackTab => self.view = if self.view == 0 { last } else { self.view - 1 },
            KeyCode::Char('m') => {
                self.music.toggle();
                self.config.music = self.music.playing();
                self.remember();
            }
            KeyCode::Char('+' | '=') => self.louder(0.1),
            KeyCode::Char('-') => self.louder(-0.1),
            KeyCode::Up | KeyCode::Down => {
                let len = [self.models.len(), 0, self.mine().len(), 5, help::GLOSSARY.len()][self.view];
                let pick = &mut self.pick[self.view];
                if len > 0 {
                    *pick = if code == KeyCode::Down { (*pick + 1) % len } else { (*pick + len - 1) % len };
                }
            }
            KeyCode::Left | KeyCode::Right if self.view == ui::PICK && !self.models.is_empty() => {
                let max = self.models[self.pick[ui::PICK]].max_context;
                let now = CONTEXTS.iter().rposition(|c| *c <= self.config.context).unwrap_or(0);
                let to = if code == KeyCode::Right { now + 1 } else { now.saturating_sub(1) };
                if let Some(c) = CONTEXTS.get(to).filter(|c| to < now || **c <= max) {
                    self.config.context = *c;
                    self.remember();
                }
            }
            KeyCode::Enter if self.view == ui::PICK && !self.models.is_empty() => self.enter(sure),
            KeyCode::Enter if self.view == ui::USE => self.start_chat(),
            _ => {}
        }
        false
    }

    fn ask(&mut self, what: &'static str, question: &str) {
        self.sure = Some(what);
        self.say(question);
    }

    fn louder(&mut self, by: f32) {
        self.music.set_volume(self.music.volume + by);
        self.config.volume = self.music.volume;
        self.remember();
    }

    fn remember(&mut self) {
        if let Err(why) = store::save_config(&self.config) {
            self.trouble(why);
        }
    }

    fn enter(&mut self, sure: Option<&str>) {
        let model = self.models[self.pick[ui::PICK]].clone();
        if self.run.is_some() {
            self.say("One at a time: a model is already being tuned. Press 2 to watch it.");
        } else if self.llama.is_none() {
            self.trouble("The engine that runs models is missing. Press 4 and pick Engine to see how to add it.");
        } else if self.chat.is_some() && sure != Some("chat") {
            self.ask("chat", "This stops the model you're chatting with, so the times are fair. Press Enter again to go ahead.");
        } else if self.others_mib > BUSY_MIB && sure != Some("busy") {
            let used = help::gb(self.others_mib);
            let most = rig::programs(None).into_iter().max_by_key(|p| p.mib).map_or(String::new(), |p| format!(", {} the most", p.name));
            self.ask("busy", &format!("Other programs hold {used} of graphics memory{most}. Close games or AI apps for fair times, or press Enter to go anyway."));
        } else {
            let hog = rig::programs(None).into_iter().filter(|p| p.load >= forge::BUSY_LOAD).max_by(|a, b| a.load.total_cmp(&b.load));
            match hog {
                Some(p) if sure != Some("busy") => {
                    self.ask("busy", &format!("{} is using your graphics card right now. Close it for fair times, or press Enter again to go anyway.", p.name));
                }
                _ => self.begin(model),
            }
        }
    }

    fn begin(&mut self, model: Model) {
        self.chat = None;
        let context = self.context_for(&model);
        let forge = Forge::start(self.llama.clone().unwrap(), model.clone(), self.rig.clone(), context);
        self.run = Some(Run { model, plan: vec![], at: 0, phase: "", part: 0.0, live: vec![], trials: vec![], busy: None, since: Instant::now(), begun: Instant::now(), forge });
        self.view = ui::TUNE;
    }

    /// Take in what the forge reported since the last frame.
    fn listen(&mut self) {
        while let Some(run) = &mut self.run {
            let Ok(event) = run.forge.events.try_recv() else { break };
            match event {
                Event::Plan(plan) => run.plan = plan,
                Event::Step(n) => (run.at, run.part, run.live, run.busy, run.begun) = (n, 0.0, vec![], None, Instant::now()),
                Event::Phase(name, part) => (run.phase, run.part) = (name, part),
                Event::Busy(name) => run.busy = Some(name),
                Event::Live(speed) => run.live.push(speed),
                Event::Trial(t) => run.trials.push(t),
                Event::Done(outcome) => {
                    let model = run.model.clone();
                    self.run = None;
                    if let Err(why) = self.keep(&model, *outcome) {
                        self.trouble(why);
                    }
                    (self.view, self.pick[ui::USE]) = (ui::USE, 0);
                }
                Event::Failed(why) => {
                    self.run = None;
                    self.trouble(format!("It didn't work. {why}"));
                }
                Event::Cancelled => {
                    self.run = None;
                    self.say("Stopped. Nothing was saved.");
                }
            }
        }
        self.music.intensity(self.intensity());
    }

    /// Enter on a tuned model: start it, or open its chat page again.
    fn start_chat(&mut self) {
        let Some(saved) = self.mine().get(self.pick[ui::USE]).map(|s| (*s).clone()) else { return };
        if self.run.is_some() {
            return self.say("A model is being tuned. Wait until that's done, or both will be slow.");
        }
        if let Some(chat) = self.chat.as_ref().filter(|c| c.model == saved.model) {
            if chat.ready {
                let url = chat.url();
                self.open_browser(&url);
            }
            return;
        }
        self.chat = None; // stops the other one, there's room for one
        match Chat::start(saved.model, &saved.outcome.command) {
            Ok(chat) => self.chat = Some(chat),
            Err(why) => self.trouble(why),
        }
    }

    fn tend_chat(&mut self) {
        let Some(chat) = &mut self.chat else { return };
        match chat.check() {
            Ok(true) => {
                let url = chat.url();
                self.open_browser(&url);
            }
            Ok(false) => {}
            Err(why) => {
                self.chat = None;
                self.trouble(format!("The model stopped. {why}"));
            }
        }
    }

    fn open_browser(&mut self, url: &str) {
        let quiet = Stdio::null;
        match Command::new("xdg-open").arg(url).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn() {
            Ok(mut opener) => drop(thread::spawn(move || opener.wait())),
            Err(_) => self.say(format!("Your model is ready. Open {url} in your browser.")),
        }
    }

    /// Y on a tuned model: the command that starts it, ready to paste.
    fn copy(&mut self) {
        let Some(saved) = self.mine().get(self.pick[ui::USE]).map(|s| (*s).clone()) else { return };
        let name = saved.model.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        match store::save_launcher(&name, &saved.outcome.command).and_then(|path| store::copy(&store::shell(&path.to_string_lossy()))) {
            Ok(()) => self.say(format!("Copied. Paste it in a terminal to start the model, then open http://127.0.0.1:{}", forge::CHAT_PORT)),
            Err(why) => self.trouble(why),
        }
    }

    fn keep(&mut self, model: &Model, outcome: Outcome) -> Result<PathBuf, String> {
        let name = model.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let command = outcome.command.clone();
        store::save_result(&mut self.saved, Saved { model: model.path.clone(), rig: self.rig.clone(), outcome })?;
        store::save_launcher(&name, &command)
    }

    /// --tune: the same run, as plain lines of text.
    fn tune_plainly(&mut self, name: &str) -> Result<(), String> {
        let found: Vec<&Model> = self.models.iter().filter(|m| m.name.to_lowercase().contains(&name.to_lowercase())).collect();
        let model = match found[..] {
            [one] => one.clone(),
            [] => return Err(format!("no model matches {name} (try --list)")),
            _ => return Err(format!("{name} matches {} models:\n  {}", found.len(), found.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join("\n  "))),
        };
        let server = self.llama.clone().ok_or("llama-server not found (use --llama)")?;
        println!("Tuning {}", model.name);
        let mut plan = Vec::new();
        let forge = Forge::start(server, model.clone(), self.rig.clone(), self.context_for(&model));
        loop {
            if STOP.load(Relaxed) {
                forge.cancel();
            }
            match forge.events.recv_timeout(Duration::from_millis(300)) {
                Ok(Event::Plan(p)) => plan = p,
                Ok(Event::Step(n)) => println!("[{}/{}] {}", n + 1, plan.len(), plan[n]),
                Ok(Event::Trial(t)) => match t.speed {
                    Some(s) => println!("      writes {:.1} tok/s, reads {:.0} tok/s, {}{}", s.write, s.read, help::gb(s.vram_mib), if t.kept { "  KEPT" } else { "" }),
                    None => println!("      didn't start with this setting"),
                },
                Ok(Event::Busy(name)) => println!("      careful: {name} is using the graphics card too, so this time may be off"),
                Ok(Event::Done(o)) => {
                    println!("\n{}", help::verdict(&o));
                    if let Some(note) = help::disturbed(&o) {
                        println!("{note}");
                    }
                    println!("Start it with: {}", store::shell(&self.keep(&model, *o)?.to_string_lossy()));
                    return Ok(());
                }
                Ok(Event::Failed(why)) => return Err(why),
                Ok(Event::Cancelled) | Err(mpsc::RecvTimeoutError::Disconnected) => return Err("stopped".into()),
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
}
