//! A look at the models other apps are running right now. Most slow setups have one plain cause.
use crate::{
    gguf::{self, Model},
    help::{gb, thousands},
    rig::{self, Rig},
    store,
};
use std::fs;

#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub app: String,
    pub model: String,
    pub findings: Vec<String>, // empty: nothing wrong that can be seen
}

/// What a command line says about how a model is run. Only these; a password in there stays unread.
#[derive(Default, Debug, PartialEq)]
struct Setup {
    model: Option<String>,
    layers: Option<String>,
    context: Option<u64>,
    guesser: Option<String>,
}

fn setup(words: &[String]) -> Setup {
    let of = |names: &[&str]| {
        let value = |i: usize, w: &String| match w.split_once('=') {
            Some((flag, v)) if names.contains(&flag) => Some(v.to_string()),
            _ if names.contains(&w.as_str()) => words.get(i + 1).cloned(),
            _ => None,
        };
        words.iter().enumerate().find_map(|(i, w)| value(i, w))
    };
    Setup {
        model: of(&["-m", "--model"]),
        layers: of(&["-ngl", "--gpu-layers", "--n-gpu-layers"]),
        context: of(&["-c", "--ctx-size"]).and_then(|c| c.parse().ok()),
        guesser: of(&["--spec-type"]).filter(|k| k != "none"),
    }
}

/// Was it started by DOOMFORGE, or by the background server that DOOMFORGE set up?
fn ours(pid: u32) -> bool {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let parent: u32 = status.lines().find_map(|l| l.strip_prefix("PPid:")).and_then(|p| p.trim().parse().ok()).unwrap_or(0);
    let line = fs::read(format!("/proc/{parent}/cmdline")).unwrap_or_default();
    parent == std::process::id() || String::from_utf8_lossy(&line).contains("doomforge/models.ini")
}

/// Every model that another app has running.
pub fn running(rig: &Rig, known: &[Model]) -> Vec<Running> {
    let mut out = Vec::new();
    for dir in store::entries("/proc".as_ref()) {
        let Ok(pid) = store::file_name(&dir).parse::<u32>() else { continue };
        let line = fs::read(dir.join("cmdline")).unwrap_or_default();
        let words: Vec<String> = line.split(|b| *b == 0).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
        let program = words[0].rsplit('/').next().unwrap_or("");
        let serves = program.starts_with("llama-server") || (["llama", "ollama"].contains(&program) && words.get(1).is_some_and(|w| w == "serve" || w == "runner"));
        let setup = setup(&words);
        let Some(path) = setup.model.clone().filter(|_| serves && !ours(pid)) else { continue };
        let app = match words[0].to_lowercase() {
            w if w.contains("lmstudio") || w.contains("lm-studio") => "LM Studio",
            w if w.contains("ollama") => "Ollama",
            _ => "llama.cpp",
        };
        let model = known.iter().find(|m| m.path == *path).cloned().or_else(|| gguf::look(path.as_ref()));
        let findings = match &model {
            Some(m) => judge(app, &setup, m, rig, rig::vram_of(pid)),
            None => vec!["Can't tell how it's set up: its model file can't be read from here.".into()],
        };
        let name = model.map_or_else(|| gguf::friendly(&store::file_name(path.as_ref())), |m| m.title);
        out.push(Running { app: app.into(), model: name, findings });
    }
    out
}

/// What's holding this model back, worst first.
fn judge(app: &str, s: &Setup, m: &Model, rig: &Rig, on_card: Option<u64>) -> Vec<String> {
    let mut out = Vec::new();
    let size = m.size / 1024 / 1024;
    let raise = match app {
        "LM Studio" => "In the model's load settings, raise GPU Offload.",
        "Ollama" => "Close other programs that use the card, or give it a smaller context, then load it again.",
        _ => "Leave out -ngl, and it fills the card by itself.",
    };
    let fits = if size + 1536 < rig.vram_mib { " All of it looks like it would fit." } else { "" };
    let layers = s.layers.as_ref().and_then(|l| l.parse::<u64>().ok());
    match (layers, on_card) {
        _ if rig.gpu.is_none() || rig.shared => {}
        (Some(0), _) => out.push(format!("It isn't using your graphics card at all, only your processor.{fits} {raise}")),
        (Some(n), _) if n < m.layers => out.push(format!("Only {n} of its {} layers are on your graphics card. The rest runs on your processor, which is much slower.{fits} {raise}", m.layers)),
        // the number of layers doesn't say it, but its memory does
        (None, Some(used)) if used * 10 < size * 8 => out.push(format!("Only about {} of its {} are on your graphics card. The rest runs on your processor, which is much slower.{fits} {raise}", gb(used), gb(size))),
        _ => {}
    }
    if s.guesser.is_none() {
        if !m.guessers.is_empty() {
            out.push("It has a guesser, a small helper that can make it write much faster, and it's off. Tune this model to see what it's worth.".into());
        } else if let Some(a) = &m.advice {
            out.push(format!("There's a guesser for it that could make it write faster: {} from {} on Hugging Face.", a.file, a.repo));
        }
    }
    if let Some(c) = s.context.filter(|c| (1..=4096).contains(c) && m.max_context > 8192) {
        out.push(format!("It has room for only {} tokens, about {} words. Long chats get cut off. This model can handle more.", thousands(c as f64), thousands(c as f64 * 0.75)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::Guesser;

    fn words(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn only_harmless_settings_are_read() {
        let s = setup(&words("llama-server --model /a.gguf --n-gpu-layers 23 --ctx-size=4096 --api-key secret --spec-type none"));
        assert_eq!(s, Setup { model: Some("/a.gguf".into()), layers: Some("23".into()), context: Some(4096), guesser: None });
    }

    #[test]
    fn the_usual_suspects_are_found() {
        let rig = Rig { gpu: Some("card".into()), vram_mib: 24000, ..Rig::default() };
        let m = Model { layers: 41, size: 12000 << 20, max_context: 131072, guessers: vec![Guesser::BuiltIn], ..Model::default() };
        let found = |line: &str, used| judge("LM Studio", &setup(&words(line)), &m, &rig, used).join(" ");
        let bad = found("x -ngl 23 -c 2048", None);
        assert!(bad.contains("Only 23 of its 41 layers") && bad.contains("would fit") && bad.contains("GPU Offload") && bad.contains("guesser") && bad.contains("2,048"), "{bad}");
        assert_eq!(found("x -ngl 99 -c 32768 --spec-type draft-mtp", Some(13000)), "");
        assert!(found("x --spec-type draft-mtp", Some(5000)).contains("Only about 4.9 GB of its 11.7 GB"));
        assert_eq!(found("x --spec-type draft-mtp", None), ""); // can't be seen, so nothing is claimed
    }
}
