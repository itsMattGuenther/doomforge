//! The engine: llama.cpp's llama-server. Finds one on this PC and asks it what it can do,
//! so DOOMFORGE never tries a setting it doesn't know and never misses that the card is idle.
use crate::store;
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Default)]
pub struct Engine {
    pub start: Vec<String>, // the program, plus "serve" when it's llama.cpp's all-in-one `llama`
    pub env: Vec<(String, String)>,
    pub from: String,  // "llama.cpp", "LM Studio 2.86.1", "Ollama"
    pub build: String, // "13548"
    pub cards: Vec<Card>,
    words: HashSet<String>, // every option and value its help text mentions
}

/// A graphics card, as the engine sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub name: String,
    pub total_mib: u64,
}

impl Engine {
    /// Does it know this option, or this value of an option?
    pub fn knows(&self, word: &str) -> bool {
        self.words.contains(word)
    }

    /// Does it know every option in here, and every kind of guesser?
    pub fn takes(&self, args: &[String]) -> bool {
        let kinds = args.windows(2).filter(|w| w[0] == "--spec-type").flat_map(|w| w[1].split(','));
        args.iter().filter(|a| a.starts_with('-')).map(String::as_str).chain(kinds).all(|w| self.knows(w))
    }

    /// The whole command that runs a model with these settings. Only this computer can reach it.
    pub fn line(&self, model: &Path, context: u64, args: &[String], port: u16) -> Vec<String> {
        let mut c = self.start.clone();
        c.extend(["-m", &model.to_string_lossy(), "-c", &context.to_string(), "-np", "1", "--host", "127.0.0.1", "--port", &port.to_string()].map(String::from));
        if self.knows("--cors-origins") {
            c.extend(["--cors-origins", "localhost"].map(String::from)); // web pages from elsewhere can't use it
        }
        c.extend_from_slice(args);
        c
    }

    pub fn path(&self) -> &str {
        self.start.first().map_or("", |p| p)
    }

    /// "llama.cpp, build 13548"
    pub fn title(&self) -> String {
        if self.build.is_empty() { self.from.clone() } else { format!("{}, build {}", self.from, self.build) }
    }

    /// What it says when asked one question. Stops waiting after a while: a broken driver can hang it.
    fn ask(&self, question: &str) -> String {
        let out = Command::new("timeout").arg("15").args(&self.start).arg(question).envs(self.env.iter().cloned()).output();
        out.map(|o| String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned()).unwrap_or_default()
    }

    /// Fills in the rest. False when it isn't a working llama-server.
    fn meet(&mut self) -> bool {
        let cut = |c: char| c.is_whitespace() || ",|[]()<>'".contains(c);
        self.words = self.ask("--help").split(cut).filter(|w| !w.is_empty()).map(String::from).collect();
        if !self.knows("--ctx-size") {
            return false;
        }
        self.build = build(&self.ask("--version"));
        self.cards = cards(&self.ask("--list-devices"));
        true
    }
}

/// "version: 1.2.0-dev (build 13548, commit 18e1bd7e5)" or, in older ones, "version: 8681 (18e1bd7e5)".
fn build(text: &str) -> String {
    let line = text.lines().find_map(|l| l.trim().strip_prefix("version:")).unwrap_or("");
    let words: Vec<&str> = line.split(|c: char| !c.is_alphanumeric() && c != '.').filter(|w| !w.is_empty()).collect();
    let after = |name: &str| words.iter().position(|w| *w == name).and_then(|i| words.get(i + 1)).copied();
    // Ollama and LM Studio build their own and don't count: the commit says more
    after("build").filter(|b| b.len() > 2).or(after("commit")).or(words.first().copied()).unwrap_or("").into()
}

/// "  CUDA0: NVIDIA GeForce RTX 4090 (24109 MiB, 22095 MiB free)"
fn cards(text: &str) -> Vec<Card> {
    let card = |line: &str| {
        let (name, memory) = line.split_once(": ")?.1.rsplit_once(" (")?;
        let total_mib = memory.split_once(" MiB, ")?.0.parse().ok()?;
        let name = name.trim_start_matches("NVIDIA ").to_string();
        (total_mib > 0).then_some(Card { name, total_mib })
    };
    text.lines().filter(|l| l.ends_with(" MiB free)")).filter_map(card).collect()
}

/// The first engine that can use the graphics card, or else the first one that works at all.
/// A folder the person chose always wins.
pub fn find(chosen: Option<&Path>) -> Option<Engine> {
    let mut spare = None;
    for mut engine in candidates(chosen) {
        if !engine.meet() {
            continue;
        }
        if !engine.cards.is_empty() || chosen.is_some_and(|c| Path::new(engine.path()).starts_with(c)) {
            return Some(engine);
        }
        spare = spare.or(Some(engine));
    }
    spare
}

