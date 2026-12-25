//! Finds model files and reads the facts written in their headers.
use crate::store;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Clone, Default)]
pub struct Model {
    pub path: PathBuf,
    pub name: String,  // the file's, or Ollama's
    pub title: String, // the same without the file-name junk
    pub size: u64,     // all parts together
    pub quant: String, // "Q4_K_M"
    pub max_context: u64,
    pub layers: u64,
    pub experts: u64, // above 0: a mixture-of-experts model
    pub guessers: Vec<Guesser>,
    pub advice: Option<Advice>,
    pub missing: Option<String>, // "part 2 of 3 is missing"
    pub ollama: bool,            // downloaded by Ollama
    pub eyes: Option<PathBuf>,   // the separate file that lets it look at pictures
}

/// A helper that guesses the next words so the big model only has to check them.
#[derive(Clone, Debug, PartialEq)]
pub enum Guesser {
    BuiltIn,
    File { path: PathBuf, kind: &'static str },
}

/// A known guesser that is not next to this model.
#[derive(Clone, Debug, PartialEq)]
pub struct Advice {
    pub file: &'static str,
    pub repo: &'static str,
    pub local: Option<PathBuf>, // the same file already found elsewhere on this machine
    pub remix: bool, // it was made for the original, and this is somebody's changed version
}

/// Guesser files that exist, by the start of the model's name. Checked on Hugging Face, December 2026.
/// Everything here is made by the llama.cpp team itself (ggml-org), except Inkling's (unsloth).
const GUESSERS: &[(&str, &str, &str)] = &[
    ("gptoss20b", "eagle3-gpt-oss-20b-Q8_0.gguf", "ggml-org/gpt-oss-20b-GGUF"),
    ("gptoss120b", "eagle3-gpt-oss-120b-Q8_0.gguf", "ggml-org/gpt-oss-120b-GGUF"),
    ("gemma426ba4b", "mtp-gemma-4-26B-A4B-it-Q8_0.gguf", "ggml-org/gemma-4-26B-A4B-it-GGUF"),
    ("gemma431b", "mtp-gemma-4-31B-it-Q8_0.gguf", "ggml-org/gemma-4-31B-it-GGUF"),
    ("gemma412b", "mtp-gemma-4-12B-it-Q8_0.gguf", "ggml-org/gemma-4-12B-it-GGUF"),
    ("gemma4e4b", "mtp-gemma-4-E4B-it-Q8_0.gguf", "ggml-org/gemma-4-E4B-it-GGUF"),
    ("gemma4e2b", "mtp-gemma-4-E2B-it-Q8_0.gguf", "ggml-org/gemma-4-E2B-it-GGUF"),
    ("qwen3.827b", "mtp-Qwen3.8-27B-Q8_0.gguf", "ggml-org/Qwen3.8-27B-GGUF"),
    ("qwen435ba3b", "mtp-Qwen4-35B-A3B-Q8_0.gguf", "ggml-org/Qwen4-35B-A3B-GGUF"),
    ("museglimmer1.530b", "dflash-Muse-Glimmer-1.5-30B-Q8_0.gguf", "ggml-org/Muse-Glimmer-1.5-30B-GGUF"),
    ("inkling2mini", "dspark-Inkling-2-Mini-Q8_0.gguf", "unsloth/Inkling-2-Mini-GGUF"),
];

/// Everything a search turned up, and where it looked.
#[derive(Clone, Default)]
pub struct Found {
    pub models: Vec<Model>,
    pub looked: Vec<(PathBuf, usize)>, // folder, and how many models came from it
    pub broken: Vec<String>,           // files that couldn't be read
}

type Header = HashMap<String, Value>;
enum Value {
    Num(u64),
    Text(String),
    Other,
}

/// A model file being read. Files come from strangers, so nothing may point past the end.
struct Source {
    file: BufReader<File>,
    left: u64,
}

fn bad() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Source {
    fn open(path: &Path) -> io::Result<Source> {
        let file = File::open(path)?;
        let left = file.metadata()?.len();
        Ok(Source { file: BufReader::new(file), left })
    }
    fn spend(&mut self, bytes: u64) -> io::Result<()> {
        self.left = self.left.checked_sub(bytes).ok_or_else(bad)?;
        Ok(())
    }
    fn read<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        self.spend(N as u64)?;
        let mut b = [0; N];
        self.file.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.read()?))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.read()?))
    }
    fn skip(&mut self, bytes: u64) -> io::Result<()> {
        self.spend(bytes)?;
        self.file.seek_relative(i64::try_from(bytes).map_err(|_| bad())?)
    }
    fn text(&mut self) -> io::Result<String> {
        let len = self.u64()?;
        if len > 1 << 24 {
            return Err(bad());
        }
        self.spend(len)?;
        let mut b = vec![0; len as usize];
        self.file.read_exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// The list of number blocks comes right after the facts: a name, the sizes, a type and a place for each.
    fn has_block(&mut self, count: u64, wanted: &str) -> io::Result<bool> {
        for _ in 0..count {
            if self.text()?.contains(wanted) {
                return Ok(true);
            }
            let sizes = u64::from(self.u32()?);
            self.skip(sizes * 8 + 12)?;
        }
        Ok(false)
    }

    fn value(&mut self, kind: u32, depth: u32) -> io::Result<Value> {
        Ok(match kind {
            4 | 5 => Value::Num(self.u32()? as u64),
            10 | 11 => Value::Num(self.u64()?),
            8 => Value::Text(self.text()?),
            9 => {
                let (kind, count) = (self.u32()?, self.u64()?);
                match kind {
                    // vocabularies have hundreds of thousands of words: skip, don't copy
                    8 if count < 1 << 24 => {
                        for _ in 0..count {
                            let len = self.u64()?;
                            self.skip(len)?;
                        }
                    }
                    9 if count < 1 << 16 && depth < 4 => {
                        for _ in 0..count {
                            self.value(kind, depth + 1)?;
                        }
                    }
                    0..=7 | 10..=12 => self.skip(width(kind).checked_mul(count).ok_or_else(bad)?)?,
                    _ => return Err(bad()),
                }
                Value::Other
            }
            0..=12 => {
                self.skip(width(kind))?;
                Value::Other
            }
            _ => return Err(bad()),
        })
    }
}

