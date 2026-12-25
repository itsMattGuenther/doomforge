//! The tuner. Starts llama-server with one group of settings at a time, measures how fast the
//! model reads and writes, and keeps a setting only when the gain is bigger than the noise, shows
//! up again on a fresh start with new questions, and passes the answer check.
//!
//! It only touches speed settings, never how the model picks its words. The exact wording can still
//! differ: llama.cpp rounds a little differently when it works in bigger groups.
use crate::{
    engine::Engine,
    exam::{self, Work},
    gguf::{Guesser, Model},
    http::{self, Question},
    rig::{self, Rig},
    store,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    collections::HashMap,
    fs::File,
    io,
    net::TcpListener,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Tokens per second, and what it took.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Speed {
    pub write: f64, // while answering
    pub read: f64,  // while taking in the prompt
    #[serde(default)]
    pub edit: f64, // while writing out a given text with a small change; 0: not timed
    pub vram_mib: u64,
    /// How far off `write` could be: its standard error over the rounds, 0.03 = 3%.
    pub noise: f64,
    #[serde(default)]
    pub free_mib: u64, // graphics memory still empty with the model loaded
}

/// One timed answer, kept so anyone can check the sums.
#[derive(Clone, Serialize, Deserialize)]
pub struct Timed {
    pub code: bool, // or else a story
    pub tokens: f64,
    pub ms: f64,
    pub guessed: u64,
    pub right: u64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Trial {
    pub label: String,
    pub args: Vec<String>,
    pub speed: Option<Speed>, // None: it couldn't run
    pub kept: bool,
    /// Another program that kept the graphics card busy during this test.
    #[serde(default)]
    pub busy: Option<String>,
    /// What went wrong, if it couldn't run.
    #[serde(default)]
    pub why: Option<String>,
    /// Right answers in the open-book quiz. Only the last race has one.
    #[serde(default)]
    pub quiz: Option<u32>,
    #[serde(default)]
    pub answers: Vec<Timed>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Outcome {
    pub context: u64,
    pub before: Speed,
    pub after: Speed,
    pub args: Vec<String>,
    pub trials: Vec<Trial>,
    pub command: Vec<String>,
    /// Applicable tests that this build of llama.cpp cannot start.
    #[serde(default)]
    pub unsupported: Vec<String>,
    /// Something the person should know about this result.
    #[serde(default)]
    pub note: Option<String>,
}

impl Outcome {
    /// Tests that couldn't run at all, so nobody knows how fast they would have been.
    pub fn unknown(&self) -> usize {
        self.unsupported.len() + self.trials.iter().filter(|t| t.speed.is_none()).count()
    }

    /// A fallback to stock is different from a clean comparison that found no gain.
    pub fn no_winner(&self) -> bool {
        self.args.is_empty() && (self.unknown() > 0 || self.note.is_some() || self.trials.len() <= 1
            || self.trials.iter().any(|t| t.busy.is_some() || t.why.is_some()))
    }

    pub fn stock_was_fastest(&self) -> bool {
        self.args.is_empty() && !self.no_winner()
    }

    /// Right answers before and after, when both took the quiz.
    pub fn quiz(&self) -> Option<(u32, u32)> {
        let of = |label: &str| self.trials.iter().find(|t| t.label == label).and_then(|t| t.quiz);
        Some((of(AGAIN)?, of(WINNER)?))
    }
}

/// A test in the plan, and how long it takes compared to the first one.
#[derive(Clone)]
pub struct Step {
    pub label: String,
    pub weight: f32,
}

pub enum Event {
    /// The tests to come. Sent again when a result changes the plan.
    Plan(Vec<Step>),
    /// Which test of the plan is starting, counted from 0.
    Step(usize),
    /// How many seconds a test of weight 1 will take on this PC.
    Pace(f32),
    /// What it's doing, and how far into the test that is, 0 to 1.
    Phase(&'static str, f32),
    Live(f64),
    /// Another program is using the graphics card right now.
    Busy(String),
    Trial(Trial),
    Done(Box<Outcome>),
    Failed(String),
    Cancelled,
}

pub const STOCK: &str = "stock settings";
pub const AGAIN: &str = "stock settings, again";
pub const WINNER: &str = "the winner, again";
pub const ECHO: &str = "reuse your own text";
pub const CACHE: &str = "keep the busiest experts close";
const PACK: &str = "pack the card tighter";
const BITES: &str = "bigger reading bites";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Cache,
    Memory,
    Threads,
    Batch,
    Helper,
    Echo,
}

struct Idea {
    kind: Kind,
    label: String,
    args: Vec<String>,
}

fn idea(kind: Kind, label: impl Into<String>, args: &[&str]) -> Idea {
    Idea { kind, label: label.into(), args: args.iter().map(|a| a.to_string()).collect() }
}

/// Splits settings into a flag and its value, if it has one.
pub fn settings(args: &[String]) -> Vec<&[String]> {
    let (mut out, mut rest) = (Vec::new(), args);
    while !rest.is_empty() {
        let (one, more) = rest.split_at(if rest.get(1).is_some_and(|v| !v.starts_with('-')) { 2 } else { 1 });
        out.push(one);
        rest = more;
    }
    out
}

/// Later settings replace earlier ones that use the same flag.
fn merge(base: &[String], extra: &[String]) -> Vec<String> {
    let extra = settings(extra);
    let kept = settings(base).into_iter().filter(|b| !extra.iter().any(|e| e[0] == b[0]));
    kept.chain(extra.iter().copied()).flatten().cloned().collect()
}

const GUESSING: [&str; 3] = ["--spec-type", "-md", "--spec-draft-n-max"];

impl Idea {
    /// The settings to try, on top of the best so far.
    fn on(&self, best: &[String]) -> Vec<String> {
        match self.kind {
            // one guesser at a time
            Kind::Helper => merge(&settings(best).into_iter().filter(|s| !GUESSING.contains(&s[0].as_str())).flatten().cloned().collect::<Vec<_>>(), &self.args),
            // this one works together with a real guesser
            Kind::Echo => match best.iter().position(|a| a == "--spec-type").and_then(|i| best.get(i + 1)) {
                Some(kind) => merge(best, &["--spec-type".into(), format!("{kind},{}", self.args[1])]),
                None => merge(best, &self.args),
            },
            _ => merge(best, &self.args),
        }
    }
}

/// How far ahead each kind of guesser may look, the usual choice first.
fn lengths(kind: &str) -> &'static [&'static str] {
    match kind {
        "draft-dflash" => &["3", "7", "15"],
        "draft-dspark" => &["3", "7"],
        _ => &["3", "2", "5"],
    }
}

/// What's worth trying. Reading comes first, because guessers make the times jumpy.
fn ideas(model: &Model, rig: &Rig, engine: &Engine, spills: bool) -> (Vec<Idea>, Vec<String>) {
    let mut out = Vec::new();
    if spills {
        if rig.gpu.is_some() {
            if model.experts > 0 {
                // mmap keeps it off a faster path that is reported to give wrong answers: llama.cpp issue 34508
                out.push(idea(Kind::Cache, CACHE, &["--moe-cache-fit", "-lm", "mmap"]));
            }
            out.push(idea(Kind::Memory, PACK, &["-fitt", "768"]));
        }
        for n in [rig.cores / 2, rig.cores * 3 / 4] {
            if n > 0 {
                out.push(idea(Kind::Threads, format!("{n} CPU workers"), &["-t", &n.to_string()]));
            }
        }
        out.push(idea(Kind::Batch, format!("{BITES} (1024)"), &["-ub", "1024"]));
    }
    out.push(idea(Kind::Batch, format!("{BITES} (2048)"), &["-ub", "2048"]));
    for guesser in &model.guessers {
        let (name, kind, file) = match guesser {
            Guesser::BuiltIn => ("built-in guesser", "draft-mtp", None),
            Guesser::File { path, kind } => ("guesser file", *kind, Some(path.to_string_lossy())),
        };
        for n in lengths(kind) {
            let mut args = vec!["--spec-type", kind, "--spec-draft-n-max", n];
            args.extend(file.iter().flat_map(|f| ["-md", f]));
            out.push(idea(Kind::Helper, format!("{name}, {n} ahead"), &args));
        }
    }
    out.push(idea(Kind::Echo, ECHO, &["--spec-type", "ngram-mod"]));
    let (supported, skipped): (Vec<_>, Vec<_>) = out.into_iter().partition(|i| engine.takes(&i.args));
    (supported, skipped.into_iter().map(|i| i.label).collect())
}

/// This model has a guesser, but the engine is too old to use it.
pub fn too_old_for(model: &Model, engine: &Engine) -> bool {
    !model.guessers.is_empty() && !ideas(model, &Rig::default(), engine, false).0.iter().any(|i| i.kind == Kind::Helper)
}

/// Every test: stock, the ideas that are left, then the last race.
fn plan(done: &[Trial], ideas: &[Idea]) -> Vec<Step> {
    let step = |label: &str, weight| Step { label: label.into(), weight };
    let mut out: Vec<Step> = done.iter().map(|t| step(&t.label, weight(&t.args))).collect();
    if done.is_empty() {
        out.push(step(STOCK, 1.0));
    }
    let guesses = ideas.iter().any(|i| i.kind == Kind::Helper);
    out.extend(ideas.iter().map(|i| step(&i.label, if i.kind == Kind::Echo && guesses { 2.0 } else { weight(&i.args) })));
    out.extend([step(AGAIN, 1.8), step(WINNER, if guesses { 2.8 } else { 1.8 })]);
    out
}
fn weight(args: &[String]) -> f32 {
    if rounds(args) > ROUNDS { 2.0 } else { 1.0 }
}

const ROUNDS: u32 = 2;
/// Guessers do better on one text than on another, so they need more rounds for a fair average.
fn rounds(args: &[String]) -> u32 {
    let guesses = |a: &String| a.starts_with("draft-");
    if args.iter().any(guesses) { ROUNDS * 3 } else { ROUNDS }
}

/// Two speeds closer than this can't be told apart: twice the combined timing error, at least 3%.
fn margin(a: &Speed, b: &Speed) -> f64 {
    (2.0 * a.noise.hypot(b.noise)).max(0.03)
}

/// Is `new` really faster than `old`, beyond the noise? Faster reading or editing must not cost writing speed.
fn wins(new: &Speed, old: &Speed, kind: Kind) -> bool {
    let holds = new.write >= old.write * (1.0 - margin(new, old));
    let (writes, reads) = (new.write > old.write * (1.0 + margin(new, old)), new.read > old.read * 1.10 && holds);
    match kind {
        Kind::Batch => reads,
        // it speeds up both, and reading often shows it first
        Kind::Cache => writes || reads,
        Kind::Echo => old.edit > 0.0 && new.edit > old.edit * 1.3 && holds,
        _ => writes,
    }
}

/// The last race: a clear gain in anything it was kept for is enough.
fn proven(new: &Speed, old: &Speed, gains: &[Kind]) -> bool {
    wins(new, old, Kind::Helper) || gains.iter().any(|g| wins(new, old, *g))
}

/// Why a test was kept or dropped, in a few words.
pub fn reason(i: usize, trials: &[Trial]) -> String {
    let t = &trials[i];
    let Some(speed) = &t.speed else { return "couldn't run".into() };
    if t.busy.is_some() {
        return "disturbed: dropped".into();
    }
    if t.label.starts_with(STOCK) && t.why.is_some() {
        return "check incomplete".into();
    }
    if t.label.starts_with(STOCK) {
        return "the one to beat".into();
    }
    if t.label == WINNER {
        if trials[..i].last().is_some_and(|stock| stock.label == AGAIN && (stock.busy.is_some() || stock.why.is_some())) {
            return "no fair comparison".into();
        }
        return if t.kept { "won again: KEPT" } else if t.why.is_some() { "failed the check" } else { "lost the rematch" }.into();
    }
    let best = trials[..i].iter().rev().find(|t| t.kept).unwrap_or(&trials[0]).speed.as_ref();
    let Some(best) = best else { return String::new() };
    let (change, noise) = (speed.write / best.write - 1.0, margin(speed, best));
    if t.label.starts_with(BITES) {
        return if t.kept { "reads faster: KEPT" } else if change < -noise { "writes slower" } else { "reads no faster" }.into();
    }
    if t.label == ECHO {
        return if t.kept { "edits faster: KEPT" } else { "no help" }.into();
    }
    match t.kept {
        true => "faster: KEPT".into(),
        false if change < -noise => "slower: dropped".into(),
        // say what is known and what isn't, instead of calling it a loss
        false => format!("{:+.0}% ±{:.0}%: can't tell", change * 100.0, noise * 100.0),
    }
}

fn average(a: &Speed, b: &Speed) -> Speed {
    let mean = |f: fn(&Speed) -> f64| (f(a) + f(b)) / 2.0;
    Speed { write: mean(|s| s.write), read: mean(|s| s.read), edit: mean(|s| s.edit), noise: a.noise.hypot(b.noise) / 2.0, ..a.clone() }
}

pub struct Forge {
    pub events: Receiver<Event>,
    job: Arc<Job>,
    thread: Option<JoinHandle<()>>,
}

struct Job {
    engine: Engine,
    model: Model,
    rig: Rig,
    context: u64,
    work: OnceLock<Work>, // how much to do in each test, decided once this PC's pace is known
    stop: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Forge {
    pub fn start(engine: Engine, model: Model, rig: Rig, context: u64) -> Forge {
        let (tx, events) = channel();
        let job = Arc::new(Job { engine, model, rig, context, work: OnceLock::new(), stop: AtomicBool::new(false), child: Mutex::new(None) });
        let worker = job.clone();
        let thread = thread::spawn(move || {
            let last = match worker.tune(&tx) {
                Ok(outcome) => Event::Done(Box::new(outcome)),
                Err(_) if worker.stop.load(Ordering::SeqCst) => Event::Cancelled,
                Err(why) => Event::Failed(why),
            };
            worker.kill();
            let _ = tx.send(last);
        });
        Forge { events, job, thread: Some(thread) }
    }

    pub fn cancel(&self) {
        self.job.stop.store(true, Ordering::SeqCst);
        self.job.kill();
    }
}

impl Drop for Forge {
    fn drop(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// How one test should go.
struct Test<'a> {
    args: &'a [String],
    last: bool, // the last race: new questions, then the check of its answers
}

/// What came out of it.
#[derive(Default)]
struct Report {
    speed: Option<Speed>,
    why: Option<String>, // it couldn't run, or broke down during the check
    busy: Option<String>,
    quiz: Option<u32>,
    answers: Vec<Timed>,
}

impl Job {
    fn kill(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn tune(&self, tx: &Sender<Event>) -> Result<Outcome, String> {
        let mut trials: Vec<Trial> = Vec::new();
        let _ = tx.send(Event::Plan(plan(&[], &ideas(&self.model, &self.rig, &self.engine, false).0)));
        let retries = Cell::new(2);
        let run = |step: usize, test: Test| -> Result<Report, String> {
            loop {
                let _ = tx.send(Event::Step(step));
                let result = self.measure(&test, tx);
                if self.stop.load(Ordering::SeqCst) {
                    return Err("stopped".into());
                }
                // Something got in the way, so that time isn't fair. Don't keep trying: it may be there to stay.
                if result.busy.is_some() && retries.get() > 0 {
                    retries.set(retries.get() - 1);
                    continue;
                }
                return Ok(result);
            }
        };
        let record = |trials: &mut Vec<Trial>, label: &str, args: &[String], r: &Report, kept: bool| {
            let trial = Trial {
                label: label.into(),
                args: args.to_vec(),
                speed: r.speed.clone(),
                kept,
                busy: r.busy.clone(),
                why: r.why.clone(),
                quiz: r.quiz,
                answers: r.answers.clone(),
            };
            trials.push(trial.clone());
            let _ = tx.send(Event::Trial(trial));
        };

        let mut stock = run(0, Test { args: &[], last: false })?;
        // Do not let a disturbed baseline replace an earlier, usable result.
        if let Some(name) = &stock.busy {
            return Err(format!("{name} kept using the graphics card during the stock test. Close it and tune again."));
        }
        let Some(first) = &stock.speed else { return Err(stock.why.unwrap_or_default()) };
        // When a model doesn't fit, llama.cpp fills the card up to about 1 GB and leaves the rest outside.
        let outside = self.model.size / 1024 / 1024 > first.vram_mib * 97 / 100;
        let spills = !self.rig.shared && (self.rig.gpu.is_none() || (outside && first.free_mib < 2560));
        let unsteady = |r: &mut Report| {
            if let Some(s) = r.speed.as_mut().filter(|_| spills) {
                s.noise = s.noise.max(START_NOISE);
            }
        };
        unsteady(&mut stock);
        record(&mut trials, STOCK, &[], &stock, false);
        let first = stock.speed.unwrap_or_default();

        let (mut best, mut args, mut gains) = (first.clone(), Vec::new(), Vec::new());
        let (mut todo, unsupported) = ideas(&self.model, &self.rig, &self.engine, spills);
        while !todo.is_empty() {
            let _ = tx.send(Event::Plan(plan(&trials, &todo)));
            let idea = todo.remove(0);
            let trying = idea.on(&args);
            let mut result = run(trials.len(), Test { args: &trying, last: false })?;
            unsteady(&mut result);
            // a disturbed time proves nothing, so it can't win
            let kept = result.busy.is_none() && result.speed.as_ref().is_some_and(|s| wins(s, &best, idea.kind));
            record(&mut trials, &idea.label, &trying, &result, kept);
            if kept {
                let edit = best.edit;
                best = result.speed.unwrap_or_default();
                if best.edit == 0.0 {
                    best.edit = edit; // not timed again when nothing about it changed
                }
                args = trying;
                gains.push(idea.kind);
                if idea.kind == Kind::Cache {
                    // it picks these by itself
                    todo.retain(|i| ![Kind::Memory, Kind::Threads, Kind::Batch].contains(&i.kind));
                }
            }
        }

        // A gain has to hold on a fresh start of both, with new questions, or it was luck.
        let (mut before, mut after, mut note) = (first.clone(), first.clone(), None);
        if !args.is_empty() {
            let _ = tx.send(Event::Plan(plan(&trials, &[])));
            retries.set(2); // this one decides, so it gets its own second chances
            let mut old = run(trials.len(), Test { args: &[], last: true })?;
            unsteady(&mut old);
            record(&mut trials, AGAIN, &[], &old, false);
            let mut new = run(trials.len(), Test { args: &args, last: true })?;
            unsteady(&mut new);
            let mut holds = false;
            // Never publish a disturbed stock time. The initial stock run was clean.
            if let Some(o) = old.speed.as_ref().filter(|_| old.busy.is_none()) {
                before = o.clone();
                if let Some(n) = &new.speed {
                    after = n.clone();
                    holds = proven(n, o, &gains) && proven(&average(&best, n), &average(&first, o), &gains);
                }
            }
            if let Some(name) = old.busy.as_ref().or(new.busy.as_ref()) {
                note = Some(format!("{name} was using your graphics card during the last race. That isn't fair, so nothing was kept. Close it and tune again."));
                holds = false;
            } else if let Some(why) = &old.why {
                note = Some(format!("Stock couldn't finish the last race. Try again. {why}"));
                holds = false;
            } else if let Some(why) = &new.why {
                note = Some(format!("The faster setting couldn't finish the last race. {why}"));
                holds = false;
            } else if let Some(problem) = worse(old.quiz, new.quiz) {
                new.why = Some(problem.clone());
                note = Some(problem);
                holds = false;
            }
            record(&mut trials, WINNER, &args, &new, holds);
            if !holds {
                after = before.clone();
                args.clear();
            }
        }
        if too_old_for(&self.model, &self.engine) {
            note.get_or_insert_with(|| "This model has a guesser, but your llama.cpp is too old to use it. Update llama.cpp and tune again.".into());
        }
        let command = self.engine.line(&self.model.path, self.context, &args, CHAT_PORT);
        Ok(Outcome { context: self.context, before, after, args, trials, command, unsupported, note })
    }

    /// Start the server with these settings, time it, stop it. Also says who else used the card meanwhile.
    fn measure(&self, test: &Test, tx: &Sender<Event>) -> Report {
        let done = AtomicBool::new(false);
        let mut result = Report::default();
        thread::scope(|scope| {
            let watch = scope.spawn(|| self.watch_others(&done, tx));
            if let Err(why) = self.measure_inner(test, tx, &mut result) {
                result.why = Some(why);
            }
            done.store(true, Ordering::SeqCst);
            result.busy = watch.join().unwrap_or(None);
        });
        self.kill();
        if result.why.is_some() {
            // the next test starts a new log, so keep this one for finding out what went wrong
            let _ = std::fs::rename(store::data_dir().join("llama-server.log"), store::data_dir().join("last-failure.log"));
        }
        result
    }

    /// Looks every second for other programs that work the card hard or grab a lot of its memory.
    fn watch_others(&self, done: &AtomicBool, tx: &Sender<Event>) -> Option<String> {
        if self.rig.gpu.is_none() {
            return None;
        }
        let at_first = rig::programs(None);
        let mut work: HashMap<String, f64> = HashMap::new();
        let (mut looks, mut busy) = (0, None);
        while !done.load(Ordering::SeqCst) {
            for _ in 0..10 {
                thread::sleep(Duration::from_millis(100));
                if done.load(Ordering::SeqCst) {
                    return busy;
                }
            }
            let ours = self.child.lock().unwrap().as_ref().map(|c| c.id());
            looks += 1;
            for p in rig::programs(ours) {
                let had = at_first.iter().filter(|q| q.name == p.name).map(|q| q.mib).sum::<u64>();
                let total = work.entry(p.name.clone()).or_default();
                *total += p.load;
                // a short burst of work is just a window being drawn, so go by the average
                let average = *total / looks as f64;
                if busy.is_none() && ((looks >= 5 && average >= BUSY_LOAD) || p.mib > had + BUSY_GRAB_MIB) {
                    let _ = tx.send(Event::Busy(p.name.clone()));
                    busy = Some(p.name);
                }
            }
        }
        busy
    }

    fn measure_inner(&self, test: &Test, tx: &Sender<Event>, out: &mut Report) -> Result<(), String> {
        let phase = |name, part| drop(tx.send(Event::Phase(name, part)));
        phase("Loading the model", 0.0);
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let log_path = store::data_dir().join("llama-server.log");
        std::fs::create_dir_all(store::data_dir()).map_err(|e| e.to_string())?;
        let used = |rig: &Rig| rig.gauges().and_then(|g| g.used_mib).unwrap_or(0);
        let used_before = used(&self.rig);
        let pid = {
            let mut slot = self.child.lock().unwrap();
            if self.stop.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let child = spawn(&self.engine.line(&self.model.path, self.context, test.args, port), &self.engine.env, &log_path)?;
            let pid = child.id();
            *slot = Some(child);
            pid
        };
        let begun = Instant::now();
        loop {
            thread::sleep(Duration::from_millis(250));
            let gone = match self.child.lock().unwrap().as_mut() {
                Some(child) => child.try_wait().map_or(true, |s| s.is_some()),
                None => true,
            };
            if gone || begun.elapsed() > Duration::from_secs(900) {
                return Err(why(&log_path));
            }
            if http::healthy(port) {
                break;
            }
        }
        let loading = begun.elapsed().as_secs_f32();
        phase("Warming up", 0.2);
        let question = |prompt, tokens, seed| Question { prompt, tokens, seed, temperature: 0.8, fill: true, remember: false };
        let practice = format!("{}\n{}", exam::notes(exam::SMALL.notes), exam::STORY);
        let t = http::ask(port, &question(&practice, 24, 1), &mut |_| {})?;
        let work = *self.work.get_or_init(|| {
            let pace = |work: Work| {
                let reading = 2.0 * ROUNDS as f64 * t.read_ms * work.notes as f64 / exam::SMALL.notes as f64;
                let writing = 2.0 * ROUNDS as f64 * t.write_ms * work.tokens as f64 / t.write_n;
                loading + ((reading + writing) / 1000.0) as f32
            };
            // a slow PC gets shorter tests, or this would take all night
            let work = if pace(exam::FULL) > 120.0 { exam::SMALL } else { exam::FULL };
            let _ = tx.send(Event::Pace(pace(work)));
            work
        });
        let now = used(&self.rig);
        let vram_mib = rig::vram_of(pid).unwrap_or(now.saturating_sub(used_before));
        let free_mib = self.rig.vram_mib.saturating_sub(now);

        // Each round writes a story and some code: guessers do better on one than the other.
        let jobs = ["Timing a story", "Timing some code"];
        let prompts = exam::prompts(work.notes, test.last).map(|p| http::as_chat(port, &p));
        let rounds = rounds(test.args);
        let (mut each, mut read_tokens, mut read_ms) = (Vec::new(), 0.0, 0.0);
        let end = if test.last { 0.6 } else { 0.95 };
        for round in 0..rounds {
            let (mut tokens, mut ms) = (0.0, 0.0);
            for (i, prompt) in prompts.iter().enumerate() {
                phase(jobs[i], 0.25 + (end - 0.25) * (round * 2 + i as u32) as f32 / (rounds * 2) as f32);
                let seed = round + if test.last { 107 } else { 7 };
                // reading takes the same time every time, so later rounds may skip it
                let again = round >= ROUNDS;
                let t = http::ask(port, &Question { remember: again, ..question(prompt, work.tokens, seed) }, &mut |speed| drop(tx.send(Event::Live(speed))))?;
                tokens += t.write_n;
                ms += t.write_ms;
                if !again {
                    read_tokens += t.read_n;
                    read_ms += t.read_ms;
                }
                out.answers.push(Timed { code: i == 1, tokens: t.write_n, ms: t.write_ms, guessed: t.guessed, right: t.right });
            }
            each.push(tokens / ms * 1000.0);
        }
        // only a guesser can make editing faster than writing something new
        let mut edit = 0.0;
        if test.args.is_empty() || test.args.iter().any(|a| a == "--spec-type") {
            phase("Editing a program", end);
            let t = http::ask(port, &Question { temperature: 0.0, fill: false, ..question(&exam::edit(test.last), work.tokens * 2, 1) }, &mut |s| drop(tx.send(Event::Live(s))))?;
            edit = t.write_n / t.write_ms * 1000.0;
        }
        let (write, noise) = settle(&each);
        let speed = Speed { write, read: read_tokens / read_ms * 1000.0, edit, vram_mib, noise, free_mib };
        if !(speed.write.is_finite() && speed.read.is_finite()) {
            return Err("the server sent no timings".into());
        }
        out.speed = Some(speed);
        if test.last {
            self.check(port, work, &log_path, out, &phase)?;
        }
        Ok(())
    }

    /// Fast but wrong is worthless: a quiz with known answers, then one long answer to see if it stays up.
    fn check(&self, port: u16, work: Work, log: &Path, out: &mut Report, phase: &dyn Fn(&'static str, f32)) -> Result<(), String> {
        fn steady(prompt: &str, tokens: u32, fill: bool) -> Question<'_> {
            Question { prompt, tokens, seed: 1, temperature: 0.0, fill, remember: true }
        }
        let mut right = 0;
        for i in 0..exam::SHEETS {
            phase("Checking its answers", 0.65 + 0.04 * i as f32);
            let sheet = exam::sheet(i, work.notes);
            let answer = http::ask(port, &steady(&sheet, 130, false), &mut |_| {}).map_err(|_| why(log))?;
            right += exam::grade(i, work.notes, &answer.text);
        }
        out.quiz = Some(right);
        phase("One long answer", 0.9);
        let essay = http::as_chat(port, exam::STORY);
        http::ask(port, &steady(&essay, work.essay, true), &mut |_| {}).map_err(|_| format!("It broke down during a long answer. {}", why(log)))?;
        Ok(())
    }
}

/// Did the winner get clearly more wrong? One or two answers more or less is chance.
fn worse(stock: Option<u32>, winner: Option<u32>) -> Option<String> {
    let (Some(stock), Some(winner)) = (stock, winner) else {
        return Some("The quiz didn't finish for both settings. Tune again to check the answers.".into());
    };
    let text = format!("A faster setting turned up, but it got only {winner} of {} quiz questions right, and stock got {stock}. Fast and wrong is no use, so it's out.", exam::QUESTIONS);
    (winner + 3 <= stock).then_some(text)
}

/// Start a server, with its output in a log file.
fn spawn(line: &[String], env: &[(String, String)], log: &Path) -> Result<Child, String> {
    let start = || -> io::Result<Child> {
        let log = File::create(log)?;
        let mut command = Command::new(&line[0]);
        command.args(&line[1..]).envs(env.iter().cloned()).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
        let parent = std::process::id();
        // If DOOMFORGE dies, the kernel stops the server too. No model left hogging the card.
        unsafe {
            command.pre_exec(move || {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                if libc::getppid() as u32 != parent {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            });
        }
        command.spawn()
    };
    start().map_err(|e| format!("couldn't start {}: {e}", line[0]))
}

/// A tuned model, running so you can chat with it.
pub struct Chat {
    pub model: PathBuf,
    pub ready: bool,
    child: Child,
    port: u16,
    checked: Instant,
}

pub const CHAT_PORT: u16 = 8080;

impl Chat {
    /// Call from the main thread: the server lives as long as the thread that started it.
    pub fn start(model: PathBuf, engine: &Engine, line: &[String]) -> Result<Chat, String> {
        if TcpListener::bind(("127.0.0.1", CHAT_PORT)).is_err() {
            return Err(format!("Something else is already using port {CHAT_PORT}, maybe another model. Close it first."));
        }
        let child = spawn(line, &engine.env, &chat_log())?;
        Ok(Chat { model, ready: false, child, port: CHAT_PORT, checked: Instant::now() })
    }

    /// True once, when the model has just become ready. An error means it stopped.
    pub fn check(&mut self) -> Result<bool, String> {
        if self.checked.elapsed() < Duration::from_millis(400) {
            return Ok(false);
        }
        self.checked = Instant::now();
        if self.child.try_wait().map_or(true, |s| s.is_some()) {
            return Err(why(&chat_log()));
        }
        let was = self.ready;
        self.ready = was || http::healthy(self.port);
        Ok(self.ready && !was)
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn chat_log() -> PathBuf {
    store::data_dir().join("chat-server.log")
}

/// When a model doesn't fit, how much of it lands on the card changes a little with every start, and the speed with it.
const START_NOISE: f64 = 0.028;
/// Another program takes at least this much of the card's work, in percent: the times may be off.
pub const BUSY_LOAD: f64 = 10.0;
/// Or it takes this much more memory during a test.
const BUSY_GRAB_MIB: u64 = 512;

/// The average of the rounds, and its standard error as a share of it.
fn settle(rounds: &[f64]) -> (f64, f64) {
    let n = rounds.len() as f64;
    let mean = rounds.iter().sum::<f64>() / n;
    let spread = rounds.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, (spread / n).sqrt() / mean)
}

/// The most useful line of the server's log.
fn why(log: &Path) -> String {
    let text = std::fs::read(log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let telling = lines.iter().find(|l| l.contains("error") || l.contains("failed") || l.contains("invalid"));
    format!("llama-server stopped: {}", telling.or(lines.last()).unwrap_or(&"it said nothing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::knowing;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    fn speed(write: f64, read: f64) -> Speed {
        Speed { write, read, ..Speed::default() }
    }

    #[test]
    fn later_settings_replace_earlier_ones() {
        assert_eq!(merge(&args("-t 8 -ub 1024"), &args("-ub 2048")), args("-t 8 -ub 2048"));
        assert_eq!(merge(&[], &args("-t 8")), args("-t 8"));
        // one of these has no value
        assert_eq!(merge(&args("--moe-cache-fit -lm mmap"), &args("-lm none -t 8")), args("--moe-cache-fit -lm none -t 8"));
    }

    #[test]
    fn guessers_take_turns_but_echo_joins_in() {
        let helper = idea(Kind::Helper, "", &["--spec-type", "draft-mtp", "--spec-draft-n-max", "3"]);
        let best = args("-ub 2048 --spec-type draft-dflash --spec-draft-n-max 7 -md /a.gguf");
        assert_eq!(helper.on(&best), args("-ub 2048 --spec-type draft-mtp --spec-draft-n-max 3"));
        let echo = idea(Kind::Echo, "", &["--spec-type", "ngram-mod"]);
        assert_eq!(echo.on(&[]), args("--spec-type ngram-mod"));
        assert!(echo.on(&best).contains(&"draft-dflash,ngram-mod".to_string()));
        assert_eq!(rounds(&echo.on(&best)), 6);
        assert_eq!(rounds(&echo.on(&[])), 2);
    }

    #[test]
    fn only_what_the_engine_knows_is_tried() {
        let new = knowing("--spec-type draft-mtp ngram-mod --spec-draft-n-max -ub -t -fitt --moe-cache-fit -lm");
        let old = knowing("--spec-type ngram-mod -ub -t -fitt");
        let model = Model { guessers: vec![Guesser::BuiltIn], experts: 8, ..Model::default() };
        let rig = Rig { gpu: Some("card".into()), cores: 8, ..Rig::default() };
        let labels = |engine, spills| ideas(&model, &rig, engine, spills).0.into_iter().map(|i| i.label).collect::<Vec<_>>();
        assert_eq!(labels(&new, false), ["bigger reading bites (2048)", "built-in guesser, 3 ahead", "built-in guesser, 2 ahead", "built-in guesser, 5 ahead", ECHO]);
        assert_eq!(labels(&old, true), [PACK, "4 CPU workers", "6 CPU workers", "bigger reading bites (1024)", "bigger reading bites (2048)", ECHO]);
        assert_eq!(labels(&new, true)[0], CACHE);
        assert!(too_old_for(&model, &old) && !too_old_for(&model, &new));
    }

    #[test]
    fn small_gains_are_noise() {
        assert!(!wins(&speed(102.0, 1.0), &speed(100.0, 1.0), Kind::Helper));
        assert!(wins(&speed(104.0, 1.0), &speed(100.0, 1.0), Kind::Helper));
        // a 12% gain means nothing when the times are 10% off
        assert!(!wins(&Speed { noise: 0.10, ..speed(112.0, 1.0) }, &speed(100.0, 1.0), Kind::Helper));
        // a lucky first time doesn't survive a rematch that shows nothing
        let shaky = |write| Speed { noise: START_NOISE, ..speed(write, 100.0) };
        assert!(!wins(&shaky(146.7), &shaky(136.0), Kind::Memory));
        assert!(!proven(&shaky(136.3), &shaky(136.6), &[Kind::Memory]));
        assert!(proven(&Speed { read: 250.0, ..shaky(136.3) }, &shaky(136.6), &[Kind::Batch]));
        assert!(!proven(&Speed { read: 250.0, ..shaky(136.3) }, &shaky(136.6), &[Kind::Memory]));
        // faster reading doesn't count when it costs writing speed
        assert!(wins(&speed(99.0, 120.0), &speed(100.0, 100.0), Kind::Batch));
        // seen on a 4090: writing was too shaky to call, but reading more than doubled
        assert!(wins(&Speed { read: 240.0, ..shaky(162.2) }, &shaky(139.6), Kind::Cache));
        assert!(!wins(&Speed { read: 240.0, ..shaky(100.0) }, &shaky(139.6), Kind::Cache));
        assert!(!wins(&shaky(139.0), &shaky(139.6), Kind::Cache));
        assert!(!wins(&speed(90.0, 120.0), &speed(100.0, 100.0), Kind::Batch));
        let edits = |write, edit| Speed { edit, ..speed(write, 1.0) };
        assert!(wins(&edits(100.0, 300.0), &edits(100.0, 100.0), Kind::Echo));
        assert!(!wins(&edits(80.0, 300.0), &edits(100.0, 100.0), Kind::Echo));
        assert!(!wins(&edits(100.0, 300.0), &edits(100.0, 0.0), Kind::Echo)); // nothing to compare with
        let (mean, off) = settle(&[90.0, 100.0, 110.0]);
        assert!((mean - 100.0).abs() < 1e-9 && (off - 0.0577).abs() < 1e-3);
    }

    #[test]
    fn wrong_answers_cost_the_win() {
        assert!(worse(Some(58), Some(55)).is_some());
        assert!(worse(Some(58), Some(56)).is_none());
        assert!(worse(Some(30), Some(10)).is_some());
        assert!(worse(None, Some(10)).is_some());
    }

    #[test]
    fn every_test_gets_a_reason() {
        let t = |label: &str, write: f64, kept| Trial { label: label.into(), speed: Some(speed(write, 1.0)), kept, ..Trial::default() };
        let all = [
            t(STOCK, 50.0, false),
            t("built-in guesser, 3 ahead", 80.0, true),
            t("built-in guesser, 5 ahead", 81.0, false),
            t("bigger reading bites (1024)", 60.0, false),
            t("bigger reading bites (2048)", 80.0, false),
            Trial { speed: None, ..t("8 CPU workers", 0.0, false) },
            t(ECHO, 80.0, false),
            t(WINNER, 80.0, true),
        ];
        let said: Vec<_> = (0..all.len()).map(|i| reason(i, &all)).collect();
        assert_eq!(said, ["the one to beat", "faster: KEPT", "+1% ±3%: can't tell", "writes slower", "reads no faster", "couldn't run", "no help", "won again: KEPT"]);
    }
}