/// Everywhere an engine may be: the chosen folder, the usual install, then the ones inside LM Studio and Ollama.
fn candidates(chosen: Option<&Path>) -> Vec<Engine> {
    let plain = |start: Vec<String>| Engine { start, from: "llama.cpp".into(), ..Engine::default() };
    let text = |p: PathBuf| p.to_string_lossy().into_owned();
    let mut folders: Vec<PathBuf> = chosen.map(Path::to_path_buf).into_iter().collect();
    folders.extend(env::var_os("PATH").iter().flat_map(env::split_paths));
    folders.extend([store::home().join(".local/bin")]);
    let mut out = Vec::new();
    for dir in &folders {
        if dir.join("llama-server").is_file() {
            out.push(plain(vec![text(dir.join("llama-server"))]));
        } else if dir.join("llama").is_file() {
            out.push(plain(vec![text(dir.join("llama")), "serve".into()]));
        }
    }
    out.extend(lm_studio(&store::home().join(".lmstudio/extensions/backends")));
    for dir in ["/usr/lib/ollama", "/usr/local/lib/ollama"].map(Path::new) {
        out.extend(ollama(dir));
    }
    out
}

/// LM Studio keeps one engine per kind of card, in several versions, and its CUDA libraries apart.
fn lm_studio(dir: &Path) -> Vec<Engine> {
    let mut found: Vec<(usize, Vec<u32>, PathBuf)> = Vec::new();
    for path in store::entries(dir) {
        let name = store::file_name(&path);
        let Some((kind, version)) = name.rsplit_once('-') else { continue };
        if !name.starts_with("llama.cpp-") || !path.join("llama-server").is_file() {
            continue;
        }
        let rank = ["cuda12", "cuda", "rocm", "vulkan"].iter().position(|k| kind.contains(k)).unwrap_or(4);
        let version = version.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        match found.iter_mut().find(|f| f.0 == rank) {
            Some(old) if old.1 < version => *old = (rank, version, path),
            Some(_) => {}
            None => found.push((rank, version, path)),
        }
    }
    found.sort();
    let engine = |(_, version, path): (usize, Vec<u32>, PathBuf)| {
        let manifest = fs::read(path.join("backend-manifest.json")).unwrap_or_default();
        let manifest: serde_json::Value = serde_json::from_slice(&manifest).unwrap_or_default();
        let parts = manifest["vendor_lib_package_names"].as_array().cloned().unwrap_or_default();
        let folders = [path.clone()].into_iter().chain(parts.iter().filter_map(|p| p.as_str()).map(|p| dir.join("vendor").join(p)));
        let version = version.iter().map(u32::to_string).collect::<Vec<_>>().join(".");
        Engine {
            start: vec![path.join("llama-server").to_string_lossy().into_owned()],
            env: vec![("LD_LIBRARY_PATH".into(), folders.map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>().join(":"))],
            from: format!("LM Studio {version}"),
            ..Engine::default()
        }
    };
    found.into_iter().map(engine).collect()
}

/// Ollama keeps its graphics card support in folders next to the engine, and has to be told which one to load.
fn ollama(dir: &Path) -> Vec<Engine> {
    let server = dir.join("llama-server");
    if !server.is_file() {
        return vec![];
    }
    let engine = |env| Engine { start: vec![server.to_string_lossy().into_owned()], env, from: "Ollama".into(), ..Engine::default() };
    let mut backends: Vec<PathBuf> = store::entries(dir)
        .into_iter()
        .filter(|d| d.is_dir())
        .flat_map(|d| store::entries(&d))
        .filter(|f| ["libggml-cuda.so", "libggml-hip.so", "libggml-vulkan.so"].contains(&store::file_name(f).as_str()))
        .collect();
    backends.sort();
    let with_card = backends.iter().rev().map(|b| {
        let folders = format!("{}:{}", dir.display(), b.parent().unwrap_or(dir).display());
        engine(vec![("LD_LIBRARY_PATH".into(), folders), ("GGML_BACKEND_PATH".into(), b.to_string_lossy().into_owned())])
    });
    with_card.chain([engine(vec![])]).collect()
}

/// For tests: an engine that knows exactly these words.
#[cfg(test)]
pub fn knowing(words: &str) -> Engine {
    Engine { start: vec!["llama-server".into()], words: words.split_whitespace().map(String::from).collect(), ..Engine::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_old_and_new() {
        assert_eq!(build("version: 1.2.0-dev (build 13548, commit 18e1bd7e5)\nbuilt with GNU"), "13548");
        assert_eq!(build("version: 1.0.0-dev (build 1, commit 52f6e0247)"), "52f6e0247");
        assert_eq!(build("version: 8681 (18e1bd7e5)"), "8681");
        assert_eq!(build("error while loading shared libraries"), "");
    }

    #[test]
    fn cards_of_every_brand() {
        let text = "Available devices:\n  CUDA0: NVIDIA GeForce RTX 4090 (24109 MiB, 22095 MiB free)\n  Vulkan0: AMD Radeon RX 7900 XTX (RADV NAVI31) (24560 MiB, 23000 MiB free)\n  BLAS: OpenBLAS (0 MiB, 0 MiB free)\n";
        let card = |name: &str, total_mib| Card { name: name.into(), total_mib };
        assert_eq!(cards(text), [card("GeForce RTX 4090", 24109), card("AMD Radeon RX 7900 XTX (RADV NAVI31)", 24560)]);
        assert!(cards("Available devices:\n  (none)").is_empty());
    }

    #[test]
    fn old_engines_are_not_asked_for_new_tricks() {
        let args = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let old = knowing("--spec-type none ngram-mod -ub");
        assert!(old.takes(&args("-ub 2048 --spec-type ngram-mod")));
        assert!(!old.takes(&args("--spec-type draft-mtp")));
        assert!(!old.takes(&args("--spec-type draft-mtp,ngram-mod")));
        assert!(!old.takes(&args("--moe-cache-fit")));
    }
}