fn width(kind: u32) -> u64 {
    match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        _ => 8,
    }
}

/// Not a real fact in the file: how many blocks of numbers it has.
const WEIGHTS: &str = "(weights)";
/// Not a real fact either: whether the built-in guesser is really in there. Remixes often lose it and keep the label.
const GUESSER: &str = "(guesser)";

fn header(path: &Path) -> io::Result<Header> {
    let mut f = Source::open(path)?;
    if &f.read::<4>()? != b"GGUF" {
        return Err(bad());
    }
    let (_version, weights, count) = (f.u32()?, f.u64()?, f.u64()?);
    if count > 1 << 16 {
        return Err(bad());
    }
    let mut out = Header::new();
    out.insert(WEIGHTS.into(), Value::Num(weights));
    for _ in 0..count {
        let key = f.text()?;
        let kind = f.u32()?;
        let value = f.value(kind, 0)?;
        out.insert(key, value);
    }
    if num(&out, &format!("{}.nextn_predict_layers", arch(&out))) > 0 {
        // a model in parts may keep it in another part, so then the label has to do
        let there = num(&out, "split.count") > 1 || f.has_block(weights, ".nextn.").unwrap_or(false);
        out.insert(GUESSER.into(), Value::Num(there.into()));
    }
    Ok(out)
}

