//! Using a tuned model outside DOOMFORGE: an optional background server that other apps can talk
//! to, and the same settings written down for Ollama and LM Studio.
use crate::{
    engine::Engine,
    forge::settings,
    http,
    store::{self, Saved, shell},
};
use std::{path::PathBuf, process::Command, thread, time::Duration};

pub const PORT: u16 = 8666;
const UNIT: &str = "doomforge.service";
/// It lets go of the graphics memory after this long without a question.
const NAP: u32 = 300;

fn unit_file() -> PathBuf {
    store::config_dir().join("systemd/user").join(UNIT)
}
fn list_file() -> PathBuf {
    store::data_dir().join("models.ini")
}

/// The name other apps see: no spaces or brackets, which some of them trip over.
pub fn id(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() || "-._:".contains(c) { c } else { '-' }).collect()
}

/// The list of tuned models with their settings, in the form llama.cpp reads: one block for each.
fn list(saved: &[&Saved]) -> String {
    let mut out = format!("version = 1\n\n; Made by DOOMFORGE, and written again after every tuning run.\n[*]\nsleep-idle-seconds = {NAP}\n");
    for s in saved {
        out += &format!("\n[{}]\nmodel = {}\nc = {}\nnp = 1\n", id(&s.name), s.model.display(), s.outcome.context);
        for one in settings(&s.outcome.args) {
            out += &format!("{} = {}\n", one[0].trim_start_matches('-'), one.get(1).map_or("true", |v| v));
        }
    }
    out
}

/// The background service itself. It only listens on this computer.
fn unit(engine: &Engine) -> String {
    // systemd has its own rules: % means something, and quotes keep spaces together
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"));
    let mut words = engine.start.clone();
    words.extend(["--models-preset", &list_file().to_string_lossy(), "--models-max", "1", "--host", "127.0.0.1", "--port", &PORT.to_string()].map(String::from));
    if engine.knows("--cors-origins") {
        words.extend(["--cors-origins", "localhost"].map(String::from));
    }
    let env: String = engine.env.iter().map(|(k, v)| format!("Environment={}\n", quote(&format!("{k}={v}")))).collect();
    format!(
        "[Unit]\nDescription=Your tuned AI models, from DOOMFORGE\n\n[Service]\n{env}ExecStart={}\nRestart=on-failure\n\n[Install]\nWantedBy=default.target\n",
        words.iter().map(|w| quote(w).replace('$', "$$")).collect::<Vec<_>>().join(" ")
    )
}

fn systemctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("systemctl").arg("--user").args(args).output();
    let out = out.map_err(|_| "This needs systemd, which this Linux doesn't have. Use the start command instead.".to_string())?;
    let said = String::from_utf8_lossy(&out.stderr);
    if out.status.success() { Ok(()) } else { Err(format!("The background service said no: {}", said.lines().next().unwrap_or("no reason given"))) }
}

/// Has the person turned it on?
pub fn on() -> bool {
    unit_file().is_file()
}

pub fn turn_on(engine: &Engine, saved: &[&Saved]) -> Result<(), String> {
    if !engine.knows("--models-preset") {
        return Err("Your llama.cpp is too old for this. Update it and try again.".into());
    }
    if std::net::TcpListener::bind(("127.0.0.1", PORT)).is_err() && !on() {
        return Err(format!("Another program is already using port {PORT}."));
    }
    store::write_file(&list_file(), &list(saved), 0o644)?;
    store::write_file(&unit_file(), &unit(engine), 0o644)?;
    let started = systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["enable", "--now", UNIT])).and_then(|()| {
        // enabled isn't the same as working
        let up = (0..40).any(|_| {
            thread::sleep(Duration::from_millis(250));
            http::healthy(PORT)
        });
        if up { Ok(()) } else { Err(format!("It started but doesn't answer. See: journalctl --user -u {UNIT}")) }
    });
    if started.is_err() {
        let _ = turn_off(); // don't leave a broken one behind
    }
    started
}

pub fn turn_off() -> Result<(), String> {
    let stopped = systemctl(&["disable", "--now", UNIT]);
    std::fs::remove_file(unit_file()).map_err(|e| format!("couldn't remove {}: {e}", unit_file().display()))?;
    let _ = systemctl(&["daemon-reload"]);
    stopped
}

/// After a tuning run: the new settings, if it's on.
pub fn refresh(engine: &Engine, saved: &[&Saved]) -> Result<(), String> {
    if !on() {
        return Ok(());
    }
    store::write_file(&list_file(), &list(saved), 0o644)?;
    store::write_file(&unit_file(), &unit(engine), 0o644)?;
    systemctl(&["daemon-reload"]).and_then(|()| systemctl(&["restart", UNIT]))
}

/// Out of the way while something else needs the graphics card. Starts it again when dropped.
pub struct Paused(());
pub fn pause() -> Option<Paused> {
    // not then_some: that would make one either way, and dropping it starts the server
    (on() && systemctl(&["stop", UNIT]).is_ok()).then(|| Paused(()))
}
impl Drop for Paused {
    fn drop(&mut self) {
        let _ = systemctl(&["start", UNIT]);
    }
}

/// The value of one setting.
fn value<'a>(s: &'a Saved, flag: &str) -> Option<&'a str> {
    settings(&s.outcome.args).into_iter().find(|p| p[0] == flag).and_then(|p| p.get(1)).map(|v| v.as_str())
}

