//! DOOMFORGE without the screens: for scripts, for AI tools, and for machines you reach over SSH.
//! With --json, the answer goes to stdout as JSON and the progress to stderr.
use crate::{
    App, STOP, apps, check,
    forge::{self, Event, Forge},
    gguf::{Guesser, Model},
    help::{self, Fit, percent, words},
    store::{self, Saved},
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::{atomic::Ordering::Relaxed, mpsc::RecvTimeoutError},
    time::Duration,
};

#[derive(Default)]
pub struct Plain {
    pub list: bool,
    pub check: bool,
    pub results: bool,
    pub tune: Option<String>,
    pub apps: Option<String>,
    pub keep: Option<bool>,
    pub json: bool,
    pub anyway: bool,
}

impl Plain {
    pub fn wanted(&self) -> bool {
        self.list || self.check || self.results || self.tune.is_some() || self.apps.is_some() || self.keep.is_some()
    }
}

fn show(value: Value) {
    println!("{value:#}");
}
fn round(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}

/// The one thing whose name contains what was typed. An exact name wins.
fn choose<T: Clone>(all: &[T], name: impl Fn(&T) -> &str, typed: &str, hint: &str) -> Result<T, String> {
    let wanted = typed.to_lowercase();
    let found: Vec<&T> = all.iter().filter(|t| name(t).to_lowercase().contains(&wanted)).collect();
    match found[..] {
        [one] => Ok(one.clone()),
        [] => Err(format!("nothing matches {typed} (try {hint})")),
        _ => match found.iter().find(|t| name(t).to_lowercase() == wanted) {
            Some(exact) => Ok((*exact).clone()),
            None => Err(format!("{typed} matches {}:\n  {}", found.len(), found.iter().map(|t| name(t)).collect::<Vec<_>>().join("\n  "))),
        },
    }
}

impl App {
    pub fn plainly(&mut self, p: &Plain) -> Result<(), String> {
        if p.list {
            if let Err(e) = self.list(p.json) {
                if e.kind() == io::ErrorKind::BrokenPipe {
                    return Ok(());
                }
                return Err(e.to_string());
            }
        }
        if p.check {
            self.check(p.json);
        }
        if p.results {
            self.results(p.json);
        }
        if let Some(name) = &p.tune {
            self.tune(name, p)?;
        }
        if let Some(name) = &p.apps {
            self.apps(name, p.json)?;
        }
        if let Some(on) = p.keep {
            if on && self.mine().is_empty() {
                return Err("tune a model first".into());
            }
            self.keep(on)?;
            let address = format!("http://127.0.0.1:{}/v1", apps::PORT);
            match (p.json, on) {
                (true, _) => show(json!({ "kept_available": on, "address": on.then_some(address) })),
                (_, true) => println!("On. Other apps can use your tuned models at {address}"),
                (_, false) => println!("Off."),
            }
        }
        Ok(())
    }

    fn fit(&self, m: &Model) -> Fit {
        Fit::guess(m, &self.rig, 0)
    }

    fn list(&self, as_json: bool) -> io::Result<()> {
        let mut out = io::stdout().lock();
        let found = &self.found;
        if !as_json {
            for m in &found.models {
                let more = m.missing.as_deref().unwrap_or_else(|| self.fit(m).label());
                let source = if m.ollama { "  (Ollama)" } else { "" };
                let (label, detail) = help::guesser(m, self.engine.as_ref());
                let helper = if m.guessers.is_empty() { String::new() } else { format!("  {label}") };
                writeln!(out, "{:>8}  {:<12}  {}{source}{helper}", help::size(m.size), more, m.name)?;
                if m.advice.is_some() {
                    writeln!(out, "            {label}. {detail}")?;
                }
            }
            if found.models.is_empty() {
                writeln!(out, "{}", help::no_models(found))?;
            }
            if !found.broken.is_empty() {
                writeln!(out, "Couldn't read: {}", found.broken.join(", "))?;
            }
            return Ok(());
        }
        let fit = |f: Fit| ["fits", "just fits", "partly in normal memory: slower", "too big"][f as usize];
        let model = |m: &Model| {
            let guessers: Vec<Value> = m.guessers.iter().map(|g| match g {
                Guesser::BuiltIn => json!("built in"),
                Guesser::File { path, .. } => json!(path),
            }).collect();
            json!({
                "name": m.name, "title": m.title, "file": m.path, "gb": round(m.size as f64 / f64::from(1 << 30)), "quantization": m.quant,
                "fit": fit(self.fit(m)),
                "missing": m.missing, "from_ollama": m.ollama, "max_context": m.max_context, "guessers": guessers,
                "guesser_elsewhere": m.advice.as_ref().and_then(|a| a.local.as_ref().map(|path| json!({
                    "file": path, "made_for_the_original_model": a.remix
                }))),
                "guesser_to_download": m.advice.as_ref().filter(|a| a.local.is_none()).map(|a| json!({ "file": a.file, "huggingface_repo": a.repo, "made_for_the_original_model": a.remix })),
                "tuned": self.saved_for(m).map(|s| json!({
                    "writes_tokens_per_second": round(s.outcome.after.write), "out_of_date": self.stale(s),
                    "no_winner": s.outcome.no_winner(), "stock_was_fastest": s.outcome.stock_was_fastest(),
                })),
            })
        };
        let report = json!({
            "pc": self.rig,
            "engine": self.engine.as_ref().map(|e| json!({ "name": e.title(), "program": e.path(), "problem": self.idle.as_ref().map(|card| help::idle_card(card, e)) })),
            "looked_in": found.looked.iter().map(|(p, n)| json!({ "folder": p, "models": n })).collect::<Vec<_>>(),
            "unreadable": found.broken,
            "models": found.models.iter().map(model).collect::<Vec<_>>(),
        });
        writeln!(out, "{report:#}")
    }

