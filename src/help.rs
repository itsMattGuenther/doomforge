//! Everything DOOMFORGE says in plain English. Rule: no word that needs another lookup, and use
//! this machine's own numbers where we have them.
use crate::{
    check::Running,
    engine::Engine,
    exam,
    forge::{Outcome, Speed, WINNER, settings, too_old_for},
    gguf::{Found, Guesser, Model},
    rig::Rig,
    store,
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
        if rig.shared {
            // one memory for everything: it fits or it doesn't
            return if need > rig.vram_mib { Fit::TooBig } else if need + 4096 > free { Fit::Tight } else { Fit::Fits };
        }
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

/// How many rows the page about this PC has.
pub const RIG_ROWS: usize = 7;

pub fn rig_rows(rig: &Rig, engine: Option<&Engine>, found: &Found, running: &[Running]) -> [(&'static str, String, String); RIG_ROWS] {
    let gpu = rig.gpu.clone().unwrap_or("none found".into());
    let looked = found.looked.iter().filter(|(p, _)| p.is_dir() || p.is_file());
    let mut places = looked.map(|(p, n)| format!("{} ({n})", store::tidy(p))).collect::<Vec<_>>().join(", ");
    if !found.broken.is_empty() {
        places += &format!(". Couldn't read {}: damaged, or not finished downloading", found.broken.join(", "));
    }
    [
        ("Graphics card", gpu.clone(), if rig.gpu.is_some() {
            format!("Your {gpu} does the heavy work. An AI model is mostly one giant pile of multiplication, and a graphics card does thousands of those at once.")
        } else {
            "No graphics card that your engine can use. Models will run on the processor, which works but is much slower.".into()
        }),
        ("Graphics memory", if rig.shared { format!("{}, shared", gb(rig.vram_mib)) } else { gb(rig.vram_mib) }, if rig.shared {
            format!("Your graphics chip and your processor share one big memory of {}. That leaves room for models that no normal graphics card can hold.", gb(rig.vram_mib))
        } else {
            format!("The most important number here. Also called VRAM. A model that fits inside these {} runs fast. One that doesn't has to work partly from normal memory, and slows down a lot.", gb(rig.vram_mib))
        }),
        ("Normal memory", gb(rig.ram_mib), if rig.shared {
            "The same memory as the graphics chip's. Other programs use some of it too.".into()
        } else {
            "Your computer's RAM. It holds whatever doesn't fit on the graphics card. It's roomy, but many times slower for AI.".into()
        }),
        ("Processor", format!("{} ({} cores)", rig.cpu, rig.cores), "Mostly on standby. It only matters for speed when a model is too big for the graphics card.".into()),
        ("Engine", engine.map_or("llama-server not found".into(), Engine::title), match engine {
            Some(e) => {
                let borrowed = if e.from == "llama.cpp" { String::new() } else { format!(" You didn't have it on its own, so DOOMFORGE borrows the one inside {}.", e.from) };
                format!("llama.cpp, the free program that actually runs the model.{borrowed} DOOMFORGE is the mechanic: it starts this engine with different settings and times it. It's at {}", store::tidy(e.path().as_ref()))
            }
            None => ENGINE.into(),
        }),
        ("Your models", format!("{} found", found.models.len()), if found.models.is_empty() { no_models(found) } else { format!("From {places}. Start DOOMFORGE once with --models and a folder to add another place.") }),
        ("Running now", match running {
            [] => "no AI models in other apps".into(),
            all => all.iter().map(|r| format!("{} in {}", r.model, r.app)).collect::<Vec<_>>().join(", "),
        }, match running {
            [] => "When LM Studio, Ollama or llama.cpp is running a model, DOOMFORGE looks at how it's set up and tells you what slows it down.".into(),
            all => all.iter().map(|r| format!("{} in {}: {}", r.model, r.app, if r.findings.is_empty() { "nothing wrong that DOOMFORGE can see.".into() } else { r.findings.join(" ") })).collect::<Vec<_>>().join("  "),
        }),
    ]
}

/// How to get the missing piece.
pub const ENGINE: &str = "DOOMFORGE needs llama.cpp, the free program that runs models. If you have LM Studio or Ollama, it uses the one inside those. If not, llama.cpp's own installer is one line in a terminal:  curl -LsSf https://llama.app/install.sh | sh  It puts one program in your home folder. Then start DOOMFORGE again.";

pub fn no_models(found: &Found) -> String {
    let looked = found.looked.iter().map(|(p, _)| store::tidy(p)).collect::<Vec<_>>().join(", ");
    format!("No models found. DOOMFORGE looked in {looked}. Models are files that end in .gguf. LM Studio is an easy way to download one. If yours are somewhere else, start DOOMFORGE with --models and that folder.")
}

/// The engine can't use the card this PC has.
pub fn idle_card(card: &str, engine: &Engine) -> String {
    format!("Your {card} isn't being used! This llama.cpp ({}) was built without support for it, or the card's driver is too old. Get the llama.cpp download with cuda (NVIDIA), rocm or vulkan (AMD) or vulkan (Intel) in its name.", store::tidy(engine.path().as_ref()))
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
    format!("How much it can keep in mind at once: about {} words, or {:.0} book pages. More takes more graphics memory, which isn't counted above.", thousands(words), words / 300.0)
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

/// Whether this model has a helper that makes it write faster, and where to get one if not.
pub fn guesser(m: &Model, engine: Option<&Engine>) -> (&'static str, String) {
    let what = "It guesses the next words and the big model only checks them. Often a big win.";
    if engine.is_some_and(|e| too_old_for(m, e)) {
        return ("Has a guesser you can't use yet", "Your llama.cpp is too old for this model's guesser, the helper that makes it write faster. Updating llama.cpp is probably your biggest win.".into());
    }
    match (&m.guessers[..], &m.advice) {
        ([Guesser::BuiltIn, ..], _) => ("Has a guesser", format!("Yes, a small helper is built in. {what} And it's usually off by default.")),
        ([..], _) if !m.guessers.is_empty() => ("Has a guesser", format!("Yes, a small helper in its own file. {what}")),
        (_, Some(a)) => {
            let remix = if a.remix { " Made for the original model. It may not work with this version." } else { "" };
            let place = if m.ollama { "Try the two files together outside Ollama" } else { "Put a copy next to this model" };
            match &a.local {
                Some(path) => ("Guesser found elsewhere", format!("You already have {}.{remix} {place} and restart DOOMFORGE.", store::tidy(path))),
                None => ("Guesser available", format!("Get {} from huggingface.co/{}.{remix} {place} and restart DOOMFORGE.", a.file, a.repo)),
            }
        }
        _ => ("No guesser", "None known for this model, so expect little if it already fits on your card. Copying out long text with a tiny change may still get faster.".into()),
    }
}

/// What a tuning step is about, by its label.
pub fn step(label: &str) -> &'static str {
    let is = |s: &str| label.starts_with(s);
    if is("stock settings, again") || is("the winner, again") {
        "The proof round. Both get a fresh start and new questions. If the winner doesn't win again, it was luck. Then a quiz with known answers: if it misses three more than stock, it's out."
    } else if is("stock settings") {
        "First, the speed you get without touching anything. Everything else has to beat this."
    } else if is("built-in guesser") || is("guesser file") {
        "A small helper guesses the next few words and the big model checks them all in one go. Right guesses are nearly free, wrong ones get thrown away. The number is how many tokens it guesses ahead."
    } else if is("keep the busiest experts") {
        "This model is a team of experts and doesn't fit on your card. This keeps the experts that work the most on the card, and swaps the others in when needed."
    } else if is("reuse your own text") {
        "When you ask for a small change to a text or a program, most of the answer is a copy of what you pasted. This trick copies those parts at high speed. The more you ask it to change, the less it helps, and it doesn't help with new text."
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
        "Editing a program" => "it writes out a program again with one small change",
        "Checking its answers" => "a quiz we know the answers to, so fast but wrong can't win",
        "One long answer" => "making sure it keeps running",
        _ => "",
    }
}

/// What a found setting does, for the results screen.
pub fn setting(flag: &str, value: &str) -> String {
    match flag {
        "--spec-type" => {
            let mut out = Vec::new();
            if value.contains("draft-") {
                out.push("A small helper now guesses the next words, and the big model only checks them.");
            }
            if value.contains("ngram") {
                out.push("When it repeats text you gave it, it copies that part at high speed.");
            }
            out.join(" ")
        }
        "--moe-cache-fit" => "The experts it uses most now stay on your graphics card.".into(),
        "--spec-draft-n-max" => format!("The helper guesses up to {value} tokens (short words) ahead."),
        "-ub" => "It reads long messages in bigger bites.".into(),
        "-fitt" => "More of the model sits on your graphics card, where it runs fast.".into(),
        "-t" => format!("It uses {value} processor workers, the number that won the race."),
        _ => String::new(),
    }
}

pub fn percent(new: f64, old: f64) -> f64 {
    (new / old - 1.0) * 100.0
}

/// Everything the results say about what was found, in one go.
pub fn found(o: &Outcome) -> String {
    let each = settings(&o.args).into_iter().map(|s| setting(&s[0], s.get(1).map_or("", |v| v)));
    each.filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
}

fn seconds(s: f64) -> String {
    if s < 10.0 { format!("{s:.1}") } else { format!("{s:.0}") }
}
/// How long a 400-word answer takes.
fn answer_time(s: &Speed) -> f64 {
    400.0 / words(s.write)
}
/// How long it takes to read nine pages: 2,600 words.
fn reading_time(s: &Speed) -> f64 {
    2600.0 / words(s.read)
}

/// Coverage gaps. Diagnostics from the last race and busy programs are shown separately.
pub fn unsettled(o: &Outcome) -> Option<String> {
    let mut reasons = Vec::new();
    if let Some(first) = o.unsupported.first() {
        let count = match o.unsupported.len() {
            1 => "one test".into(),
            n => format!("{n} tests"),
        };
        let update = if o.note.is_some() { "" } else { " Update llama.cpp and tune again." };
        reasons.push(format!("Your llama.cpp couldn't run {count}, including “{first}”.{update}"));
    }
    if let Some(first) = o.trials.iter().find(|t| t.speed.is_none()) {
        let why = first.why.as_deref().unwrap_or("it didn't say why");
        reasons.push(format!("“{}” couldn't run. {why}", first.label));
    }
    if o.trials.len() <= 1 && reasons.is_empty() {
        reasons.push("There was no other setting to compare with stock.".into());
    }
    (!reasons.is_empty()).then(|| reasons.join(" "))
}

/// The result in seconds, because nobody feels a percentage.
pub fn verdict(o: &Outcome) -> String {
    let (b, a): (&Speed, &Speed) = (&o.before, &o.after);
    if o.args.is_empty() {
        let speed = format!("about {:.0} words a second. A 400-word answer takes {} seconds.", words(b.write), seconds(answer_time(b)));
        if o.no_winner() {
            return format!("No winner. Keeping the stock settings for now. Stock writes {speed}");
        }
        return format!("Nothing beat the stock settings twice. Stock writes {speed} Nothing to change, and now you know.");
    }
    let mut out = if percent(a.write, b.write) >= 3.0 {
        format!("A 400-word answer: {} seconds before, {} now.", seconds(answer_time(b)), seconds(answer_time(a)))
    } else {
        format!("New text comes at the same speed: a 400-word answer takes about {} seconds.", seconds(answer_time(a)))
    };
    let read = percent(a.read, b.read);
    if read > 5.0 {
        out += &format!(" Reading a 9-page document: {} seconds before, {} now. Short messages feel the same.", seconds(reading_time(b)), seconds(reading_time(a)));
    } else if read < -5.0 {
        out += &format!(" It reads long messages {:.0}% slower.", -read);
    }
    if b.edit > 0.0 && a.edit > b.edit * 1.3 {
        out += &format!(" Copying out a page you pasted with one word changed: {:.1} times as fast. Bigger edits gain less, or nothing.", a.edit / b.edit);
    }
    out
}

/// How the speed depends on what it writes: stories, code, and the slowest and fastest answer.
pub fn range(o: &Outcome) -> Option<String> {
    let answers = &o.trials.iter().find(|t| t.label == WINNER && t.kept)?.answers;
    let speed = |code: bool| {
        let (tokens, ms) = answers.iter().filter(|t| t.code == code).fold((0.0, 0.0), |sum, t| (sum.0 + t.tokens, sum.1 + t.ms));
        words(tokens / ms * 1000.0)
    };
    let each = || answers.iter().map(|t| words(t.tokens / t.ms * 1000.0));
    let (slow, fast) = (each().fold(f64::MAX, f64::min), each().fold(0.0, f64::max));
    (fast > slow * 1.1).then(|| format!("It depends on what it writes: stories {:.0} words a second, code {:.0}. The slowest answer had {slow:.0}, the fastest {fast:.0}.", speed(false), speed(true)))
}

/// Did it still answer correctly?
pub fn quiz(o: &Outcome) -> Option<String> {
    let (stock, winner) = o.quiz()?;
    let all = exam::QUESTIONS;
    Some(if stock * 5 < all * 4 {
        format!("Stock got {stock} of {all} right and the challenger got {winner}. Stock struggled too, so the quiz gives limited evidence.")
    } else {
        format!("Stock got {stock} of {all} right and the challenger got {winner}. The quiz can miss small differences.")
    })
}

/// How much room it has to remember things.
pub fn room(context: u64, most: Option<u64>) -> String {
    let more = most.filter(|m| *m > context).map_or(String::new(), |m| format!(" This model can handle up to {}, if you give it the graphics memory. Change it with the arrow keys on page 1 and tune again.", thousands(m as f64)));
    format!("It starts with room for {} tokens, about {} words of conversation. When that's full, the answer stops.{more}", thousands(context as f64), thousands(context as f64 * 0.75))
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
