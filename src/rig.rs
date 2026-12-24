//! What this machine really has. Everything is read live; nothing is guessed.
use crate::{engine::Engine, store};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::PathBuf, process::Command};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Rig {
    pub gpu: Option<String>,
    pub vram_mib: u64,
    pub cpu: String,
    pub cores: usize,
    pub threads: usize,
    pub ram_mib: u64,
    /// The card and the processor use the same memory, like on a DGX Spark. Nothing can spill.
    #[serde(default)]
    pub shared: bool,
}

/// Live readings from the graphics card. Not every card reports all of them.
#[derive(Clone, Copy, Default)]
pub struct Gauges {
    pub used_mib: Option<u64>,
    pub temp_c: Option<f64>,
    pub watts: Option<f64>,
    pub load: Option<f64>,
}

impl Rig {
    pub fn detect(engine: Option<&Engine>) -> Rig {
        let info = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let field = |line: &str| line.split_once(':').map(|(_, v)| v.trim().to_string());
        let (mut cores, mut socket) = (HashSet::new(), String::new());
        for line in info.lines() {
            if line.starts_with("physical id") {
                socket = field(line).unwrap_or_default();
            } else if line.starts_with("core id") {
                cores.insert((socket.clone(), field(line)));
            }
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let ram_mib = meminfo("MemTotal");
        let (gpu, vram_mib, shared) = card(&smi("name,memory.total"), engine, ram_mib);
        Rig {
            gpu,
            vram_mib,
            shared,
            cpu: info.lines().find(|l| l.starts_with("model name")).and_then(field).or_else(arm_name).unwrap_or("unknown CPU".into()),
            cores: if cores.is_empty() { threads } else { cores.len() },
            threads,
            ram_mib,
        }
    }

    /// Same hardware? Memory may differ a little: the kernel keeps a varying slice for itself.
    pub fn same(&self, other: &Rig) -> bool {
        let near = |a: u64, b: u64| a.abs_diff(b) < 1024;
        (&self.gpu, &self.cpu) == (&other.gpu, &other.cpu) && near(self.vram_mib, other.vram_mib) && near(self.ram_mib, other.ram_mib)
    }

    pub fn gauges(&self) -> Option<Gauges> {
        let rows = smi("memory.used,temperature.gpu,power.draw,utilization.gpu");
        if rows.is_empty() {
            return amd();
        }
        let column = |i: usize| rows.iter().filter_map(move |r| r[i].parse::<f64>().ok());
        let (sum, most) = (|i| column(i).reduce(|a, b| a + b), |i| column(i).reduce(f64::max));
        let used_mib = if self.shared { Some(self.ram_mib.saturating_sub(meminfo("MemAvailable"))) } else { sum(0).map(|n| n as u64) };
        Some(Gauges { used_mib, temp_c: most(1), watts: sum(2), load: most(3) })
    }
}

/// The card's name and memory, and whether that memory is shared with the processor.
/// NVIDIA's own tool knows best. For other brands, take what the engine sees.
fn card(rows: &[Vec<String>], engine: Option<&Engine>, ram_mib: u64) -> (Option<String>, u64, bool) {
    let several = |names: Vec<&str>| match names[..] {
        [] => None,
        [one] => Some(one.to_string()),
        [first, ..] if names.iter().all(|n| *n == first) => Some(format!("{}x {first}", names.len())),
        _ => Some(names.join(" + ")),
    };
    if let Some(gpu) = several(rows.iter().map(|r| r[0].trim_start_matches("NVIDIA ")).collect()) {
        let sizes: Vec<u64> = rows.iter().filter_map(|r| r[1].parse().ok()).collect();
        // a chip that shares the computer's memory has no number of its own to report
        return if sizes.is_empty() { (Some(gpu), ram_mib, true) } else { (Some(gpu), sizes.iter().sum(), false) };
    }
    let cards = engine.map_or(&[][..], |e| &e.cards);
    (several(cards.iter().map(|c| c.name.as_str()).collect()), cards.iter().map(|c| c.total_mib).sum(), false)
}

/// A card this PC has but the engine can't use: the most expensive beginner mistake there is.
pub fn idle_card(engine: &Engine) -> Option<String> {
    if !engine.cards.is_empty() {
        return None;
    }
    let nvidia = smi("name").first().map(|r| r[0].trim_start_matches("NVIDIA ").to_string());
    nvidia.or_else(|| amd_card().filter(|(_, total)| *total > 3 << 30).map(|_| "AMD graphics card".into()))
}

/// ARM processors don't put their name in /proc/cpuinfo.
fn arm_name() -> Option<String> {
    let out = Command::new("lscpu").env("LC_ALL", "C").output().ok()?;
    cores_by_name(&String::from_utf8_lossy(&out.stdout))
}
fn cores_by_name(lscpu: &str) -> Option<String> {
    let names: Vec<&str> = lscpu.lines().filter_map(|l| l.trim().strip_prefix("Model name:")).map(str::trim).filter(|n| *n != "-").collect();
    (!names.is_empty()).then(|| names.join(" + "))
}

/// kB fields of /proc/meminfo, in MiB.
pub fn meminfo(key: &str) -> u64 {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let line = text.lines().find(|l| l.starts_with(key)).unwrap_or("");
    line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024
}

/// Is this a laptop running on its battery?
pub fn on_battery() -> bool {
    let is = |dir: &PathBuf, file: &str, what: &str| fs::read_to_string(dir.join(file)).is_ok_and(|t| t.trim() == what);
    // a wireless mouse has a battery too, with "Device" as its scope
    store::entries("/sys/class/power_supply".as_ref()).iter().any(|d| is(d, "type", "Battery") && !is(d, "scope", "Device") && is(d, "status", "Discharging"))
}

/// One row for each card, as reported by the NVIDIA driver. Empty without one.
fn smi(query: &str) -> Vec<Vec<String>> {
    let out = Command::new("nvidia-smi").args([&format!("--query-gpu={query}"), "--format=csv,noheader,nounits"]).output();
    let Some(out) = out.ok().filter(|o| o.status.success()) else { return vec![] };
    let text = String::from_utf8_lossy(&out.stdout);
    let rows = text.lines().map(|l| l.split(',').map(|v| v.trim().to_string()).collect::<Vec<_>>());
    rows.filter(|r| r.len() == query.split(',').count()).collect()
}

/// The AMD card with the most memory: its folder in the kernel's file system, and that memory in bytes.
fn amd_card() -> Option<(PathBuf, u64)> {
    let cards = store::entries("/sys/class/drm".as_ref()).into_iter().map(|d| d.join("device"));
    cards.filter_map(|d| Some((d.clone(), number(d.join("mem_info_vram_total"))? as u64))).max_by_key(|c| c.1)
}
fn number(file: PathBuf) -> Option<f64> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}
fn amd() -> Option<Gauges> {
    let (dir, _) = amd_card()?;
    let sensors = store::entries(&dir.join("hwmon")).into_iter().next().unwrap_or_default();
    Some(Gauges {
        used_mib: number(dir.join("mem_info_vram_used")).map(|b| (b / 1048576.0) as u64),
        load: number(dir.join("gpu_busy_percent")),
        temp_c: number(sensors.join("temp1_input")).map(|t| t / 1000.0),
        watts: number(sensors.join("power1_average")).or(number(sensors.join("power1_input"))).map(|w| w / 1e6),
    })
}

