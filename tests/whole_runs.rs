//! Whole runs of the real program, with a stand-in for the engine and the graphics card.
use serde_json::Value;
use std::{
    fs::{self, File},
    io::Write,
    path::PathBuf,
    process::{Command, Output},
};

/// A home folder of its own, with one model in it.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("doomforge-run-{name}-{}", std::process::id()));
        fs::create_dir_all(dir.join("models")).unwrap();
        let home = Home(dir);
        home.model("Test-Model-7B-Q4_K_M", 1, 8, 4 << 30);
        home
    }

    /// A model file with a real header. The rest is a hole, so it only looks big.
    fn model(&self, name: &str, guesser: u32, experts: u32, size: u64) {
        let text = |t: &str| [&(t.len() as u64).to_le_bytes(), t.as_bytes()].concat();
        let number = |key: &str, n: u32| [text(key), 4u32.to_le_bytes().into(), n.to_le_bytes().into()].concat();
        let mut file = File::create(self.0.join("models").join(format!("{name}.gguf"))).unwrap();
        let facts = [
            [text("general.architecture"), 8u32.to_le_bytes().into(), text("llama")].concat(),
            number("llama.context_length", 32768),
            number("llama.block_count", 32),
            number("llama.expert_count", experts),
            number("llama.nextn_predict_layers", guesser),
        ];
        file.write_all(&[&b"GGUF"[..], &3u32.to_le_bytes(), &1u64.to_le_bytes(), &(facts.len() as u64).to_le_bytes(), &facts.concat(), &text("blk.31.nextn.eh_proj.weight"), &[0; 16]].concat()).unwrap();
        file.set_len(size).unwrap();
    }

    fn run(&self, fake: &str, card: &str, args: &[&str]) -> Output {
        let fakes = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake");
        let mut command = Command::new(env!("CARGO_BIN_EXE_doomforge"));
        command.args(["--llama", fakes]).args(args).env("HOME", &self.0).env("FAKE", fake).env("SMI", card).env("PATH", format!("{fakes}:/usr/bin:/bin"));
        for var in ["XDG_DATA_HOME", "XDG_CONFIG_HOME", "HF_HOME", "HF_HUB_CACHE", "LLAMA_CACHE", "OLLAMA_MODELS"] {
            command.env_remove(var);
        }
        command.output().unwrap()
    }

    /// Runs it with --json and reads the answer.
    fn json(&self, fake: &str, card: &str, args: &[&str]) -> Value {
        let out = self.run(fake, card, &[args, &["--json"]].concat());
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
    fn tune(&self, fake: &str, card: &str) -> Value {
        self.json(fake, card, &["--tune", "Test-Model", "--anyway"])
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn tests(result: &Value) -> Vec<(&str, &str)> {
    result["tests"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["outcome"].as_str().unwrap())).collect()
}
fn settings(result: &Value) -> String {
    result["settings"].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect::<Vec<_>>().join(" ")
}

#[test]
fn a_guesser_wins_and_passes_the_quiz() {
    let home = Home::new("wins");
    let r = home.tune("", "normal");
    assert_eq!(settings(&r), "--spec-draft-n-max 3 --spec-type draft-mtp,ngram-mod", "{r:#}");
    assert_eq!(tests(&r).last(), Some(&("the winner, again", "won again: KEPT")));
    assert_eq!(r["tests"].as_array().unwrap().last().unwrap()["quiz_right"], 60);
    assert!((55.0..65.0).contains(&r["writing_change_percent"].as_f64().unwrap()));
    assert_eq!((&r["stock_was_fastest"], &r["tests_that_could_not_run"]), (&false.into(), &0.into()));
    let script = fs::read_to_string(r["start_script"].as_str().unwrap()).unwrap();
    assert!(script.contains("--spec-type draft-mtp,ngram-mod") && script.contains("--host 127.0.0.1") && script.contains("--cors-origins localhost"));
    // and it's remembered
    let list = home.json("", "normal", &["--list"]);
    assert!(list["models"][0]["tuned"]["out_of_date"].is_null() && list["models"][0]["tuned"]["writes_tokens_per_second"].as_f64().unwrap() > 70.0);
    // until the engine changes
    let old = home.json("old", "normal", &["--results"]);
    assert!(old[0]["out_of_date"].as_str().unwrap().contains("build 8681"));
    let guide = home.json("", "normal", &["--apps", "test"]);
    assert!(guide["Ollama"].as_str().unwrap().contains("ollama create"));
}

#[test]
fn fast_but_wrong_loses() {
    let r = Home::new("wrong").tune("wrong", "normal");
    assert_eq!(settings(&r), "");
    assert_eq!(tests(&r).last(), Some(&("the winner, again", "failed the check")));
    assert_eq!(r["stock_was_fastest"], false);
    assert!(r["note"].as_str().unwrap().contains("only 0 of 60"), "{r:#}");
}

#[test]
fn a_winner_that_breaks_down_loses() {
    let r = Home::new("breaks").tune("breaks", "normal");
    assert_eq!(settings(&r), "");
    assert!(r["note"].as_str().unwrap().contains("broke down"), "{r:#}");
}

#[test]
fn an_unfair_race_has_no_winner() {
    let home = Home::new("taken");
    let out = home.run("slow", "taken", &["--tune", "Test-Model", "--anyway"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("stock test"));
    assert_eq!(home.json("", "normal", &["--results"]), serde_json::json!([]));
}

#[test]
fn a_disturbed_rematch_does_not_award_stock_a_win() {
    let r = Home::new("interrupt").tune("interrupt", "normal");
    assert_eq!(settings(&r), "");
    assert_eq!(r["stock_was_fastest"], false);
    assert_eq!(r["before"], r["tests"][0]["speed"]);
    assert!(tests(&r).iter().rev().take(2).all(|t| t.1 == "disturbed: dropped"), "{r:#}");
    assert!(r["disturbed"].as_str().unwrap().contains("Another program also used your graphics card"));
}

#[test]
fn a_missing_stock_quiz_blocks_the_win() {
    let r = Home::new("stockquiz").tune("stockquiz", "normal");
    assert_eq!(settings(&r), "");
    assert_eq!(r["stock_was_fastest"], false);
    assert_eq!(r["no_winner"], true);
    assert_eq!(tests(&r).last().unwrap().1, "no fair comparison");
    assert!(r["note"].as_str().unwrap().contains("Stock couldn't finish"), "{r:#}");
    assert!(r["quiz"].is_null());
}

#[test]
fn stock_can_win() {
    let r = Home::new("even").tune("even", "normal");
    assert_eq!((settings(&r).as_str(), &r["stock_was_fastest"]), ("", &true.into()));
    assert_eq!(r["no_winner"], false);
    assert!(r["in_plain_english"].as_str().unwrap().contains("now you know"));
}

#[test]
fn an_old_engine_is_said_to_be_old() {
    let home = Home::new("old");
    let out = home.run("old", "normal", &["--tune", "Test-Model"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("too old for this model's guesser"));
    let r = home.tune("old even", "normal");
    assert_eq!(r["stock_was_fastest"], false);
    assert_eq!(r["no_winner"], true);
    assert_eq!(r["tests_that_could_not_run"], 3);
    assert_eq!(r["unsupported_tests"].as_array().unwrap().len(), 3);
    assert!(r["in_plain_english"].as_str().unwrap().contains("No winner"));
    let saved = home.json("old", "normal", &["--results"]);
    assert_eq!(saved[0]["stock_was_fastest"], false);
    assert_eq!(saved[0]["unsupported_tests"], r["unsupported_tests"]);
    assert!(tests(&r).iter().all(|t| !t.0.contains("guesser")) && r["note"].as_str().unwrap().contains("too old"));
}

#[test]
fn a_partial_search_can_still_prove_a_specific_gain() {
    let home = Home::new("partial");
    let r = home.tune("old", "normal");
    assert_eq!(settings(&r), "--spec-type ngram-mod");
    assert_eq!(r["stock_was_fastest"], false);
    assert_eq!(r["no_winner"], false);
    assert_eq!(r["tests_that_could_not_run"], 3);
    assert!(r["unsettled"].as_str().unwrap().contains("guesser"));
}

#[test]
fn a_local_helper_replaces_the_download_tip() {
    let home = Home::new("suggest");
    let models = home.0.join("models");
    home.model("gemma-4-E4B-it-remix", 0, 0, 5 << 30);
    let helper = "mtp-gemma-4-E4B-it-Q8_0.gguf";
    let list = home.json("", "normal", &["--list"]);
    assert_eq!(list["models"][1]["guesser_to_download"]["file"], helper);
    fs::create_dir_all(models.join("original")).unwrap();
    fs::create_dir_all(models.join("remix")).unwrap();
    let name = "gemma-4-E4B-it-remix.gguf";
    fs::rename(models.join(name), models.join("remix").join(name)).unwrap();
    home.model("original/mtp-gemma-4-E4B-it-Q8_0", 1, 0, 1 << 28);
    let list = home.json("", "normal", &["--list"]);
    let m = &list["models"][1];
    assert!(m["guesser_to_download"].is_null());
    assert_eq!(m["guesser_elsewhere"]["made_for_the_original_model"], true);
    assert_eq!(m["guesser_elsewhere"]["file"], models.join("original").join(helper).to_str().unwrap());
    assert_eq!(m["guessers"].as_array().unwrap().len(), 0);
    let text = home.run("", "normal", &["--list"]);
    assert!(String::from_utf8_lossy(&text.stdout).contains("You already have ~/models/original/"));
}

#[test]
fn an_idle_card_is_noticed() {
    let out = Home::new("idle").run("nocard", "normal", &["--tune", "Test-Model"]);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success() && said.contains("Test Card isn't being used"), "{said}");
}

#[test]
fn a_model_that_spills_gets_its_own_tests() {
    let home = Home::new("spills");
    home.model("Huge-Q4_0", 0, 8, 30 << 30);
    let r = home.json("spills", "full", &["--tune", "Huge", "--anyway"]);
    let names: Vec<&str> = tests(&r).iter().map(|t| t.0).collect();
    // the expert cache picks these by itself, so they're skipped after it wins
    assert_eq!(names, ["stock settings", "keep the busiest experts close", "reuse your own text", "stock settings, again", "the winner, again"]);
    assert!(settings(&r).starts_with("--moe-cache-fit -lm mmap"));
}

#[test]
fn shared_memory_never_spills() {
    let home = Home::new("spark");
    let list = home.json("", "spark", &["--list"]);
    assert_eq!((&list["pc"]["shared"], &list["pc"]["gpu"], &list["pc"]["vram_mib"]), (&true.into(), &"GB10".into(), &list["pc"]["ram_mib"]));
    assert!(tests(&home.tune("", "spark")).iter().all(|t| !t.0.contains("CPU workers") && !t.0.contains("pack")));
}

#[test]
fn an_engine_that_cannot_start_is_an_error() {
    let home = Home::new("dead");
    let out = home.run("dead", "normal", &["--tune", "Test-Model"]);
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("invalid argument: dead"));
    assert_eq!(home.json("", "normal", &["--results"]).as_array().unwrap().len(), 0);
}

#[test]
fn tuned_models_stay_available_and_step_aside() {
    let home = Home::new("keep");
    assert!(!home.run("", "normal", &["--keep", "on"]).status.success()); // nothing tuned yet
    home.tune("", "normal");
    let on = home.json("", "normal", &["--keep", "on"]);
    assert_eq!(on["address"], "http://127.0.0.1:8666/v1");
    let list = fs::read_to_string(home.0.join(".local/share/doomforge/models.ini")).unwrap();
    assert!(list.contains("[Test-Model-7B]") && list.contains("spec-type = draft-mtp,ngram-mod"), "{list}");
    let guide = home.json("", "normal", &["--apps", "test"]);
    assert!(!guide["pi"].as_str().unwrap().contains("--keep") && guide["pi"].as_str().unwrap().contains("Test-Model-7B"));
    home.tune("", "normal");
    home.json("", "normal", &["--keep", "off"]);
    let log = fs::read_to_string(home.0.join("systemctl.log")).unwrap();
    let said: Vec<&str> = log.lines().filter(|l| *l != "daemon-reload").collect();
    // out of the way while the second run was timing, and back after it
    assert_eq!(said, ["enable --now doomforge.service", "stop doomforge.service", "start doomforge.service", "restart doomforge.service", "disable --now doomforge.service"]);
    assert!(!home.0.join(".config/systemd/user/doomforge.service").exists() && !home.0.join("service.pid").exists());
}

#[test]
fn nothing_found_says_where_it_looked() {
    let home = Home::new("nothing");
    fs::remove_dir_all(home.0.join("models")).unwrap();
    let said = String::from_utf8(home.run("", "normal", &["--list"]).stdout).unwrap();
    assert!(said.contains("~/.lmstudio/models") && said.contains("~/.ollama/models") && said.contains("~/models"), "{said}");
}
