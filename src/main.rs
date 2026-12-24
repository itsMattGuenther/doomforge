//! DOOMFORGE: tunes local AI models to the machine it runs on.
mod apps;
#[cfg_attr(not(feature = "sound"), path = "silence.rs")]
mod audio;
mod check;
mod engine;
mod exam;
mod forge;
mod fx;
mod gguf;
mod help;
mod http;
mod plain;
mod rig;
mod store;
mod theme;
mod ui;

use check::Running;
use engine::Engine;
use forge::{Chat, Event, Forge, Outcome, Step, Trial};
use gguf::{Found, Model};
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

  --models DIR     one more place to look for .gguf models (remembered; can be repeated)
  --llama DIR      the folder with llama.cpp's llama-server (remembered)
  --context N      how many tokens the model keeps in mind
  --music DIR      your own tracks, named 0-... (calm) to 4-... (heaviest)
  --no-music       start muted
  --no-fx          no old-monitor effects

Without the screens:

  --list           print the models it finds
  --check          look at the models other apps are running, and what slows them down
  --tune NAME      tune the model whose name contains NAME
  --results        print what was tuned on this machine
  --apps NAME      how to use a tuned model in other apps
  --keep on|off    keep tuned models available to other apps, also after a restart
  --anyway         with --tune: don't stop for something that looks wrong
  --json           with any of these: print JSON
  --skill          print the guide that teaches AI tools to use DOOMFORGE";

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
    pub plan: Vec<Step>,
    pub at: usize, // which test is running
    pub phase: &'static str,
    pub part: f32, // how much of this test is done
    pub live: Vec<f64>,
    pub trials: Vec<Trial>,
    pub since: Instant,
    pub busy: Option<String>, // another program that's using the card during this test
    pace: Option<f32>,        // seconds for a test of weight 1
    begun: Instant,           // when this test started
    forge: Forge,
}

impl Run {
    pub fn label(&self) -> &str {
        self.plan.get(self.at).map_or("", |s| &s.label)
    }