fn num(h: &Header, key: &str) -> u64 {
    match h.get(key) {
        Some(Value::Num(n)) => *n,
        _ => 0,
    }
}
fn word<'a>(h: &'a Header, key: &str) -> &'a str {
    match h.get(key) {
        Some(Value::Text(t)) => t,
        _ => "",
    }
}
fn arch(h: &Header) -> &str {
    word(h, "general.architecture")
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for path in store::entries(dir) {
        if path.is_dir() {
            if depth > 0 {
                walk(&path, depth - 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "gguf") {
            out.push(path);
        }
    }
}

/// "Model-00001-of-00002" -> ("Model", 1, 2)
fn part(stem: &str) -> Option<(&str, usize, usize)> {
    let (rest, total) = stem.rsplit_once("-of-")?;
    let (base, n) = rest.rsplit_once('-').filter(|(_, n)| n.len() == 5)?;
    Some((base, n.parse().ok()?, total.parse().ok()?))
}

/// The size of a model in several files, and what's missing from it.
fn whole(path: &Path, base: &str, total: usize) -> (u64, Option<String>) {
    let (mut size, mut have) = (0, HashSet::new());
    for p in store::entries(path.parent().unwrap_or(path)) {
        if let Some((_, n, _)) = part(&stem(&p)).filter(|(b, ..)| *b == base) {
            size += fs::metadata(&p).map_or(0, |m| m.len()); // follows links: the Hugging Face cache is full of them
            have.insert(n);
        }
    }
    let gap = (1..=total).find(|n| !have.contains(n));
    (size, gap.map(|n| format!("part {n} of {total} is missing")))
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// The quantization as people write it in file names.
fn quant(stem: &str) -> String {
    let upper = stem.to_uppercase();
    let starts = ["IQ", "Q", "MXFP", "BF16", "F16", "F32", "INT"];
    let mut best = String::new();
    for piece in upper.split(['-', '.']) {
        if starts.iter().any(|s| piece.strip_prefix(s).is_some_and(|r| r.is_empty() || r.as_bytes()[0].is_ascii_digit()))
            && piece.bytes().any(|b| b.is_ascii_digit())
        {
            best = piece.to_string();
        }
    }
    best
}

/// "Qwen3.8-27B-Q4_K_M" is a file name. "Qwen3.8 27B" is a name.
pub fn friendly(name: &str) -> String {
    let junk = ["UD", "IT", "QAT", "GGUF", "INSTRUCT", "PREVIEW", "NOMTP", "K", "S", "M", "L", "XL"];
    let name = name.rsplit_once('.').filter(|(_, end)| !end.contains('-') && !quant(end).is_empty()).map_or(name, |(start, _)| start);
    let keep = |w: &&str| {
        let date = w.len() == 4 && w.bytes().all(|b| b.is_ascii_digit());
        !date && !junk.contains(&w.to_uppercase().as_str()) && quant(w).is_empty()
    };
    let words: Vec<&str> = name.split('-').filter(keep).collect();
    if words.is_empty() { name.into() } else { words.join(" ") }
}

/// How much it was shrunk, for files whose name doesn't say. These are llama.cpp's own numbers for it.
fn quant_by_number(n: u64) -> &'static str {
    let known = [(0, "F32"), (1, "F16"), (2, "Q4_0"), (7, "Q8_0"), (10, "Q2_K"), (11, "Q3_K_S"), (12, "Q3_K_M"), (13, "Q3_K_L"), (14, "Q4_K_S"), (15, "Q4_K_M"), (16, "Q5_K_S"), (17, "Q5_K_M"), (18, "Q6_K"), (32, "BF16"), (38, "MXFP4")];
    known.iter().find(|k| k.0 == n).map_or("", |k| k.1)
}

/// A name with everything but its letters, digits and dots taken out, to compare names with.
fn bare(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric() || *c == '.').collect::<String>().to_lowercase()
}

/// The kind of guesser a file is, if it is one. They ship next to their model.
fn helper(name: &str, h: &Header) -> Option<&'static str> {
    let name = name.to_lowercase();
    match arch(h) {
        "eagle3" => Some("draft-eagle3"),
        _ if name.starts_with("dspark-") => Some("draft-dspark"),
        // llama.cpp works out by itself which kind of DFlash it is
        a if a.starts_with("dflash") => Some("draft-dflash"),
        _ if name.starts_with("mtp-") => Some("draft-mtp"),
        _ => None,
    }
}

/// A guesser file that's worth downloading for this model.
fn advice(title: &str, h: &Header) -> Option<Advice> {
    let names = [bare(&friendly(word(h, "general.name"))), bare(title)];
    let known = GUESSERS.iter().find(|g| names.iter().any(|n| n.contains(g.0)))?;
    Some(Advice { file: known.1, repo: known.2, local: None, remix: !names.iter().any(|n| n.trim_end_matches("it").ends_with(known.0)) })
}

/// One model file's own facts. None when it isn't a model you can chat with.
fn model(path: &Path, name: &str, h: &Header) -> Option<Model> {
    let a = arch(h);
    let max_context = num(h, &format!("{a}.context_length"));
    // some files hold only a word list. The first part of a model in parts may be empty too, but says so
    let hollow = num(h, WEIGHTS) == 0 && num(h, "split.count") == 0;
    if hollow || a.is_empty() || a.contains("embed") || a.contains("bert") || max_context < 2048 || helper(name, h).is_some() {
        return None;
    }
    let named = quant(name);
    let title = friendly(name);
    Some(Model {
        path: path.into(),
        size: fs::metadata(path).map_or(0, |m| m.len()),
        quant: if named.is_empty() { quant_by_number(num(h, "general.file_type")).into() } else { named },
        max_context,
        layers: num(h, &format!("{a}.block_count")),
        experts: num(h, &format!("{a}.expert_count")),
        guessers: if num(h, GUESSER) > 0 { vec![Guesser::BuiltIn] } else { vec![] },
        advice: advice(&title, h),
        name: name.into(),
        title,
        ..Model::default()
    })
}

