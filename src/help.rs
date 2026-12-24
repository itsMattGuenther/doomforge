//! Everything DOOMFORGE says in plain English. Rule: no word that needs another lookup, and use
//! this machine's own numbers where we have them.
use crate::{
    forge::{Outcome, Speed},
    gguf::{Model, Speedup},
    rig::Rig,
};

pub fn gb(mib: u64) -> String {
    format!("{:.1} GB", mib as f64 / 1024.0)
}
pub fn size(bytes: u64) -> String {
    gb(bytes / 1024 / 1024)
}
/// A token is about three quarters of an English word.
pub fn words(tokens_per_second: f64) -> f64 {
    tokens_per_second * 0.75
}

/// A guess at the graphics memory a model wants: its file plus some working room.
pub fn need_mib(m: &Model) -> u64 {
    m.size / 1024 / 1024 + 1536
}

#[derive(Clone, Copy, PartialEq)]
pub enum Fit {
    Fits,
    Tight,
    Spills,
    TooBig,
}

impl Fit {
    /// An estimate from the file size, before anything has been measured.
    pub fn guess(m: &Model, rig: &Rig, used_mib: u64) -> Fit {
        let need = need_mib(m);
        let free = rig.vram_mib.saturating_sub(used_mib);
        if need > free + rig.ram_mib * 9 / 10 {
            Fit::TooBig
        } else if need > free {
            Fit::Spills
        } else if need + 2048 > free {
            Fit::Tight
        } else {
            Fit::Fits
        }
    }
    pub fn label(self) -> &'static str {
        ["✓ fits", "✓ just fits", "~ slower", "✗ too big"][self as usize]
    }
    pub fn plain(self) -> &'static str {
        match self {
            Fit::Fits => "It should fit on your graphics card with room to spare. That is where models run fastest.",
            Fit::Tight => "It should just fit on your graphics card. Close games and other heavy apps before you run it.",
            Fit::Spills => "It's bigger than the free space on your graphics card, so part of it runs from normal memory. It works, but slower.",
            Fit::TooBig => "It's bigger than your graphics card and normal memory together. Pick a smaller one.",
        }
    }
}

pub fn rig_rows(rig: &Rig, llama: Option<&str>) -> Vec<(&'static str, String, String)> {
    let gpu = rig.gpu.clone().unwrap_or("none found".into());
    vec![
        ("Graphics card", gpu.clone(), if rig.gpu.is_some() {
            format!("Your {gpu} does the heavy work. An AI model is mostly one giant pile of multiplication, and a graphics card does thousands of those at once.")
        } else {
            "No NVIDIA card found (others aren't supported yet). Models will run on the processor, which works but is much slower.".into()
        }),
        ("Graphics memory", gb(rig.vram_mib), format!(
            "The most important number here. Also called VRAM. A model that fits inside these {} runs fast. One that doesn't has to work partly from normal memory, and slows down a lot.", gb(rig.vram_mib))),
        ("Normal memory", gb(rig.ram_mib), "Your computer's RAM. It holds whatever doesn't fit on the graphics card. It's roomy, but many times slower for AI.".into()),
        ("Processor", format!("{} ({} cores)", rig.cpu, rig.cores), "Mostly on standby. It only matters for speed when a model is too big for the graphics card.".into()),
        ("Engine", llama.unwrap_or("llama-server not found").into(), match llama {
            Some(_) => "llama.cpp, the free program that actually runs the model. DOOMFORGE is the mechanic: it starts this engine with different settings and times it.".into(),
            None => "DOOMFORGE needs llama.cpp, the free program that runs models. If you have it, start DOOMFORGE once with --llama and the folder that has llama-server in it.".into(),
        }),
    ]
}