    /// First judged by the practice run, then by how long the finished tests took.
    pub fn seconds_left(&self) -> Option<f32> {
        let weigh = |steps: &[Step]| steps.iter().map(|s| s.weight).sum::<f32>();
        let (done, left) = self.plan.split_at(self.at.min(self.plan.len()));
        let pace = if done.is_empty() { self.pace? } else { (self.begun - self.since).as_secs_f32() / weigh(done) };
        Some((weigh(left) * pace - self.begun.elapsed().as_secs_f32()).max(0.0))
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
    pub running: Vec<Running>, // models in other apps
    pub found: Found,
    pub engine: Option<Engine>,
    pub idle: Option<String>, // a graphics card the engine can't use
    pub saved: Vec<Saved>,
    pub run: Option<Run>,
    pub chat: Option<Chat>,
    pub kept: bool,  // tuned models stay available to other apps
    pub guide: bool, // showing how to use a model in other apps
    pub view: usize,
    pub pick: [usize; ui::VIEWS],
    pub notice: Option<Notice>,
    pub music: audio::Music,
    config: Config,
    sure: Vec<&'static str>, // what a second press of the same key confirms
    remote: bool,            // the person is somewhere else, over SSH
    paused: Option<apps::Paused>,
}

struct Options {
    config: Config,
    remember: bool,
    music: Option<PathBuf>,
    muted: bool,
    fx: bool,
    plain: plain::Plain,
}

fn options() -> Result<Option<Options>, String> {
    let config = store::load_config()?;
    let mut o = Options { config, remember: false, music: None, muted: false, fx: true, plain: plain::Plain::default() };
    let (mut args, mut models) = (env::args().skip(1), Vec::new());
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
                if !["llama-server", "llama"].iter().any(|name| dir.join(name).is_file()) {
                    return Err(format!("there is no llama-server in {}", dir.display()));
                }
                o.config.llama = Some(dir);
                o.remember = true;
            }
            "--music" => o.music = Some(value()?.into()),
            "--context" => o.config.context = value()?.parse().ok().filter(|n| *n >= CONTEXTS[0]).ok_or(format!("--context needs a number, at least {}", CONTEXTS[0]))?,
            "--tune" => o.plain.tune = Some(value()?),
            "--apps" => o.plain.apps = Some(value()?),
            "--keep" => o.plain.keep = Some(match value()?.as_str() { "on" => true, "off" => false, _ => return Err("--keep needs on or off".into()) }),
            "--list" => o.plain.list = true,
            "--check" => o.plain.check = true,
            "--results" => o.plain.results = true,
            "--json" => o.plain.json = true,
            "--anyway" => o.plain.anyway = true,
            "--no-music" => o.muted = true,
            "--no-fx" => o.fx = false,
            "--skill" => {
                print!("{}", include_str!("../skills/doomforge/SKILL.md"));
                return Ok(None);
            }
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
        o.remember = true;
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
    let found = gguf::scan(&store::places(&o.config.models));
    let engine = engine::find(o.config.llama.as_deref());
    // only now: a scan or an engine that hangs can still be stopped with Ctrl+C, and isn't remembered
    if o.remember {
        store::save_config(&o.config)?;
    }
    for signal in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
        unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    let music = o.music.clone().unwrap_or(store::data_dir().join("music"));
    let mut app = App {
        rig: Rig::detect(engine.as_ref()),
        gauges: None,
        others_mib: 0,
        running: vec![],
        found,
        idle: engine.as_ref().and_then(rig::idle_card),
        engine,
        saved: store::load_results()?,
        run: None,
        chat: None,
        kept: apps::on(),
        guide: false,
        view: ui::PICK,
        pick: [0; ui::VIEWS],
        notice: None,
        music: audio::Music::new(&music, o.config.volume),
        config: o.config,
        sure: vec![],
        remote: env::var_os("SSH_CONNECTION").is_some(),
        paused: None,
    };
    if o.plain.wanted() {
        return app.plainly(&o.plain);
    }
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err("the screens need a terminal (try --help for what works without one)".into());
    }
    let errors = quiet_stderr();
    // over SSH the music would play in the other room
    if app.config.music && !o.muted && !app.remote {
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

/// Looks at the graphics card and at other apps in the background: too slow for the screen.
fn watch(rig: Rig, models: Vec<Model>) -> Receiver<(Option<Gauges>, Vec<Running>)> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        while tx.send((rig.gauges(), check::running(&rig, &models))).is_ok() {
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
        let news = watch(self.rig.clone(), self.found.models.clone());
        let start = Instant::now();
        let mut closing: Option<Instant> = None;
        let mut dice = 0x9E3779B9u32;
        loop {
            for (gauges, running) in news.try_iter() {
                (self.gauges, self.running) = (gauges, running);
                if self.run.is_none() && self.chat.is_none() {
                    self.others_mib = gauges.and_then(|g| g.used_mib).unwrap_or(0);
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
                        let size = terminal.size()?;
                        // a window that's too small shows nothing, so nothing should happen unseen either
                        let blind = size.width < ui::MIN.0 || size.height < ui::MIN.1;
                        let quits = matches!(key.code, KeyCode::Char('q' | 'Q') | KeyCode::Esc);
                        if ctrl_c || ((!blind || quits) && self.key(key.code)) {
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

    pub fn model_at(&self, path: &Path) -> Option<&Model> {
        self.found.models.iter().find(|m| m.path == path)
    }

    /// Why a saved result may be out of date.
    pub fn stale(&self, s: &Saved) -> Option<String> {
        s.stale(self.engine.as_ref(), self.model_at(&s.model))
    }

    /// A model's friendly name, also when its file is gone.
    pub fn title_of(&self, path: &Path) -> String {
        let known = self.model_at(path).map(|m| m.title.clone());
        let named = || self.saved.iter().rev().find(|s| s.model == path && !s.name.is_empty()).map(|s| s.name.clone());
        known.or_else(named).unwrap_or_else(|| gguf::friendly(&path.file_stem().unwrap_or_default().to_string_lossy()))
    }

    fn say(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { bad: false, text: text.into() });
    }
    fn trouble(&mut self, text: impl Into<String>) {
        self.notice = Some(Notice { bad: true, text: text.into() });
    }

    /// True when the key means quit.
    fn key(&mut self, code: KeyCode) -> bool {
        let (sure, last) = (std::mem::take(&mut self.sure), ui::VIEWS - 1);
        self.notice = None;
        let code = if let KeyCode::Char(c) = code { KeyCode::Char(c.to_ascii_lowercase()) } else { code };
        match code {
            KeyCode::Char('q') | KeyCode::Esc => {
                if (self.run.is_none() && self.chat.is_none()) || sure.contains(&"quit") {
                    return true;
                }
                let what = if self.run.is_some() { "A model is being tuned" } else { "Your model is still running" };
                self.ask(sure, "quit", &format!("{what}. Press Q again to stop it and quit."));
            }
            KeyCode::Char('x') if self.run.is_some() => {
                if sure.contains(&"stop") {
                    self.run.as_ref().unwrap().forge.cancel();
                } else {
                    self.ask(sure, "stop", "Stop this run and lose its times? Press X again.");
                }
            }
            KeyCode::Char('x') if self.chat.take().is_some() => self.say("Stopped. Your graphics card is free again."),
            KeyCode::Char('y') if self.view == ui::USE => self.copy(),
            KeyCode::Char('a') if self.view == ui::USE => self.guide = !self.guide,
            KeyCode::Char('k') if self.view == ui::USE => self.keep_available(sure),
            KeyCode::Char(c @ '1'..='4') => self.view = c as usize - '1' as usize,
            KeyCode::Char('?' | '5') => self.view = ui::WORDS,
            KeyCode::Tab => self.view = if self.view == last { 0 } else { self.view + 1 },
            KeyCode::BackTab => self.view = if self.view == 0 { last } else { self.view - 1 },
            KeyCode::Char('m') if cfg!(not(feature = "sound")) => self.say("This is the build without music."),
            KeyCode::Char('m') => {
                self.music.toggle();
                self.config.music = self.music.playing();
                self.remember();
            }
            KeyCode::Char('+' | '=') => self.louder(0.1),
            KeyCode::Char('-') => self.louder(-0.1),
            KeyCode::Up | KeyCode::Down => {
                let len = [self.found.models.len(), 0, self.mine().len(), help::RIG_ROWS, help::GLOSSARY.len()][self.view];
                let pick = &mut self.pick[self.view];
                if len > 0 {
                    *pick = if code == KeyCode::Down { (*pick + 1) % len } else { (*pick + len - 1) % len };
                }
            }
            KeyCode::Left | KeyCode::Right if self.view == ui::PICK && !self.found.models.is_empty() => {
                let max = self.found.models[self.pick[ui::PICK]].max_context;
                let now = CONTEXTS.iter().rposition(|c| *c <= self.config.context).unwrap_or(0);
                let to = if code == KeyCode::Right { now + 1 } else { now.saturating_sub(1) };
                if let Some(c) = CONTEXTS.get(to).filter(|c| to < now || **c <= max) {
                    self.config.context = *c;
                    self.remember();
                }
            }
            KeyCode::Enter if self.view == ui::PICK && !self.found.models.is_empty() => self.enter(sure),
            KeyCode::Enter if self.view == ui::USE => self.start_chat(),
            _ => {}
        }
        false
    }

    fn ask(&mut self, mut sure: Vec<&'static str>, what: &'static str, question: &str) {
        sure.push(what);
        self.sure = sure;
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

    /// What may be wrong with tuning this model now, and a name for it. The worst comes first.
    fn doubts(&self, model: &Model) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        let Some(engine) = &self.engine else { return out };
        if let Some(card) = &self.idle {
            out.push(("idle", help::idle_card(card, engine)));
        }
        if forge::too_old_for(model, engine) {
            out.push(("old", "Your llama.cpp is too old for this model's guesser. Updating it first is probably your biggest win.".into()));
        }
        if rig::on_battery() {
            out.push(("battery", "You're on battery. That makes everything slower, and this will drain it. Plug in first.".into()));
        }
        if self.chat.is_some() {
            out.push(("chat", "This stops the model you're chatting with, so the times are fair.".into()));
        }
        let programs = rig::programs(None);
        if self.others_mib > BUSY_MIB && !self.rig.shared {
            let most = programs.iter().max_by_key(|p| p.mib).map_or(String::new(), |p| format!(", {} the most", p.name));
            out.push(("full", format!("Other programs hold {} of graphics memory{most}. Close games or AI apps for fair times.", help::gb(self.others_mib))));
        }
        if let Some(p) = programs.iter().filter(|p| p.load >= forge::BUSY_LOAD).max_by(|a, b| a.load.total_cmp(&b.load)) {
            out.push(("busy", format!("{} is using your graphics card right now. Close it for fair times.", p.name)));
        }
        out
    }

    fn enter(&mut self, sure: Vec<&'static str>) {
        let model = self.found.models[self.pick[ui::PICK]].clone();
        if self.run.is_some() {
            return self.say("One at a time: a model is already being tuned. Press 2 to watch it.");
        }
        if self.engine.is_none() {
            return self.trouble("The engine that runs models is missing. Press 4 and pick Engine to see how to add it.");
        }
        if let Some(gap) = &model.missing {
            return self.trouble(format!("This model isn't complete: {gap}. Download it again."));
        }
        match self.doubts(&model).into_iter().find(|d| !sure.contains(&d.0)) {
            Some((name, text)) => self.ask(sure, name, &format!("{text} Or press Enter again to go ahead.")),
            None => self.begin(model),
        }
    }

    fn begin(&mut self, model: Model) {
        let Some(engine) = self.engine.clone() else { return };
        self.chat = None;
        self.paused = apps::pause();
        let context = self.context_for(&model);
        let forge = Forge::start(engine, model.clone(), self.rig.clone(), context);
        let now = Instant::now();
        self.run = Some(Run { model, plan: vec![], at: 0, phase: "", part: 0.0, live: vec![], trials: vec![], busy: None, pace: None, since: now, begun: now, forge });
        self.view = ui::TUNE;
    }

    /// Take in what the forge reported since the last frame.
    fn listen(&mut self) {
        while let Some(run) = &mut self.run {
            let Ok(event) = run.forge.events.try_recv() else { break };
            match event {
                Event::Plan(plan) => run.plan = plan,
                Event::Pace(seconds) => run.pace = Some(seconds),
                Event::Step(n) => (run.at, run.part, run.live, run.busy, run.begun) = (n, 0.0, vec![], None, Instant::now()),
                Event::Phase(name, part) => (run.phase, run.part) = (name, part),
                Event::Busy(name) => run.busy = Some(name),
                Event::Live(speed) => run.live.push(speed),
                Event::Trial(t) => run.trials.push(t),
                Event::Done(outcome) => {
                    let model = run.model.clone();
                    self.run = None;
                    if let Err(why) = self.save(&model, *outcome) {
                        self.trouble(why);
                    }
                    (self.view, self.pick[ui::USE], self.guide) = (ui::USE, 0, false);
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
        if self.run.is_none() {
            self.paused = None;
        }
        self.music.intensity(self.intensity());
    }

    /// The tuned model that's picked on its page.
    fn picked(&self) -> Option<Saved> {
        self.mine().get(self.pick[ui::USE]).map(|s| (*s).clone())
    }

    /// The command that starts a tuned model, with the engine this PC has now.
    fn start_line(&self, s: &Saved) -> Result<(Engine, Vec<String>), String> {
        let engine = self.engine.clone().ok_or("The engine that runs models is missing. Press 4 and pick Engine.")?;
        if !engine.takes(&s.outcome.args) {
            return Err(format!("{} doesn't know these settings. Tune the model again.", engine.title()));
        }
        let line = engine.line(&s.model, s.outcome.context, &s.outcome.args, forge::CHAT_PORT);
        Ok((engine, line))
    }

    /// Enter on a tuned model: start it, or open its chat page again.
    fn start_chat(&mut self) {
        let Some(saved) = self.picked() else { return };
        if self.run.is_some() {
            return self.say("A model is being tuned. Wait until that's done, or both will be slow.");
        }
        if self.kept {
            // it's already there, and a second copy wouldn't fit on the card
            let name = apps::id(&saved.name);
            self.say(format!("Your models stay available at http://127.0.0.1:{}. Pick {name} on that page.", apps::PORT));
            return self.open_browser(apps::PORT);
        }
        if let Some(chat) = self.chat.as_ref().filter(|c| c.model == saved.model) {
            if chat.ready {
                self.open_browser(forge::CHAT_PORT);
            }
            return;
        }
        self.chat = None; // stops the other one, there's room for one
        match self.start_line(&saved).and_then(|(engine, line)| Chat::start(saved.model, &engine, &line)) {
            Ok(chat) => self.chat = Some(chat),
            Err(why) => self.trouble(why),
        }
    }

    /// K on the tuned models: keep them available to other apps, or stop doing that.
    fn keep_available(&mut self, sure: Vec<&'static str>) {
        if self.run.is_some() {
            return self.say("A model is being tuned. Do this when that's done.");
        }
        if self.mine().is_empty() {
            return self.say("Tune a model first.");
        }
        if !sure.contains(&"keep") {
            let question = if self.kept {
                "Other apps won't be able to use your tuned models anymore. Press K again to turn it off.".into()
            } else {
                format!("Other apps on this PC could then use your tuned models at http://127.0.0.1:{}, also after a restart. A model only loads when an app asks, and leaves the card after 5 quiet minutes. Press K again to turn it on.", apps::PORT)
            };
            return self.ask(sure, "keep", &question);
        }
        self.chat = None;
        match self.keep(!self.kept) {
            Ok(()) if self.kept => {
                self.guide = true;
                self.say("It's on. Here's how to use your tuned models in other apps. K turns it off again.");
            }
            Ok(()) => self.say("It's off. Your tuned models only run when you start them."),
            Err(why) => self.trouble(why),
        }
    }

    fn keep(&mut self, on: bool) -> Result<(), String> {
        if on {
            let engine = self.engine.as_ref().ok_or("The engine that runs models is missing.")?;
            apps::turn_on(engine, &self.mine())?;
        } else if self.kept {
            apps::turn_off()?;
        }
        self.kept = on;
        Ok(())
    }

    fn tend_chat(&mut self) {
        let Some(chat) = &mut self.chat else { return };
        match chat.check() {
            Ok(true) => self.open_browser(forge::CHAT_PORT),
            Ok(false) => {}
            Err(why) => {
                self.chat = None;
                self.trouble(format!("The model stopped. {why}"));
            }
        }
    }

    fn open_browser(&mut self, port: u16) {
        let url = format!("http://127.0.0.1:{port}");
        if self.remote {
            // the browser is on the person's own computer, so they need a way in
            let user = env::var("USER").unwrap_or("you".into());
            let host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            return self.say(format!("Your model is ready on this machine. On your own computer, run:  ssh -L {port}:127.0.0.1:{port} {user}@{}  and open {url} there.", host.trim()));
        }
        let quiet = Stdio::null;
        match Command::new("xdg-open").arg(&url).stdin(quiet()).stdout(quiet()).stderr(quiet()).spawn() {
            Ok(mut opener) => drop(thread::spawn(move || opener.wait())),
            Err(_) => self.say(format!("Your model is ready. Open {url} in your browser.")),
        }
    }

    /// Y on a tuned model: the command that starts it, ready to paste.
    fn copy(&mut self) {
        let Some(saved) = self.picked() else { return };
        match self.save_start(&saved).and_then(|path| store::copy(&store::shell(&path.to_string_lossy()))) {
            Ok(()) => self.say(format!("Copied. Paste it in a terminal to start the model, then open http://127.0.0.1:{}", forge::CHAT_PORT)),
            Err(why) => self.trouble(why),
        }
    }

    /// Writes the script that starts a tuned model without DOOMFORGE.
    fn save_start(&self, s: &Saved) -> Result<PathBuf, String> {
        let (engine, line) = self.start_line(s)?;
        let path = store::launcher(&self.title_of(&s.model), &s.model);
        store::save_launcher(&path, &engine, &line).map(|()| path)
    }

    /// Remembers a result, and gives it to everything that uses it.
    fn save(&mut self, model: &Model, outcome: Outcome) -> Result<PathBuf, String> {
        let when = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let engine = self.engine.as_ref().map(Engine::title).unwrap_or_default();
        let new = Saved { model: model.path.clone(), name: model.title.clone(), rig: self.rig.clone(), outcome, engine, size: model.size, when };
        store::save_result(&mut self.saved, new.clone())?;
        self.paused = None;
        if let Some(engine) = &self.engine {
            apps::refresh(engine, &self.mine())?;
        }
        self.save_start(&new)
    }
}