/// The facts about one file, for example the one another program is running.
pub fn look(path: &Path) -> Option<Model> {
    model(path, &stem(path), &header(path).ok()?)
}

/// Every model you can chat with in these folders. A single .gguf file works too.
pub fn scan(places: &[PathBuf]) -> Found {
    let mut found = Found::default();
    let mut helpers = HashMap::new();
    let mut seen = HashSet::new(); // the same file can be reached twice through links
    for place in places {
        let mut files = Vec::new();
        if place.is_file() {
            files.push(place.clone());
        } else {
            walk(place, 6, &mut files);
        }
        files.sort();
        files.retain(|p| seen.insert(fs::canonicalize(p).unwrap_or_else(|_| p.clone())) && !store::file_name(p).to_lowercase().contains("mmproj"));
        let before = found.models.len();
        read_folder(&files, &mut found, &mut helpers);
        read_ollama(place, &mut seen, &mut found);
        found.looked.push((place.clone(), found.models.len() - before));
    }
    // two files of the same model: the junk is what tells them apart
    let titles: Vec<String> = found.models.iter().map(|m| m.title.clone()).collect();
    for m in &mut found.models {
        if let Some(a) = &mut m.advice {
            a.local = helpers.get(a.file).cloned();
        }
        if titles.iter().filter(|t| **t == m.title).count() > 1 {
            m.title = m.name.clone();
        }
    }
    found.models.sort_by_key(|m| m.size);
    found
}

