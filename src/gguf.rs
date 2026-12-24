//! Finds model files and reads the facts written in their headers.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Model {
    pub path: PathBuf,
    pub name: String,       // the file's
    pub title: String,      // the same without the file-name junk
    pub size: u64,          // all parts together
    pub quant: String,      // "Q4_K_M"
    pub max_context: u64,
    pub experts: u64,       // above 0: a mixture-of-experts model
    pub speedup: Option<Speedup>,
}

/// A helper that guesses the next words so the big model only has to check them.
#[derive(Clone, PartialEq)]
pub enum Speedup {
    BuiltIn,
    File { path: PathBuf, kind: &'static str },
}

type Header = HashMap<String, Value>;
enum Value {
    Num(u64),
    Text(String),
    Other,
}

fn read<const N: usize>(f: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    f.read_exact(&mut b)?;
    Ok(b)
}
fn u32(f: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(read(f)?))
}
fn u64(f: &mut impl Read) -> io::Result<u64> {
    Ok(u64::from_le_bytes(read(f)?))
}
fn text(f: &mut impl Read) -> io::Result<String> {
    let len = u64(f)?;
    if len > 1 << 24 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut b = vec![0; len as usize];
    f.read_exact(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}
fn width(kind: u32) -> i64 {
    match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        _ => 8,
    }
}

fn value(f: &mut BufReader<File>, kind: u32) -> io::Result<Value> {
    Ok(match kind {
        4 | 5 => Value::Num(u32(f)? as u64),
        10 | 11 => Value::Num(u64(f)?),
        8 => Value::Text(text(f)?),
        9 => {
            let (kind, count) = (u32(f)?, u64(f)?);
            if kind == 8 || kind == 9 {
                for _ in 0..count {
                    if kind == 8 {
                        let len = u64(f)?; // vocabularies have hundreds of thousands: skip, don't copy
                        f.seek_relative(i64::try_from(len).map_err(|_| io::ErrorKind::InvalidData)?)?;
                    } else {
                        value(f, kind)?;
                    }
                }
            } else {
                f.seek_relative(width(kind).saturating_mul(count as i64))?;
            }
            Value::Other
        }
        0..=12 => {
            f.seek_relative(width(kind))?;
            Value::Other
        }
        _ => return Err(io::ErrorKind::InvalidData.into()),
    })
}

fn header(path: &Path) -> io::Result<Header> {
    let mut f = BufReader::new(File::open(path)?);
    if &read::<4>(&mut f)? != b"GGUF" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let (_version, _tensors, count) = (u32(&mut f)?, u64(&mut f)?, u64(&mut f)?);
    let mut out = Header::new();
    for _ in 0..count {
        let key = text(&mut f)?;
        let kind = u32(&mut f)?;
        out.insert(key, value(&mut f, kind)?);
    }
    Ok(out)
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if depth > 0 {
                walk(&path, depth - 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "gguf") {
            out.push(path);
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// "Model-00001-of-00002" -> ("Model", "00001")
fn part(stem: &str) -> Option<(&str, &str)> {
    let (rest, _total) = stem.rsplit_once("-of-")?;
    rest.rsplit_once('-').filter(|(_, n)| n.len() == 5 && n.bytes().all(|b| b.is_ascii_digit()))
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

/// Every chat-sized model under these folders. A single .gguf file works too.
pub fn scan(places: &[PathBuf]) -> Vec<Model> {
    let mut files = Vec::new();
    for place in places {
        if place.is_file() {
            files.push(place.clone());
        } else {
            walk(place, 6, &mut files);
        }
    }
    files.sort();
    let mut seen = HashSet::new(); // the same folder can be reached twice through links
    files.retain(|p| seen.insert(fs::canonicalize(p).unwrap_or_else(|_| p.clone())));
    let headers: Vec<(PathBuf, Header)> = files
        .into_iter()
        .filter(|p| !file_name(p).to_lowercase().contains("mmproj"))
        .filter_map(|p| header(&p).ok().map(|h| (p, h)))
        .collect();
    let num = |h: &Header, key: &str| match h.get(key) {
        Some(Value::Num(n)) => *n,
        _ => 0,
    };
    let arch = |h: &Header| match h.get("general.architecture") {
        Some(Value::Text(t)) => t.clone(),
        _ => String::new(),
    };
    // helper files ship next to their model
    let helper = |p: &Path, h: &Header| -> Option<&'static str> {
        if arch(h) == "dflash" {
            Some("draft-dflash")
        } else if file_name(p).to_lowercase().starts_with("mtp-") {
            Some("draft-mtp")
        } else {
            None
        }
    };
    let mut models = Vec::new();
    for (path, h) in &headers {
        let (arch, stem) = (arch(h), path.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        let max_context = num(h, &format!("{arch}.context_length"));
        if arch.is_empty() || arch.contains("embed") || arch.contains("bert") || max_context < 2048 || helper(path, h).is_some() {
            continue;
        }
        let mut size = fs::metadata(path).map_or(0, |m| m.len());
        let mut name = stem.clone();
        if let Some((base, number)) = part(&stem) {
            if number != "00001" {
                continue;
            }
            name = base.to_string();
            size = fs::read_dir(path.parent().unwrap())
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| part(&file_name(&e.path()).replace(".gguf", "")).is_some_and(|(b, _)| b == base))
                .filter_map(|e| e.metadata().ok())
                .map(|m| m.len())
                .sum();
        }
        let speedup = headers
            .iter()
            .filter(|(p, _)| p.parent() == path.parent())
            .find_map(|(p, h)| helper(p, h).map(|kind| Speedup::File { path: p.clone(), kind }))
            .or((num(h, &format!("{arch}.nextn_predict_layers")) > 0).then_some(Speedup::BuiltIn));
        models.push(Model {
            path: path.clone(),
            quant: quant(&name),
            title: friendly(&name),
            name,
            size,
            max_context,
            experts: num(h, &format!("{arch}.expert_count")),
            speedup,
        });
    }
    // two files of the same model: the junk is what tells them apart
    let titles: Vec<String> = models.iter().map(|m| m.title.clone()).collect();
    for m in &mut models {
        if titles.iter().filter(|t| **t == m.title).count() > 1 {
            m.title = m.name.clone();
        }
    }
    models.sort_by_key(|m| m.size);
    models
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
}