    fn check(&self, as_json: bool) {
        let all = check::running(&self.rig, &self.found.models);
        if as_json {
            return show(json!(all.iter().map(|r| json!({ "app": r.app, "model": r.model, "findings": r.findings })).collect::<Vec<_>>()));
        }
        if all.is_empty() {
            println!("No models are running in LM Studio, Ollama or llama.cpp right now. Start one there and run this again.");
        }
        for r in all {
            println!("{} in {}", r.model, r.app);
            if r.findings.is_empty() {
                println!("  Nothing wrong that DOOMFORGE can see.");
            }
            for f in r.findings {
                println!("  - {f}");
            }
        }
    }

    fn results(&self, as_json: bool) {
        let all = self.mine();
        if as_json {
            return show(json!(all.iter().map(|s| self.report(s)).collect::<Vec<_>>()));
        }
        if all.is_empty() {
            println!("Nothing tuned on this machine yet. Try --list, then --tune NAME.");
        }
        for s in all {
            println!("{}\n  {}", self.title_of(&s.model), help::verdict(&s.outcome));
            for more in [help::range(&s.outcome), help::quiz(&s.outcome), help::unsettled(&s.outcome), s.outcome.note.clone(), help::disturbed(&s.outcome), self.stale(s)].into_iter().flatten() {
                println!("  {more}");
            }
        }
    }

    /// One result with all its numbers.
    fn report(&self, s: &Saved) -> Value {
        let o = &s.outcome;
        let speed = |s: &forge::Speed| json!({
            "writes_tokens_per_second": round(s.write), "writes_words_per_second": round(words(s.write)), "reads_tokens_per_second": round(s.read),
            "edits_tokens_per_second": (s.edit > 0.0).then(|| round(s.edit)), "graphics_memory_mib": s.vram_mib,
        });
        let tests = o.trials.iter().enumerate().map(|(i, t)| json!({
            "name": t.label, "settings": t.args, "kept": t.kept, "outcome": forge::reason(i, &o.trials), "speed": t.speed.as_ref().map(speed),
            "writing_uncertainty_percent": t.speed.as_ref().map(|s| round(s.noise * 200.0)), "problem": t.why, "disturbed_by": t.busy, "quiz_right": t.quiz,
        }));
        json!({
            "model": self.title_of(&s.model), "file": s.model, "engine": s.engine, "measured_at": s.when, "context": o.context,
            "stock_was_fastest": o.stock_was_fastest(), "no_winner": o.no_winner(), "speed_range": help::range(o),
            "unsupported_tests": o.unsupported, "unsettled": help::unsettled(o),
            "before": speed(&o.before), "after": speed(&o.after),
            "writing_change_percent": round(percent(o.after.write, o.before.write)), "reading_change_percent": round(percent(o.after.read, o.before.read)),
            "settings": o.args, "in_plain_english": help::verdict(o), "tests_that_could_not_run": o.unknown(), "quiz": help::quiz(o),
            "note": o.note, "disturbed": help::disturbed(o), "out_of_date": self.stale(s),
            "start_script": self.save_start(s).ok(), "tests": tests.collect::<Vec<_>>(),
        })
    }