fn read_folder(files: &[PathBuf], found: &mut Found, helpers: &mut HashMap<String, PathBuf>) {
    let mut headers = Vec::new();
    for path in files {
        match header(path) {
            Ok(h) => {
                if helper(&stem(path), &h).is_some() && num(&h, WEIGHTS) > 0 {
                    helpers.entry(store::file_name(path)).or_insert_with(|| path.clone());
                }
                headers.push((path, h));
            }
            Err(_) => found.broken.push(store::file_name(path)),
        }
    }
    let mut models = Vec::new();
    for (path, h) in &headers {
        let name = stem(path);
        let split = part(&name);
        if split.is_some_and(|(_, n, _)| n != 1) {
            continue;
        }
        let Some(mut m) = model(path, split.map_or(name.as_str(), |s| s.0), h) else { continue };
        if let Some((base, _, total)) = split {
            (m.size, m.missing) = whole(path, base, total);
        }
        m.eyes = path.parent().and_then(|dir| store::entries(dir).into_iter().find(|p| store::file_name(p).to_lowercase().contains("mmproj")));
        models.push(m);
    }
    for m in &mut models {
        let home = m.path.parent().map(Path::to_path_buf).unwrap_or_default();
        let alone = headers.iter().filter(|(p, h)| p.parent() == Some(&home) && helper(&stem(p), h).is_none() && part(&stem(p)).is_none_or(|s| s.1 == 1)).count() == 1;
        let mut files: Vec<(&PathBuf, &'static str)> = Vec::new();
        for (p, h) in &headers {
            let Some(kind) = helper(&stem(p), h) else { continue };
            // next to the model, or in a folder of guessers next to it
            let near = p.parent() == Some(&home) || p.parent().and_then(Path::parent) == Some(&home);
            if !near {
                continue;
            }
            // A known helper for a different model is a mismatch even in a folder with one model.
            let filename = store::file_name(p);
            let matches = if GUESSERS.iter().any(|g| g.1 == filename) {
                m.advice.as_ref().is_some_and(|a| a.file == filename)
            } else {
                alone || bare(&friendly(&stem(p))).contains(&bare(&m.title))
            };
            if !matches {
                continue;
            }
            // one of each kind is enough, and a lightly shrunk one is the best deal
            match files.iter_mut().find(|f| f.1 == kind) {
                Some(old) if stem(p).contains("Q8") => old.0 = p,
                Some(_) => {}
                None => files.push((p, kind)),
            }
        }
        m.guessers.extend(files.into_iter().map(|(p, kind)| Guesser::File { path: p.clone(), kind }));
        if !m.guessers.is_empty() {
            m.advice = None;
        }
    }
    found.models.extend(models);
}

/// Ollama gives its files a number for a name, and keeps the real names in small lists called manifests.
fn read_ollama(place: &Path, seen: &mut HashSet<PathBuf>, found: &mut Found) {
    let shelf = place.join("manifests");
    if !place.join("blobs").is_dir() || !shelf.is_dir() {
        return;
    }
    let mut lists = Vec::new();
    let mut folders = vec![shelf.clone()];
    while let Some(dir) = folders.pop() {
        for p in store::entries(&dir) {
            if p.is_dir() { folders.push(p) } else { lists.push(p) }
        }
    }
    lists.sort();
    for list in lists {
        let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(&fs::read(&list).unwrap_or_default()) else { continue };
        let file = |kind: &str| -> Option<PathBuf> {
            let layer = manifest["layers"].as_array()?.iter().find(|l| l["mediaType"] == format!("application/vnd.ollama.image.{kind}"))?;
            Some(place.join("blobs").join(layer["digest"].as_str()?.replace(':', "-")))
        };
        // registry.ollama.ai/library/qwen3.8/27b -> qwen3.8:27b
        let full = list.strip_prefix(&shelf).unwrap_or(&list).to_string_lossy().into_owned();
        let short = full.strip_prefix("registry.ollama.ai/").unwrap_or(&full);
        let short = short.strip_prefix("library/").unwrap_or(short);
        let Some((name, tag)) = short.rsplit_once('/') else { continue };
        let name = format!("{name}:{tag}");
        let Some(path) = file("model") else { continue };
        if !seen.insert(fs::canonicalize(&path).unwrap_or_else(|_| path.clone())) {
            continue; // the same model under a second name
        }
        let Ok(h) = header(&path) else {
            found.broken.push(format!("{name} (Ollama)"));
            continue;
        };
        let Some(mut m) = model(&path, &name, &h) else { continue };
        (m.title, m.ollama, m.eyes) = (name, true, file("projector"));
        let draft = file("draft").and_then(|p| Some((helper("mtp-", &header(&p).ok()?)?, p)));
        m.guessers.extend(draft.map(|(kind, path)| Guesser::File { path, kind }));
        if !m.guessers.is_empty() {
            m.advice = None;
        }
        found.models.push(m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lose_the_junk() {
        for (file, name) in [
            ("Qwen3.8-27B-Q4_K_M", "Qwen3.8 27B"),
            ("Devstral-Small-2-24B-Instruct-2512-Q4_K_M", "Devstral Small 2 24B"),
            ("gpt-oss-20b-heretic-ara-v3.MXFP4_MOE", "gpt oss 20b heretic ara v3"),
            ("Muse-Glimmer-1.5-30B-INT4-Q4_K", "Muse Glimmer 1.5 30B"),
            ("gemma-4-26B-A4B-it-QAT-Q4_0", "gemma 4 26B A4B"),
        ] {
            assert_eq!(friendly(file), name);
        }
    }

    /// A small but valid model file. Every value is text or a number.
    fn file(facts: &[(&str, Value)]) -> Vec<u8> {
        let text = |t: &str| [&(t.len() as u64).to_le_bytes(), t.as_bytes()].concat();
        let mut out = [&b"GGUF"[..], &3u32.to_le_bytes(), &1u64.to_le_bytes(), &(facts.len() as u64).to_le_bytes()].concat();
        for (key, value) in facts {
            out.extend(text(key));
            match value {
                Value::Num(n) => out.extend([&4u32.to_le_bytes()[..], &(*n as u32).to_le_bytes()].concat()),
                Value::Text(t) => out.extend([&8u32.to_le_bytes()[..], &text(t)].concat()),
                Value::Other => {}
            }
        }
        out
    }
    /// The start of a block of numbers, as it's listed after the facts.
    fn block(name: &str) -> Vec<u8> {
        [&(name.len() as u64).to_le_bytes()[..], name.as_bytes(), &1u32.to_le_bytes(), &[0; 20]].concat()
    }
    fn llama(name: &str, guesser: u64) -> Vec<u8> {
        let inside = if guesser > 0 { block("blk.40.nextn.eh_proj.weight") } else { vec![] };
        [label(name, guesser), inside].concat()
    }
    /// Only says that it has a guesser.
    fn label(name: &str, guesser: u64) -> Vec<u8> {
        file(&[
            ("general.architecture", Value::Text("llama".into())),
            ("general.name", Value::Text(name.into())),
            ("general.file_type", Value::Num(15)),
            ("llama.context_length", Value::Num(32768)),
            ("llama.block_count", Value::Num(41)),
            ("llama.nextn_predict_layers", Value::Num(guesser)),
        ])
    }
    /// An empty folder of its own for one test, removed again at the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("doomforge-{name}-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }
        fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, bytes).unwrap();
            path
        }
        fn scan(&self) -> Found {
            scan(std::slice::from_ref(&self.0))
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn hostile_files_cannot_hang_it() {
        let dir = Folder::new("hostile");
        let start = |count: u64| [&b"GGUF"[..], &3u32.to_le_bytes(), &0u64.to_le_bytes(), &count.to_le_bytes(), &1u64.to_le_bytes(), b"k", &9u32.to_le_bytes()].concat();
        // a list of 2^63 numbers, which used to send the reader backwards forever
        dir.put("endless.gguf", &[start(9), 10u32.to_le_bytes().into(), (1u64 << 63).to_le_bytes().into()].concat());
        // lists inside lists inside lists
        dir.put("nested.gguf", &[start(1), [&9u32.to_le_bytes()[..], &1u64.to_le_bytes()].concat().repeat(50_000)].concat());
        dir.put("cut.gguf", &llama("Cut", 0)[..60]);
        dir.put("fine.gguf", &llama("Fine", 0));
        // a word list without a model: nothing wrong with it, but nothing to run either
        let mut words = llama("Words", 0);
        words[8] = 0;
        dir.put("words.gguf", &words);
        let found = dir.scan();
        assert_eq!(found.models.len(), 1);
        assert_eq!(found.broken, ["cut.gguf", "endless.gguf", "nested.gguf"]);
        assert_eq!((found.models[0].layers, found.models[0].quant.as_str()), (41, "Q4_K_M"));
    }

    #[test]
    fn models_in_parts_count_all_of_them() {
        let dir = Folder::new("parts");
        let one = dir.put("blobs/a", &llama("Big", 0));
        let two = dir.put("blobs/b", &[0; 5000]);
        // the Hugging Face cache is all links
        fs::create_dir_all(dir.0.join("snapshot")).unwrap();
        std::os::unix::fs::symlink(&one, dir.0.join("snapshot/Big-Q4_0-00001-of-00002.gguf")).unwrap();
        std::os::unix::fs::symlink(&two, dir.0.join("snapshot/Big-Q4_0-00002-of-00002.gguf")).unwrap();
        let m = &dir.scan().models[0];
        assert!(m.size > 5000 && m.missing.is_none());
        fs::remove_file(dir.0.join("snapshot/Big-Q4_0-00002-of-00002.gguf")).unwrap();
        assert_eq!(dir.scan().models[0].missing.as_deref(), Some("part 2 of 2 is missing"));
    }

    #[test]
    fn guessers_go_with_their_own_model() {
        let dir = Folder::new("guessers");
        let eagle = file(&[("general.architecture", Value::Text("eagle3".into()))]);
        dir.put("Alpha-7B-Q4_0.gguf", &llama("Alpha 7B", 1));
        dir.put("Beta-7B-Q4_0.gguf", &llama("Beta 7B", 0));
        dir.put("MTP/mtp-Alpha-7B-BF16.gguf", &llama("Alpha 7B", 1));
        dir.put("MTP/mtp-Alpha-7B-Q8_0.gguf", &llama("Alpha 7B", 1));
        dir.put("eagle3-Alpha-7B.gguf", &eagle);
        let found = dir.scan();
        let kinds = |title: &str| -> Vec<String> {
            let m = found.models.iter().find(|m| m.title == title).unwrap();
            m.guessers.iter().map(|g| match g { Guesser::BuiltIn => "built in".into(), Guesser::File { path, kind } => format!("{kind} {}", stem(path)) }).collect()
        };
        assert_eq!(found.models.len(), 2);
        assert_eq!(kinds("Alpha 7B"), ["built in", "draft-mtp mtp-Alpha-7B-Q8_0", "draft-eagle3 eagle3-Alpha-7B"]);
        assert!(kinds("Beta 7B").is_empty());
    }

    #[test]
    fn missing_guessers_are_pointed_out() {
        let dir = Folder::new("advice");
        dir.put("a/gemma-4-26B-A4B-it-QAT-Q4_0.gguf", &llama("Gemma 4 26B A4B It Qat", 0));
        dir.put("b/gpt-oss-20b-heretic-v3.gguf", &llama("Gpt Oss 20b Heretic", 0));
        dir.put("c/medgemma-2-26B-A4B-it-Q4_0.gguf", &llama("Medgemma 2 26B A4B It", 0));
        dir.put("d/Qwen3.8-27B-Q4_K_M.gguf", &llama("Qwen3.8 27B", 1));
        let found = dir.scan();
        let advice = |start: &str| found.models.iter().find(|m| m.name.starts_with(start)).unwrap().advice.clone();
        assert_eq!(advice("gemma").map(|a| (a.file, a.remix)), Some(("mtp-gemma-4-26B-A4B-it-Q8_0.gguf", false)));
        assert_eq!(advice("gpt").map(|a| (a.file, a.remix)), Some(("eagle3-gpt-oss-20b-Q8_0.gguf", true)));
        assert_eq!(advice("medgemma"), None); // built on Gemma, but not the model these files were made for
        assert_eq!(advice("Qwen"), None); // has one already
    }

    #[test]
    fn a_guesser_that_was_stripped_out_is_not_offered() {
        let dir = Folder::new("stripped");
        dir.put("Whole.gguf", &llama("Whole", 1));
        dir.put("Stripped.gguf", &[label("Stripped", 1), block("blk.39.attn_q.weight")].concat());
        let found = dir.scan();
        let has = |name: &str| !found.models.iter().find(|m| m.name == name).unwrap().guessers.is_empty();
        assert!(has("Whole") && !has("Stripped"));
    }

    #[test]
    fn a_known_helper_elsewhere_is_advice_not_an_automatic_match() {
        let dir = Folder::new("local-helper");
        dir.put("models/gpt-oss-20b-heretic.gguf", &llama("Gpt Oss 20b Heretic", 0));
        dir.put("other/Alpha.gguf", &llama("Alpha", 0));
        let eagle = file(&[("general.architecture", Value::Text("eagle3".into()))]);
        let path = dir.put("other/eagle3-gpt-oss-20b-Q8_0.gguf", &eagle);
        let found = scan(&[dir.0.join("models"), dir.0.join("other")]);
        assert!(found.models.iter().all(|m| m.guessers.is_empty()));
        let suggestion = found.models.iter().find_map(|m| m.advice.as_ref()).unwrap();
        assert!(suggestion.remix);
        assert_eq!(suggestion.local.as_ref(), Some(&path));
        fs::write(path, b"damaged").unwrap();
        assert!(dir.scan().models.iter().all(|m| m.advice.as_ref().is_none_or(|a| a.local.is_none())));
    }

    #[test]
    fn ollama_models_get_their_names_back() {
        let dir = Folder::new("ollama");
        dir.put("blobs/sha256-aa", &llama("Gpt Oss 20b", 0));
        dir.put("blobs/sha256-bb", &file(&[("general.architecture", Value::Text("eagle3".into()))]));
        let layer = |kind: &str, id: &str| format!(r#"{{"mediaType":"application/vnd.ollama.image.{kind}","digest":"sha256:{id}"}}"#);
        let list = format!(r#"{{"layers":[{},{},{}]}}"#, layer("template", "cc"), layer("model", "aa"), layer("draft", "bb"));
        dir.put("manifests/registry.ollama.ai/library/gpt-oss/20b", list.as_bytes());
        dir.put("manifests/registry.ollama.ai/library/gpt-oss/latest", list.as_bytes());
        dir.put("manifests/registry.ollama.ai/someone/broken/7b", b"not json");
        let found = dir.scan();
        assert_eq!(found.models.len(), 1);
        let m = &found.models[0];
        assert_eq!((m.title.as_str(), m.ollama, m.quant.as_str()), ("gpt-oss:20b", true, "Q4_K_M"));
        assert_eq!(m.guessers, [Guesser::File { path: dir.0.join("blobs/sha256-bb"), kind: "draft-eagle3" }]);
        assert_eq!(found.looked, [(dir.0.clone(), 1)]);
    }
}