/// How to use a tuned model somewhere else: a heading and what to do, for each app.
/// `first` is how to turn the background service on, when it's off.
pub fn guide(s: &Saved, first: Option<&str>) -> Vec<(String, String)> {
    let (name, address) = (id(&s.name), format!("http://127.0.0.1:{PORT}"));
    let mut out = vec![
        ("Any app that takes an OpenAI-style address".into(), format!("Address: {address}/v1\nModel: {name}\nKey: anything")),
        ("pi".into(), format!("LLAMA_BASE_URL={address} pi\nThen pick {name} with /model.")),
    ];
    if let Some(first) = first {
        out[0].1 = format!("First {first}, so your tuned models stay available. pi needs that too.\n{}", out[0].1);
    }
    let kind = value(s, "--spec-type").unwrap_or("");
    // what these two can't do yet
    let stays = |missing: &[&str]| missing.iter().any(|k| kind.contains(k));

    let ollama = if s.outcome.args.is_empty() {
        "Nothing to change. Stock was the fastest.".into()
    } else if recipe(s).lines().count() < 4 {
        "Nothing to change. What made it faster here is something Ollama can't do yet.".into()
    } else {
        let mut text = match ollama_file(s) {
            Ok(path) => format!("ollama create {} -f {}\n", ollama_name(&name), store::tidy(shell(&path.to_string_lossy()).as_ref())),
            Err(why) => why + "\n",
        };
        if !s.model.to_string_lossy().contains("/blobs/sha256-") {
            text += "It makes its own copy of the model. ";
        }
        if stays(&["dflash", "dspark", "ngram"]) {
            text += "Ollama can't use every trick yet, so part of the gain stays behind. ";
        }
        text + "Not timed inside Ollama."
    };
    out.push(("Ollama".into(), ollama));

    let mut set = Vec::new();
    set.extend(value(s, "-ub").map(|n| format!("Physical Batch Size {n}")));
    set.extend(value(s, "-t").map(|n| format!("CPU threads {n}")));
    if kind.contains("draft-") {
        set.push(format!("Speculative Decoding on, up to {} tokens", value(s, "--spec-draft-n-max").unwrap_or("3")));
    }
    out.push(("LM Studio".into(), if set.is_empty() {
        let why = if s.outcome.args.is_empty() { "Stock was the fastest." } else { "What made it faster here isn't in its settings." };
        format!("Raise GPU Offload all the way. Nothing else to change. {why}")
    } else {
        format!("In the model's load settings: GPU Offload all the way up, {}. The names may differ a little. Not timed inside LM Studio.", set.join(", "))
    }));
    out
}

fn ollama_name(id: &str) -> String {
    format!("{}-tuned", id.to_lowercase().replace(':', "-"))
}

/// Ollama's recipe for a model with these settings.
fn recipe(s: &Saved) -> String {
    let mut out = format!("# Made by DOOMFORGE\nFROM {}\nPARAMETER num_ctx {}\n", s.model.display(), s.outcome.context);
    for (flag, name) in [("-ub", "num_batch"), ("-t", "num_thread")] {
        out += &value(s, flag).map_or(String::new(), |v| format!("PARAMETER {name} {v}\n"));
    }
    let kind = value(s, "--spec-type").unwrap_or("");
    if kind.contains("draft-mtp") || kind.contains("draft-eagle3") {
        out += &value(s, "-md").map_or(String::new(), |f| format!("DRAFT {f}\n"));
        out += &format!("PARAMETER draft_num_predict {}\n", value(s, "--spec-draft-n-max").unwrap_or("3"));
    }
    out
}
fn ollama_file(s: &Saved) -> Result<PathBuf, String> {
    let path = store::data_dir().join("ollama").join(format!("{}.Modelfile", id(&s.name)));
    store::write_file(&path, &recipe(s), 0o644).map(|()| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::knowing, forge::Outcome};

    fn saved(args: &str) -> Saved {
        let args = args.split_whitespace().map(String::from).collect();
        Saved { model: "/models/A 1.gguf".into(), name: "Gemma 4 (QAT)".into(), outcome: Outcome { context: 16384, args, ..Outcome::default() }, ..Saved::default() }
    }

    #[test]
    fn the_list_has_every_setting() {
        let text = list(&[&saved("--moe-cache-fit -lm mmap --spec-type draft-mtp")]);
        assert!(text.contains("[Gemma-4--QAT-]\nmodel = /models/A 1.gguf\nc = 16384\nnp = 1\nmoe-cache-fit = true\nlm = mmap\nspec-type = draft-mtp\n"), "{text}");
    }

    #[test]
    fn the_service_survives_odd_paths() {
        let mut engine = knowing("--cors-origins");
        (engine.start, engine.env) = (vec!["/my $apps/100%/llama-server".into()], vec![("LD_LIBRARY_PATH".into(), "/a b:/c".into())]);
        let text = unit(&engine);
        assert!(text.contains(r#"ExecStart="/my $$apps/100%%/llama-server" "--models-preset""#), "{text}");
        assert!(text.contains("Environment=\"LD_LIBRARY_PATH=/a b:/c\"\n") && text.contains(r#""--host" "127.0.0.1""#));
    }

    #[test]
    fn ollama_only_gets_what_it_understands() {
        assert!(recipe(&saved("-ub 2048 --spec-type draft-mtp --spec-draft-n-max 5")).ends_with("num_ctx 16384\nPARAMETER num_batch 2048\nPARAMETER draft_num_predict 5\n"));
        assert!(recipe(&saved("--spec-type draft-eagle3,ngram-mod --spec-draft-n-max 3 -md /e.gguf")).contains("DRAFT /e.gguf\nPARAMETER draft_num_predict 3\n"));
        let flash = saved("--spec-type draft-dflash --spec-draft-n-max 7 -md /d.gguf");
        assert!(!recipe(&flash).contains("draft"));
        assert!(guide(&flash, None)[2].1.starts_with("Nothing to change"));
    }
}