    fn apps(&self, name: &str, as_json: bool) -> Result<(), String> {
        let mine: Vec<(String, Saved)> = self.mine().into_iter().map(|s| (self.title_of(&s.model), s.clone())).collect();
        let (_, saved) = choose(&mine, |s| &s.0, name, "--results")?;
        let guide = apps::guide(&saved, (!self.kept).then_some("run  doomforge --keep on"));
        if as_json {
            show(json!(guide.into_iter().map(|(app, what)| (app, json!(what))).collect::<serde_json::Map<_, _>>()));
        } else {
            for (app, what) in guide {
                println!("{app}\n  {}\n", what.replace('\n', "\n  "));
            }
        }
        Ok(())
    }

    /// The same run as on the screens, as plain lines of text.
    fn tune(&mut self, name: &str, p: &Plain) -> Result<(), String> {
        // with --json, only the result belongs on stdout
        let say = |text: String| if p.json { eprintln!("{text}") } else { println!("{text}") };
        let model = choose(&self.found.models, |m| &m.name, name, "--list")?;
        let engine = self.engine.clone().ok_or(help::ENGINE)?;
        if let Some(gap) = &model.missing {
            return Err(format!("{} isn't complete: {gap}", model.name));
        }
        self.others_mib = self.rig.gauges().and_then(|g| g.used_mib).unwrap_or(0);
        for (_, doubt) in self.doubts(&model) {
            if !p.anyway {
                return Err(format!("{doubt} Or add --anyway to go ahead."));
            }
            say(format!("Careful: {doubt}"));
        }
        let context = self.context_for(&model);
        say(format!("Tuning {} with {} and room for {} tokens, on {}", model.name, engine.title(), help::thousands(context as f64), self.rig.gpu.as_ref().unwrap_or(&self.rig.cpu)));
        self.paused = apps::pause();
        let mut plan: Vec<forge::Step> = Vec::new();
        let mut trials = Vec::new();
        let forge = Forge::start(engine, model.clone(), self.rig.clone(), context);
        loop {
            if STOP.load(Relaxed) {
                forge.cancel();
            }
            match forge.events.recv_timeout(Duration::from_millis(300)) {
                Ok(Event::Plan(p)) => plan = p,
                Ok(Event::Pace(pace)) => {
                    let minutes = pace * plan.iter().map(|s| s.weight).sum::<f32>() / 60.0;
                    say(format!("      this will take about {:.0} minutes on this PC", minutes.max(1.0).ceil()));
                }
                Ok(Event::Step(n)) => say(format!("[{}/{}] {}", n + 1, plan.len(), plan.get(n).map_or("", |s| &s.label))),
                Ok(Event::Trial(t)) => {
                    let quiz = t.quiz.map_or(String::new(), |q| format!(", quiz {q} of {}", crate::exam::QUESTIONS));
                    let numbers = t.speed.as_ref().map(|s| format!("writes {:.1} tok/s, reads {:.0} tok/s, {}{quiz}", s.write, s.read, help::gb(s.vram_mib)));
                    let problem = t.why.as_ref().map(|w| format!(" ({w})")).unwrap_or_default();
                    trials.push(t);
                    let reason = forge::reason(trials.len() - 1, &trials);
                    say(format!("      {}{reason}{problem}", numbers.map_or(String::new(), |n| n + ": ")));
                }
                Ok(Event::Busy(name)) => say(format!("      careful: {name} is using the graphics card too, so this time may be off")),
                Ok(Event::Done(o)) => {
                    let start = self.save(&model, *o)?;
                    let Some(saved) = self.saved_for(&model) else { return Err("the result went missing".into()) };
                    if p.json {
                        show(self.report(saved));
                        return Ok(());
                    }
                    let o = &saved.outcome;
                    println!("\n{}", help::verdict(o));
                    for more in [help::range(o), help::quiz(o), help::unsettled(o), o.note.clone(), help::disturbed(o)].into_iter().flatten() {
                        println!("{more}");
                    }
                    println!("{}", help::room(o.context, None));
                    println!("\nStart it with:  {}\nUse it in other apps:  doomforge --apps {}", store::shell(&start.to_string_lossy()), store::shell(&model.title));
                    return Ok(());
                }
                Ok(Event::Failed(why)) => return Err(why),
                Ok(Event::Cancelled) | Err(RecvTimeoutError::Disconnected) => return Err("stopped".into()),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}