fn bits(quant: &str) -> Option<u32> {
    let digits: String = quant.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub fn quant(q: &str) -> String {
    match bits(q) {
        Some(n @ 16..) => format!("Not shrunk: {n} bits per number. The best quality, and huge."),
        Some(n @ 7..=15) => format!("Lightly shrunk, to about {n} bits per number. Almost impossible to tell from the original."),
        Some(n @ 5..=6) => format!("Shrunk to about {n} bits per number. Very close to the original."),
        Some(4) => "Shrunk to about 4 bits per number. What most people run at home: a quarter of the size, slightly less sharp.".into(),
        Some(n) => format!("Squeezed hard, to about {n} bits per number. Tiny, and noticeably dumber."),
        None => "The file name doesn't say how much it was shrunk.".into(),
    }
}

pub fn context(tokens: u64) -> String {
    let words = tokens as f64 * 0.75;
    format!("How much it can keep in mind at once: about {} words, or {:.0} book pages. More uses more graphics memory.", thousands(words), words / 300.0)
}

pub fn thousands(n: f64) -> String {
    let digits = format!("{:.0}", n);
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn experts(n: u64) -> &'static str {
    if n > 0 {
        "Only a few of them work on each word, so it runs faster than its size suggests."
    } else {
        "All of it works on every word."
    }
}

pub fn speedup(s: &Option<Speedup>) -> &'static str {
    match s {
        Some(Speedup::BuiltIn) => "Yes, built in. A small helper guesses the next words and the model only checks them. Often a big win, and usually off by default.",
        Some(Speedup::File { .. }) => "Yes, in a file next to the model. It guesses the next words and the model only checks them. Often a big win.",
        None => "None found for this model.",
    }
}

/// What a tuning step is about, by its label.
pub fn step(label: &str) -> &'static str {
    let is = |s: &str| label.starts_with(s);
    if is("stock settings, again") || is("the winner, again") {
        "The proof round. Both get a fresh start and a new race. If the winner doesn't win again, it was luck and DOOMFORGE throws it out."
    } else if is("stock settings") {
        "First, the speed you get without touching anything. Everything else has to beat this."
    } else if is("built-in guesser") || is("guesser file") {
        "A small helper guesses the next few words and the big model checks them all in one go. Right guesses are nearly free, wrong ones get thrown away. Bolder means longer guesses."
    } else if is("pack the") {
        "The engine leaves some graphics memory empty to be safe. This leaves less, so more of the model sits where it runs fast."
    } else if label.ends_with("CPU workers") {
        "Part of this model runs on your processor. More workers isn't always faster: they fight over the same memory. So we race it."
    } else if is("bigger reading bites") {
        "Before it answers, the model reads your message in bites. Bigger bites can make it start answering sooner, for a little more graphics memory."
    } else {
        ""
    }
}

pub fn phase(p: &str) -> &'static str {
    match p {
        "Loading the model" => "copying it from your drive to the graphics card",
        "Warming up" => "a short practice run that doesn't count",
        "Timing a story" => "it's writing a story while we hold the stopwatch",
        "Timing some code" => "now code, because some tricks work better on one than the other",
        _ => "",
    }
}

/// What a found setting does, for the results screen.
pub fn setting(flag: &str, value: &str) -> String {
    match flag {
        "--spec-type" => "A small helper now guesses the next words, and the big model only checks them.".into(),
        "--spec-draft-n-max" => format!("The helper guesses up to {value} tokens (short words) ahead."),
        "-ub" => "It reads your messages in bigger bites.".into(),
        "-fitt" => "More of the model sits on your graphics card, where it runs fast.".into(),
        "-t" => format!("It uses {value} processor workers, the number that won the race."),
        _ => String::new(),
    }
}

pub fn percent(new: f64, old: f64) -> f64 {
    (new / old - 1.0) * 100.0
}

pub fn verdict(o: &Outcome) -> String {
    let (b, a): (&Speed, &Speed) = (&o.before, &o.after);
    if o.args.is_empty() {
        return format!(
            "The stock settings were already the fastest for this model on your machine: about {:.0} words a second. Nothing to change, and now you know.",
            words(b.write));
    }
    let mut out = format!("It now writes about {:.0} words a second, up from {:.0} ({:+.0}%).", words(a.write), words(b.write), percent(a.write, b.write));
    if (percent(a.write, b.write)).abs() < 3.0 {
        out = format!("It writes at the same speed, about {:.0} words a second.", words(a.write));
    }
    let read = percent(a.read, b.read);
    if read > 5.0 {
        out += &format!(" It reads your messages {read:.0}% faster, so answers start sooner.");
    } else if read < -5.0 {
        out += &format!(" It reads your messages {:.0}% slower, a price worth paying for the faster answers.", -read);
    }
    out + " People read about 4 words a second. It's the same model with the same settings for how it picks words. The exact wording can differ a little."
}

