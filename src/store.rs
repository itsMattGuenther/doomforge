//! Settings and results. Two small JSON files on this machine; nothing is ever sent anywhere.
use crate::{forge::Outcome, rig::Rig};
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

#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub model: PathBuf,
    pub rig: Rig,
    pub outcome: Outcome,
}

fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}
fn base(var: &str, fallback: &str) -> PathBuf {
    env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or(home().join(fallback)).join("doomforge")
}
pub fn data_dir() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}
fn config_file() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config").join("config.json")
}
fn results_file() -> PathBuf {
    data_dir().join("results.json")
}

fn load<T: DeserializeOwned + Default>(path: &Path) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{} is damaged: {e}", path.display())),
        Err(_) => Ok(T::default()),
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
    all.retain(|s| s.model != new.model || !s.rig.same(&new.rig));
    all.push(new);
    save(&results_file(), all)
}

/// Where models usually live, when no folder was given.
pub fn usual_places() -> Vec<PathBuf> {
    [".lmstudio/models", ".cache/llama.cpp", ".cache/huggingface/hub", "models"]
        .iter()
        .map(|p| home().join(p))
        .filter(|p| p.is_dir())
        .collect()
}

pub fn find_llama(config: &Config) -> Option<PathBuf> {
    let on_path = env::var_os("PATH").map(|p| env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default();
    config.llama.clone().into_iter().chain(on_path).map(|d| d.join("llama-server")).find(|p| p.is_file())
}

/// Quote for a POSIX shell when needed.
pub fn shell(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./:=,+@".contains(c);
    if !word.is_empty() && word.chars().all(plain) { word.into() } else { format!("'{}'", word.replace('\'', r"'\''")) }
}

pub fn launcher(name: &str) -> PathBuf {
    data_dir().join("launch").join(format!("{}.sh", name.replace('/', "-")))
}

/// Saves a script that starts the model with its tuned settings.
pub fn save_launcher(name: &str, command: &[String]) -> Result<PathBuf, String> {
    let path = launcher(name);
    let line = command.iter().map(|w| shell(w)).collect::<Vec<_>>().join(" ");
    let body = format!("#!/bin/sh\n# Made by DOOMFORGE. When it says it is listening, open http://127.0.0.1:8080 to chat.\nexec {line}\n");
    let write = || -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(&path, body)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
    };
    write().map_err(|e| format!("couldn't save {}: {e}", path.display()))?;
    Ok(path)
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