/// Graphics memory held by one process, if the driver says.
pub fn vram_of(pid: u32) -> Option<u64> {
    let out = Command::new("nvidia-smi").args(["--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mine = text.lines().filter_map(|l| l.split_once(',')).filter(|(p, _)| p.trim() == pid.to_string());
    mine.filter_map(|(_, m)| m.trim().parse::<u64>().ok()).reduce(|a, b| a + b)
}

/// Another program on the graphics card.
pub struct Program {
    pub name: String,
    pub load: f64, // percent of what the card could do
    pub mib: u64,
}

/// The desktop itself. It draws everyone's windows, so asking anyone to close it makes no sense.
const DESKTOP: [&str; 10] = ["Hyprland", "Xorg", "Xwayland", "sway", "gnome-shell", "kwin_wayland", "kwin_x11", "cosmic-comp", "niri", "quickshell"];

/// Every other program on the graphics card, except one process of ours.
pub fn programs(ours: Option<u32>) -> Vec<Program> {
    let out = Command::new("nvidia-smi").args(["pmon", "-c", "1", "-s", "um"]).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    // An idle card slows down, and then drawing a window looks like hard work. Count at full speed.
    let clocks = smi("clocks.sm,clocks.max.sm");
    let clock = clocks.first().and_then(|c| Some(c[0].parse::<f64>().ok()? / c[1].parse::<f64>().ok()?)).unwrap_or(1.0);
    let mut found = Vec::new();
    for (pid, load, mib) in pmon(&text) {
        let name = name_of(pid);
        if Some(pid) != ours && !DESKTOP.contains(&name.as_str()) {
            found.push(Program { name, load: load as f64 * clock, mib });
        }
    }
    found
}

fn name_of(pid: u32) -> String {
    // the program's file has the clearest name, except for Windows programs: those all run inside wine
    let file = fs::read_link(format!("/proc/{pid}/exe")).ok().map(|p| p.to_string_lossy().into_owned()).filter(|f| !f.contains("/wine"));
    let typed = || fs::read(format!("/proc/{pid}/cmdline")).ok().map(|c| String::from_utf8_lossy(c.split(|b| *b == 0).next().unwrap_or(&[])).into_owned());
    let path = file.or_else(typed).unwrap_or_default();
    let name = path.rsplit(['/', '\\']).next().unwrap_or("").trim_end_matches(".exe");
    if name.is_empty() { "Another program".into() } else { name.into() }
}

/// pid, load and memory from nvidia-smi's process table. The columns differ between drivers, so go by the heading.
fn pmon(text: &str) -> Vec<(u32, u64, u64)> {
    let heading: Vec<&str> = text.lines().next().unwrap_or("").trim_start_matches('#').split_whitespace().collect();
    let column = |name| heading.iter().position(|h| *h == name);
    let (Some(pid), Some(load), Some(mib)) = (column("pid"), column("sm"), column("fb")) else { return vec![] };
    let rows = text.lines().filter(|l| !l.starts_with('#')).map(|l| l.split_whitespace().collect::<Vec<_>>());
    let number = |row: &[&str], i: usize| row.get(i).and_then(|v| v.parse::<u64>().ok());
    rows.filter_map(|r| Some((number(&r, pid)? as u32, number(&r, load).unwrap_or(0), number(&r, mib).unwrap_or(0)))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_table_is_read_by_heading() {
        let text = "# gpu         pid   type     sm    mem    fb   ccpm    command \n# Idx           #    C/G      %      %     MB     MB    name \n    0       1996     G      -      -    237      0    Hyprland\n    0    1812867   C+G     20     35    548      0    Some Game.exe\n";
        assert_eq!(pmon(text), [(1996, 0, 237), (1812867, 20, 548)]);
        assert!(pmon("No devices were found").is_empty());
    }

    #[test]
    fn cards_with_and_without_their_own_memory() {
        let row = |name: &str, total: &str| vec![name.to_string(), total.to_string()];
        assert_eq!(card(&[row("NVIDIA GeForce RTX 4090", "24564")], None, 64000), (Some("GeForce RTX 4090".into()), 24564, false));
        assert_eq!(card(&[row("NVIDIA GeForce RTX 3090", "24576"), row("NVIDIA GeForce RTX 3090", "24576")], None, 64000), (Some("2x GeForce RTX 3090".into()), 49152, false));
        // a DGX Spark shares its memory, and the driver has no number for that
        for none in ["[N/A]", "Not Supported"] {
            assert_eq!(card(&[row("NVIDIA GB10", none)], None, 122500), (Some("GB10".into()), 122500, true));
        }
        assert_eq!(card(&[], None, 64000), (None, 0, false));
    }

    #[test]
    fn arm_processors_get_a_name() {
        let spark = "Architecture:  aarch64\nCPU(s):  20\n  Model name:  Cortex-X925\n    Core(s) per socket: 10\n  Model name:  Cortex-A725\n";
        assert_eq!(cores_by_name(spark).unwrap(), "Cortex-X925 + Cortex-A725");
        assert_eq!(cores_by_name("Architecture: aarch64\n"), None);
    }
}