/// Which programs got in the way of the final numbers.
pub fn disturbed(o: &Outcome) -> Option<String> {
    let busy: Vec<&String> = o.trials.iter().filter_map(|t| t.busy.as_ref()).collect();
    let mut names: Vec<&str> = busy.iter().map(|b| b.as_str()).collect();
    names.sort();
    names.dedup();
    let tests = if busy.len() == 1 { "1 test".into() } else { format!("{} tests", busy.len()) };
    (!busy.is_empty()).then(|| format!("{} also used your graphics card during {tests}. For exact numbers, close it and tune again.", names.join(" and ")))
}

/// What tuning does to the answers. Careful: llama.cpp doesn't promise the same wording, so neither do we.
pub const SAME: &str = "Yes. Every word is still the big model's own pick. The wording can differ a little, because working in bigger groups rounds its numbers differently.";

pub const GLOSSARY: &[(&str, &str)] = &[
    ("Model", "The AI itself: one big file full of numbers. It learned from huge amounts of text, and it uses those numbers to work out which word should come next. \"Local\" means the file is on your computer and nothing you type leaves it."),
    ("Token", "The chunk of text a model works in. Usually a short word or a piece of a long one. 100 tokens is about 75 words. Every speed and size in AI is counted in tokens."),
    ("Tokens per second", "How fast it writes. You read about 5 tokens a second, so 30 already feels quick in a chat. More helps when it writes code or thinks before it answers."),
    ("VRAM", "Graphics memory: the memory on your graphics card. The single biggest limit on which models you can run well."),
    ("Parameters (7B, 27B...)", "How many numbers the model is made of. B is billion. More usually means smarter, bigger and slower. A 27B model shrunk to 4 bits is about 17 GB."),
    ("Quantization (Q4, Q8...)", "Shrinking a model by rounding its numbers, like saving a photo as a smaller JPEG. Q8 is nearly perfect, Q4 is the popular middle, below Q3 it gets noticeably dumber."),
    ("GGUF", "The file type for models that run on llama.cpp. If you download a model for this, the file name ends in .gguf."),
    ("llama.cpp", "The free, open program that runs the model. Many apps, such as LM Studio and Ollama, are built on it. DOOMFORGE tunes it directly."),
    ("Context", "The model's short-term memory: your whole conversation, plus any document you paste. When it's full, the answer stops: start a new chat, or give it more room. More room takes more graphics memory."),
    ("Prompt", "What you send the model. It has to read all of it before the first word of the answer. That's the \"reading\" speed here."),
    ("Speculative decoding", "What DOOMFORGE calls a guesser. A small helper guesses several words ahead and the big model checks them together. Right guesses are nearly free. Wrong ones are thrown away, so every word is still the big model's own choice. The exact wording can differ. MTP and DFlash are kinds of guesser."),
    ("Mixture of experts (MoE)", "A model built as a team of specialists. Only a few of them work on each word, so a big one can still be fast, even partly in normal memory."),
    ("Spilling (offloading)", "When a model doesn't fit on the graphics card, the rest runs from normal memory. It works, but that part is slow and holds up everything else."),
    ("Batch size (-ub)", "The size of the bites it reads your prompt in. Changes how fast it reads long messages. It can also change the wording of an answer a little."),
    ("Threads (-t)", "How many processor workers help out. Only matters when a model spills."),
    ("Temperature", "How adventurous its word choices are. Low is predictable, high is wild. It changes what the model says, so DOOMFORGE leaves it alone. With a guesser on, higher also means fewer right guesses, so less speed-up."),
    ("Noise", "Two identical runs never take exactly the same time. DOOMFORGE measures that wobble and ignores any gain smaller than it."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        assert_eq!(thousands(12288.0), "12,288");
        assert_eq!(thousands(750.0), "750");
        assert_eq!(bits("Q4_K_M"), Some(4));
        assert_eq!(bits("MXFP4"), Some(4));
        assert_eq!(bits("BF16"), Some(16));
    }
}
