//! The tuner. Starts llama-server with one group of settings at a time, measures how fast the
//! model reads and writes, and keeps a setting only when the gain is bigger than the noise and
//! shows up again on a fresh start.
//!
//! It only touches speed settings, never how the model picks its words. The exact wording can still
//! differ: llama.cpp rounds a little differently when it works in bigger groups.
use crate::{
    gguf::{Model, Speedup},
    rig::{self, Rig},
    store,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Speed {
    pub write: f64, // tokens per second while answering
    pub read: f64,  // tokens per second while taking in the prompt
    pub vram_mib: u64,
    /// How far off `write` could be: its standard error over the rounds, 0.03 = 3%.
    pub noise: f64,
    #[serde(default)]
    pub free_mib: u64, // graphics memory still empty with the model loaded
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Trial {
    pub label: String,
    pub args: Vec<String>,
    pub speed: Option<Speed>, // None: it didn't start
    pub kept: bool,
    /// Another program that kept the graphics card busy during this test.
    #[serde(default)]
    pub busy: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub context: u64,
    pub before: Speed,
    pub after: Speed,
    pub args: Vec<String>,
    pub trials: Vec<Trial>,
    pub command: Vec<String>,
}

pub enum Event {
    /// The tests to come. Sent again when the first result changes the plan.
    Plan(Vec<String>),
    /// Which test of the plan is starting, counted from 0.
    Step(usize),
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

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Helper,
    Memory,
    Threads,
    Batch,
}

struct Idea {
    kind: Kind,
    label: String,
    args: Vec<String>,
}

fn idea(kind: Kind, label: impl Into<String>, args: &[&str]) -> Idea {
    Idea { kind, label: label.into(), args: args.iter().map(|a| a.to_string()).collect() }
}

/// Later settings replace earlier ones that use the same flag. Every flag here takes one value.
fn merge(base: &[String], extra: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pair in base.chunks(2).filter(|p| !extra.chunks(2).any(|e| e[0] == p[0])).chain(extra.chunks(2)) {
        out.extend_from_slice(pair);
    }
    out
}

fn ideas(model: &Model, rig: &Rig, spills: bool) -> Vec<Idea> {
    let mut out = Vec::new();
    match &model.speedup {
        Some(Speedup::BuiltIn) => {
            out.push(idea(Kind::Helper, "built-in guesser", &["--spec-type", "draft-mtp"]));
            out.push(idea(Kind::Helper, "built-in guesser, bolder", &["--spec-type", "draft-mtp", "--spec-draft-n-max", "6"]));
        }
        Some(Speedup::File { path, kind }) => {
            let path = path.to_string_lossy();
            let bold = if *kind == "draft-dflash" { "15" } else { "6" };
            out.push(idea(Kind::Helper, "guesser file", &["--spec-type", kind, "-md", &path]));
            out.push(idea(Kind::Helper, "guesser file, bolder", &["--spec-type", kind, "-md", &path, "--spec-draft-n-max", bold]));
        }
        None => {}
    }
    if spills {
        if rig.gpu.is_some() {
            out.push(idea(Kind::Memory, "pack the card tighter", &["-fitt", "768"]));
        }
        for n in [rig.cores / 2, rig.cores * 3 / 4] {
            if n > 0 {
                out.push(idea(Kind::Threads, format!("{n} CPU workers"), &["-t", &n.to_string()]));
            }
        }
    }
    out.push(idea(Kind::Batch, "bigger reading bites (1024)", &["-ub", "1024"]));
    out.push(idea(Kind::Batch, "bigger reading bites (2048)", &["-ub", "2048"]));
    out
}

/// The tests by name: stock, every idea, then the proof round.
fn plan_labels(ideas: &[Idea]) -> Vec<String> {
    let names = ideas.iter().map(|i| i.label.as_str());
    ["stock settings"].into_iter().chain(names).chain(["stock settings, again", "the winner, again"]).map(String::from).collect()
}

/// Two speeds closer than this can't be told apart: twice the combined timing error, at least 3%.
fn margin(a: &Speed, b: &Speed) -> f64 {
    (2.0 * a.noise.hypot(b.noise)).max(0.03)
}

/// Is `new` really faster than `old`, beyond the noise? Reading only counts for reading settings.
fn wins(new: &Speed, old: &Speed, reading: bool) -> bool {
    let noise = margin(new, old);
    if reading {
        new.read > old.read * 1.10 && new.write >= old.write * (1.0 - noise)
    } else {
        new.write > old.write * (1.0 + noise)
    }
}

/// The rematch: a clear gain in either is enough, as long as writing didn't pay for it.
fn proven(new: &Speed, old: &Speed, reads: bool) -> bool {
    wins(new, old, false) || (reads && wins(new, old, true))
}

/// Why a test was kept or dropped, in a few words.
pub fn reason(i: usize, trials: &[Trial]) -> &'static str {
    let t = &trials[i];
    let Some(speed) = &t.speed else { return "didn't start: skipped" };
    if t.label.starts_with("stock settings") {
        return "the one to beat";
    }
    if t.label == "the winner, again" {
        return if t.kept { "won again: KEPT" } else { "lost the rematch" };
    }
    let reading = t.label.starts_with("bigger reading bites");
    let best = trials[..i].iter().rev().find(|t| t.kept).unwrap_or(&trials[0]).speed.as_ref();
    let change = best.map_or(0.0, |b| (speed.write / b.write - 1.0) / margin(speed, b));
    match (t.kept, reading) {
        (true, true) => "reads faster: KEPT",
        (true, false) => "faster: KEPT",
        _ if change < -1.0 => "slower: dropped",
        (_, true) => "reads no faster",
        _ => "too close to call",
    }
}

fn average(a: &Speed, b: &Speed) -> Speed {
    Speed {
        write: (a.write + b.write) / 2.0,
        read: (a.read + b.read) / 2.0,
        vram_mib: a.vram_mib.max(b.vram_mib),
        noise: a.noise.hypot(b.noise) / 2.0,
        free_mib: a.free_mib.min(b.free_mib),
    }
}

pub struct Forge {
    pub events: Receiver<Event>,
    job: Arc<Job>,
    thread: Option<JoinHandle<()>>,
}

struct Job {
    server: PathBuf,
    model: Model,
    rig: Rig,
    context: u64,
    stop: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Forge {
    pub fn start(server: PathBuf, model: Model, rig: Rig, context: u64) -> Forge {
        let (tx, events) = channel();
        let job = Arc::new(Job { server, model, rig, context, stop: AtomicBool::new(false), child: Mutex::new(None) });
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

impl Job {
    fn kill(&self) {
        if let Some(mut child) = self.child.lock().unwrap().take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn command(&self, args: &[String], port: u16) -> Vec<String> {
        let mut c = vec![self.server.to_string_lossy().into_owned(), "-m".into(), self.model.path.to_string_lossy().into_owned()];
        c.extend(["-c", &self.context.to_string(), "-np", "1", "--host", "127.0.0.1", "--port", &port.to_string()].map(String::from));
        c.extend_from_slice(args);
        c
    }

    fn tune(&self, tx: &Sender<Event>) -> Result<Outcome, String> {
        let mut trials: Vec<Trial> = Vec::new();
        let _ = tx.send(Event::Plan(plan_labels(&ideas(&self.model, &self.rig, false))));
        let mut step = 0;
        let mut retries = 2;
        let mut run = |args: &[String]| -> Result<Timed, String> {
            step += 1;
            loop {
                let _ = tx.send(Event::Step(step - 1));
                let (result, busy) = self.measure(args, tx);
                if self.stop.load(Ordering::SeqCst) {
                    return Err("stopped".into());
                }
                // Something got in the way, so that time isn't fair. Don't keep trying: it may be there to stay.
                if busy.is_some() && retries > 0 {
                    retries -= 1;
                    continue;
                }
                return match result {
                    Err(why) if step == 1 => Err(why),
                    result => Ok(Timed { speed: result.ok(), busy }),
                };
            }
        };
        let mut record = |label: &str, args: &[String], timed: &Timed, kept: bool| {
            let trial = Trial { label: label.into(), args: args.to_vec(), speed: timed.speed.clone(), kept, busy: timed.busy.clone() };
            trials.push(trial.clone());
            let _ = tx.send(Event::Trial(trial));
        };

        let mut stock = run(&[])?;
        let first = stock.speed.clone().unwrap();
        // When a model doesn't fit, llama.cpp fills the card up to about 1 GB and leaves the rest outside.
        let outside = self.model.size / 1024 / 1024 > first.vram_mib * 97 / 100;
        let spills = self.rig.gpu.is_none() || (outside && first.free_mib < 2560);
        let unsteady = |timed: &mut Timed| {
            if let Some(s) = timed.speed.as_mut().filter(|_| spills) {
                s.noise = s.noise.max(START_NOISE);
            }
        };
        unsteady(&mut stock);
        record("stock settings", &[], &stock, false);
        let first = stock.speed.unwrap();
        let plan = ideas(&self.model, &self.rig, spills);
        let _ = tx.send(Event::Plan(plan_labels(&plan)));

        let (mut best, mut args, mut reads) = (first.clone(), Vec::new(), false);
        for idea in &plan {
            let trying = merge(&args, &idea.args);
            let mut timed = run(&trying)?;
            unsteady(&mut timed);
            let reading = idea.kind == Kind::Batch;
            let kept = timed.speed.as_ref().is_some_and(|s| wins(s, &best, reading));
            record(&idea.label, &trying, &timed, kept);
            if kept {
                best = timed.speed.unwrap();
                args = trying;
                reads |= reading;
            }
        }

        // A gain has to hold on a fresh start of both, or it was luck.
        let mut before = first.clone();
        if !args.is_empty() {
            let mut old = run(&[])?;
            unsteady(&mut old);
            record("stock settings, again", &[], &old, false);
            let mut new = run(&args)?;
            unsteady(&mut new);
            let mut holds = false;
            if let (Some(old), Some(new)) = (&old.speed, &new.speed) {
                before = average(&first, old);
                best = average(&best, new);
                holds = proven(new, old, reads) && proven(&best, &before, reads);
            }
            record("the winner, again", &args, &new, holds);
            if !holds {
                best = before.clone();
                args.clear();
            }
        }
        let command = self.command(&args, 8080);
        Ok(Outcome { context: self.context, before, after: best, args, trials, command })
    }

    /// Start the server with these settings, time it, stop it. Also says who else used the card meanwhile.
    fn measure(&self, args: &[String], tx: &Sender<Event>) -> (Result<Speed, String>, Option<String>) {
        let done = AtomicBool::new(false);
        let (result, busy) = thread::scope(|scope| {
            let watch = scope.spawn(|| self.watch_others(&done, tx));
            let result = self.measure_inner(args, tx);
            done.store(true, Ordering::SeqCst);
            (result, watch.join().unwrap_or(None))
        });
        self.kill();
        if result.is_err() {
            // the next test starts a new log, so keep this one for finding out what went wrong
            let _ = std::fs::rename(store::data_dir().join("llama-server.log"), store::data_dir().join("last-failure.log"));
        }
        (result, busy)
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

    fn measure_inner(&self, args: &[String], tx: &Sender<Event>) -> Result<Speed, String> {
        let _ = tx.send(Event::Phase("Loading the model", 0.0));
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let log_path = store::data_dir().join("llama-server.log");
        std::fs::create_dir_all(store::data_dir()).map_err(|e| e.to_string())?;
        let line = self.command(args, port);
        let pid = {
            let mut slot = self.child.lock().unwrap();
            if self.stop.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let child = spawn(&line, &log_path)?;
            let pid = child.id();
            *slot = Some(child);
            pid
        };

        let deadline = Instant::now() + Duration::from_secs(900);
        loop {
            thread::sleep(Duration::from_millis(250));
            let gone = match self.child.lock().unwrap().as_mut() {
                Some(child) => child.try_wait().map_or(true, |s| s.is_some()),
                None => true,
            };
            if gone || Instant::now() > deadline {
                return Err(why(&log_path));
            }
            if healthy(port) {
                break;
            }
        }
        let _ = tx.send(Event::Phase("Warming up", 0.3));
        ask(port, PROSE, 16, 1, &mut |_| {})?;
        let vram_mib = rig::vram_of(pid);
        let free_mib = rig::gauges().map_or(0, |g| self.rig.vram_mib.saturating_sub(g.vram_used_mib));

        // Each round writes a story and some code: guessers do better on one than the other.
        let (mut rounds, mut read_tokens, mut read_ms) = (Vec::new(), 0.0, 0.0);
        for round in 0..ROUNDS {
            let (mut tokens, mut ms) = (0.0, 0.0);
            for (i, (prompt, name)) in [(PROSE, "Timing a story"), (CODE, "Timing some code")].into_iter().enumerate() {
                let part = (round * 2 + i as u32) as f32 / (ROUNDS * 2) as f32;
                let _ = tx.send(Event::Phase(name, 0.4 + 0.6 * part));
                let t = ask(port, prompt, 200, 7 + round, &mut |speed| {
                    let _ = tx.send(Event::Live(speed));
                })?;
                tokens += t.write_n;
                ms += t.write_ms;
                read_tokens += t.read_n;
                read_ms += t.read_ms;
            }
            rounds.push(tokens / ms * 1000.0);
        }
        let (write, noise) = settle(&rounds);
        let speed = Speed { write, read: read_tokens / read_ms * 1000.0, vram_mib, noise, free_mib };
        if speed.write.is_finite() && speed.read.is_finite() { Ok(speed) } else { Err("the server sent no timings".into()) }
    }
}

/// Start a server, with its output in a log file.
fn spawn(line: &[String], log: &Path) -> Result<Child, String> {
    let start = || -> io::Result<Child> {
        let log = File::create(log)?;
        let mut command = Command::new(&line[0]);
        command.args(&line[1..]).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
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
    pub fn start(model: PathBuf, line: &[String]) -> Result<Chat, String> {
        if TcpListener::bind(("127.0.0.1", CHAT_PORT)).is_err() {
            return Err(format!("Something else is already using port {CHAT_PORT}, maybe another model. Close it first."));
        }
        let child = spawn(line, &chat_log())?;
        Ok(Chat { model, ready: false, child, port: CHAT_PORT, checked: Instant::now() })
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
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
        self.ready = was || healthy(self.port);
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

const ROUNDS: u32 = 3;
/// When a model doesn't fit, how much of it lands on the card changes a little with every start, and the speed with it.
const START_NOISE: f64 = 0.028;
/// Another program takes at least this much of the card's work, in percent: the times may be off.
pub const BUSY_LOAD: f64 = 10.0;
/// Or it takes this much more memory during a test.
const BUSY_GRAB_MIB: u64 = 512;

struct Timed {
    speed: Option<Speed>, // None: it didn't start
    busy: Option<String>,
}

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

const PROSE: &str = "Write a long, detailed story that uses as many of these notes as possible.";
const CODE: &str = "Write a complete Python program, with comments, that loads these notes and searches, sorts and summarizes them.";

/// About 3,500 tokens of notes, so reading speed gets a fair test too.
fn notes() -> String {
    let a = ["amber", "quiet", "northern", "copper", "hollow", "early", "salted", "final"];
    let b = ["ledger", "harbour", "engine", "orchard", "signal", "lantern", "bridge"];
    (0..110)
        .map(|i| {
            let (day, shelf, item) = (i * 7 % 31 + 1, i * 13 % 97, i * 29 % 211);
            format!("Note {i}: the {} {} was checked on day {day} and filed under shelf {shelf}, next to item {item}.\n", a[i % 8], b[i % 7])
        })
        .collect()
}

struct Timing {
    write_n: f64,
    write_ms: f64,
    read_n: f64,
    read_ms: f64,
}

fn connect(port: u16, wait: Duration) -> io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))?;
    s.set_read_timeout(Some(wait))?;
    Ok(s)
}

fn healthy(port: u16) -> bool {
    let check = || -> io::Result<bool> {
        let mut s = connect(port, Duration::from_secs(2))?;
        s.write_all(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line)?;
        Ok(line.contains(" 200 "))
    };
    check().unwrap_or(false)
}

/// One request, streamed so the screen can show the real speed while it runs.
fn ask(port: u16, prompt: &str, tokens: u32, seed: u32, live: &mut dyn FnMut(f64)) -> Result<Timing, String> {
    let body = json!({
        "prompt": format!("{}\n{prompt}\n\n", notes()), "n_predict": tokens, "ignore_eos": true, "cache_prompt": false,
        "temperature": 0.8, "seed": seed, "stream": true, "timings_per_token": true,
    })
    .to_string();
    let send = || -> io::Result<BufReader<TcpStream>> {
        let mut s = connect(port, Duration::from_secs(900))?;
        write!(s, "POST /completion HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
        Ok(BufReader::new(s))
    };
    let mut reply = send().map_err(|e| e.to_string())?;
    let (mut status, mut chunked) = (String::new(), false);
    reply.read_line(&mut status).map_err(|e| e.to_string())?;
    loop {
        let mut line = String::new();
        if reply.read_line(&mut line).map_err(|e| e.to_string())? == 0 || line == "\r\n" {
            break;
        }
        chunked |= line.to_lowercase().starts_with("transfer-encoding: chunked");
    }
    if !status.contains(" 200 ") {
        return Err(format!("llama-server answered {}", status.trim()));
    }
    let lines: Box<dyn BufRead> = if chunked { Box::new(BufReader::new(Chunked { inner: reply, left: 0 })) } else { Box::new(reply) };
    for line in lines.lines() {
        let line = line.map_err(|e| e.to_string())?;
        let Some(data) = line.strip_prefix("data: ") else { continue };
        let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
        let t = &event["timings"];
        let n = |key: &str| t[key].as_f64().unwrap_or(0.0);
        if event["stop"] == true {
            return Ok(Timing { write_n: n("predicted_n"), write_ms: n("predicted_ms"), read_n: n("prompt_n"), read_ms: n("prompt_ms") });
        }
        if n("predicted_n") > 8.0 {
            live(n("predicted_per_second"));
        }
    }
    Err("llama-server stopped in the middle of an answer".into())
}

/// Undoes HTTP chunked transfer encoding.
struct Chunked<R> {
    inner: R,
    left: usize,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.left == 0 {
            let mut line = String::new();
            if self.inner.read_line(&mut line)? == 0 {
                return Ok(0);
            }
            let size = line.trim().split(';').next().unwrap_or("");
            if size.is_empty() {
                continue; // the line break after a chunk
            }
            self.left = usize::from_str_radix(size, 16).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            if self.left == 0 {
                return Ok(0);
            }
        }
        let want = buf.len().min(self.left);
        let n = self.inner.read(&mut buf[..want])?;
        self.left -= n;
        if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(n) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }
    fn speed(write: f64, read: f64) -> Speed {
        Speed { write, read, vram_mib: 0, noise: 0.0, free_mib: 0 }
    }

    #[test]
    fn later_settings_replace_earlier_ones() {
        assert_eq!(merge(&args("-t 8 -ub 1024"), &args("-ub 2048")), args("-t 8 -ub 2048"));
        assert_eq!(merge(&[], &args("-t 8")), args("-t 8"));
    }

    #[test]
    fn small_gains_are_noise() {
        assert!(!wins(&speed(102.0, 1.0), &speed(100.0, 1.0), false));
        assert!(wins(&speed(104.0, 1.0), &speed(100.0, 1.0), false));
        // a 12% gain means nothing when the times are 10% off
        assert!(!wins(&Speed { noise: 0.10, ..speed(112.0, 1.0) }, &speed(100.0, 1.0), false));
        // a lucky first time doesn't survive a rematch that shows nothing
        let shaky = |write| Speed { noise: START_NOISE, ..speed(write, 100.0) };
        assert!(!wins(&shaky(146.7), &shaky(136.0), false));
        assert!(!proven(&shaky(136.3), &shaky(136.6), false));
        assert!(proven(&Speed { read: 250.0, ..shaky(136.3) }, &shaky(136.6), true));
        // faster reading doesn't count when it costs writing speed
        assert!(wins(&speed(99.0, 120.0), &speed(100.0, 100.0), true));
        assert!(!wins(&speed(90.0, 120.0), &speed(100.0, 100.0), true));
        let (mean, off) = settle(&[90.0, 100.0, 110.0]);
        assert!((mean - 100.0).abs() < 1e-9 && (off - 0.0577).abs() < 1e-3);
    }

    #[test]
    fn every_test_gets_a_reason() {
        let t = |label: &str, write: f64, kept| Trial { label: label.into(), args: vec![], speed: Some(speed(write, 1.0)), kept, busy: None };
        let skipped = Trial { speed: None, ..t("8 CPU workers", 0.0, false) };
        let all = [
            t("stock settings", 50.0, false),
            t("built-in guesser", 80.0, true),
            t("built-in guesser, bolder", 81.0, false),
            t("bigger reading bites (1024)", 60.0, false),
            t("bigger reading bites (2048)", 80.0, false),
            skipped,
            t("the winner, again", 80.0, true),
        ];
        let said: Vec<_> = (0..all.len()).map(|i| reason(i, &all)).collect();
        assert_eq!(said, ["the one to beat", "faster: KEPT", "too close to call", "slower: dropped", "reads no faster", "didn't start: skipped", "won again: KEPT"]);
    }

    #[test]
    fn chunked_replies_are_joined() {
        let raw = b"5\r\nhello\r\n7;x=1\r\n, world\r\n0\r\n\r\n";
        let mut out = String::new();
        Chunked { inner: BufReader::with_capacity(3, &raw[..]), left: 0 }.read_to_string(&mut out).unwrap();
        assert_eq!(out, "hello, world");
    }
}
