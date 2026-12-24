//! Settings and results. Two small JSON files on this machine; nothing is ever sent anywhere.
use crate::{engine::Engine, forge::Outcome, gguf::Model, rig::Rig};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub llama: Option<PathBuf>, // folder with llama-server
    pub models: Vec<PathBuf>,
    pub context: u64,
    pub volume: f32,
    pub music: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config { llama: None, models: vec![], context: 16384, volume: 0.5, music: true }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Saved {
    pub model: PathBuf,
    #[serde(default)]
    pub name: String, // the model's friendly name
    pub rig: Rig,
    pub outcome: Outcome,
    /// What it was measured with. When that changes, the numbers may not hold anymore.
    #[serde(default)]
    pub engine: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub when: u64, // seconds since 1970
}

impl Saved {
    /// Why this result may be out of date, or None.
    pub fn stale(&self, engine: Option<&Engine>, model: Option<&Model>) -> Option<String> {
        if model.is_some_and(|m| self.size > 0 && m.size != self.size) {
            return Some("The model's file has changed since this was measured.".into());
        }
        let now = engine.map(Engine::title).filter(|now| !self.engine.is_empty() && *now != self.engine)?;
        Some(format!("Measured with {}. You now have {now}, which may be faster or slower.", self.engine))
    }
}

/// What's in a folder, in order. Empty when it can't be read.
pub fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    out.sort();
    out
}
pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}
/// A path the way people write it, with ~ for their own folder.
pub fn tidy(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if home() != PathBuf::new() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

pub fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}
fn base(var: &str, fallback: &str) -> PathBuf {
    env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or(home().join(fallback))
}
pub fn data_dir() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share").join("doomforge")
}
/// Where every program keeps its settings, not just this one.
pub fn config_dir() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config")
}
fn config_file() -> PathBuf {
    config_dir().join("doomforge/config.json")
}
fn results_file() -> PathBuf {
    data_dir().join("results.json")
}

fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(format!("couldn't read {}: {e}", path.display())),
    }
}
fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_string_pretty(value)?)?;
        fs::rename(temp, path)
    };
    write().map_err(|e| format!("couldn't save {}: {e}", path.display()))
}

pub fn load_config() -> Result<Config, String> {
    load(&config_file())
}
pub fn save_config(config: &Config) -> Result<(), String> {
    save(&config_file(), config)
}
pub fn load_results() -> Result<Vec<Saved>, String> {
    load(&results_file())
}
pub fn save_result(all: &mut Vec<Saved>, new: Saved) -> Result<(), String> {
    *all = load_results()?; // a second window may have saved something meanwhile
    all.retain(|s| s.model != new.model || !s.rig.same(&new.rig));
    all.push(new);
    save(&results_file(), all)
}

/// Everywhere to look for models: the folders the person gave, then where other apps keep theirs.
pub fn places(chosen: &[PathBuf]) -> Vec<PathBuf> {
    let set = |var: &str, below: &str| env::var_os(var).map(|v| PathBuf::from(v).join(below));
    let ours = [".lmstudio/models", ".cache/llama.cpp", ".cache/huggingface/hub", ".ollama/models", "models"];
    let theirs = ["/usr/share/ollama/.ollama/models", "/var/lib/ollama"]; // Ollama as a system service
    let mut out = chosen.to_vec();
    out.extend([set("HF_HUB_CACHE", ""), set("HF_HOME", "hub"), set("LLAMA_CACHE", ""), set("OLLAMA_MODELS", "")].into_iter().flatten());
    out.extend(ours.iter().map(|p| home().join(p)));
    out.extend(theirs.map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    out.retain(|p| seen.insert(fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
    out
}

/// Quote for a POSIX shell when needed.
pub fn shell(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=,+@".contains(c);
    if !word.is_empty() && word.chars().all(plain) { word.into() } else { format!("'{}'", word.replace('\'', r"'\''")) }
}

/// Two models can have the same file name in different folders, so a bit of the path goes in too.
pub fn launcher(name: &str, model: &Path) -> PathBuf {
    let id = model.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    data_dir().join("launch").join(format!("{}-{:04x}.sh", name.replace(['/', ':', ' '], "-"), id as u16))
}

/// Saves a script that starts the model with its tuned settings.
pub fn save_launcher(path: &Path, engine: &Engine, command: &[String]) -> Result<(), String> {
    let env: String = engine.env.iter().map(|(k, v)| format!("export {k}={}\n", shell(v))).collect();
    let line = command.iter().map(|w| shell(w)).collect::<Vec<_>>().join(" ");
    let body = format!("#!/bin/sh\n# Made by DOOMFORGE. When it says it is listening, open http://127.0.0.1:8080 to chat.\n{env}exec {line}\n");
    write_file(path, &body, 0o755)
}

/// Writes a file and the folders it's in.
pub fn write_file(path: &Path, body: &str, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let write = || -> std::io::Result<()> {
        fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))?;
        fs::write(path, body)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    };
    write().map_err(|e| format!("couldn't save {}: {e}", path.display()))
}

/// Puts text on the clipboard. Without a clipboard program, the terminal is asked to do it.
pub fn copy(text: &str) -> Result<(), String> {
    let quiet = Stdio::null;
    if let Ok(mut child) = Command::new("wl-copy").stdin(Stdio::piped()).stdout(quiet()).stderr(quiet()).spawn() {
        let sent = child.stdin.take().is_some_and(|mut to| to.write_all(text.as_bytes()).is_ok());
        if child.wait().is_ok_and(|s| s.success()) && sent {
            return Ok(());
        }
    }
    let mut out = std::io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes())).and_then(|()| out.flush()).map_err(|e| format!("couldn't copy: {e}"))
}

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0u32, |n, b| n << 8 | *b as u32) << (8 * (3 - three.len()));
        for i in 0..4 {
            out.push(if i <= three.len() { ABC[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(["f", "fo", "foo", "foob"].map(|s| base64(s.as_bytes())), ["Zg==", "Zm8=", "Zm9v", "Zm9vYg=="]);
    }

    #[test]
    fn odd_file_names_survive_a_shell() {
        assert_eq!(shell("/a/b-1.gguf"), "/a/b-1.gguf");
        assert_eq!(shell("it's here"), r"'it'\''s here'");
    }
}
