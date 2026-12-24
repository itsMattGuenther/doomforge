//! What this machine really has. Everything is read live; nothing is guessed.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, process::Command};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Rig {
    pub gpu: Option<String>,
    pub vram_mib: u64,
    pub cpu: String,
    pub cores: usize,
    pub threads: usize,
    pub ram_mib: u64,
}

/// Live readings from the graphics card.
#[derive(Clone, Copy, Default)]
pub struct Gauges {
    pub vram_used_mib: u64,
    pub temp_c: f64,
    pub watts: f64,
    pub load: f64,
}

impl Rig {
    pub fn detect() -> Rig {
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
        let gpu = smi("name,memory.total");
        Rig {
            gpu: gpu.as_ref().map(|g| g[0].trim_start_matches("NVIDIA ").to_string()),
            vram_mib: gpu.and_then(|g| g[1].parse().ok()).unwrap_or(0),
            cpu: info.lines().find(|l| l.starts_with("model name")).and_then(field).unwrap_or("unknown CPU".into()),
            cores: if cores.is_empty() { threads } else { cores.len() },
            threads,
            ram_mib: meminfo("MemTotal"),
        }
    }
}

impl Rig {
    /// Same hardware? Memory may differ a little: the kernel keeps a varying slice for itself.
    pub fn same(&self, other: &Rig) -> bool {
        (&self.gpu, self.vram_mib, &self.cpu) == (&other.gpu, other.vram_mib, &other.cpu) && self.ram_mib.abs_diff(other.ram_mib) < 1024
    }
}

/// kB fields of /proc/meminfo, in MiB.
pub fn meminfo(key: &str) -> u64 {
    let text = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let line = text.lines().find(|l| l.starts_with(key)).unwrap_or("");
    line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) / 1024
}

/// First graphics card, as reported by the NVIDIA driver.
fn smi(query: &str) -> Option<Vec<String>> {
    let out = Command::new("nvidia-smi")
        .args([&format!("--query-gpu={query}"), "--format=csv,noheader,nounits"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let row: Vec<String> = text.lines().next()?.split(',').map(|v| v.trim().to_string()).collect();
    (row.len() == query.split(',').count()).then_some(row)
}

pub fn gauges() -> Option<Gauges> {
    let row = smi("memory.used,temperature.gpu,power.draw,utilization.gpu")?;
    let n = |i: usize| row[i].parse::<f64>().unwrap_or(0.0);
    Some(Gauges { vram_used_mib: n(0) as u64, temp_c: n(1), watts: n(2), load: n(3) })
}

/// Graphics memory held by one process.
pub fn vram_of(pid: u32) -> u64 {
    let out = Command::new("nvidia-smi")
        .args(["--query-compute-apps=pid,used_memory", "--format=csv,noheader,nounits"])
        .output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once(','))
        .filter(|(p, _)| p.trim() == pid.to_string())
        .filter_map(|(_, m)| m.trim().parse::<u64>().ok())
        .sum()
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
    let clock = smi("clocks.sm,clocks.max.sm").and_then(|c| Some(c[0].parse::<f64>().ok()? / c[1].parse::<f64>().ok()?)).unwrap_or(1.0);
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
}
