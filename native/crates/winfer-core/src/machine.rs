//! What kind of computer this is, for its icon in the device panel: `laptop`, `desktop`, `imac`,
//! `mac-studio`, `mac-mini` or `mac-pro`; and how it's doing (load, memory, disk, uptime,
//! battery), which paired machines show (`machine.get`).

use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a reading is reused: paired machines ask every few seconds at most.
const STATS_FRESH: Duration = Duration::from_secs(3);

/// What a paired machine asks with `machine.get`: what it is and how it's doing. `version` is
/// winfer's (or winferd's). Blocking (a few ms; the first call samples the CPU for 200 ms).
pub fn info(version: &str) -> Value {
    json!({
        "t": "machine",
        "version": version,
        "os": std::env::consts::OS,
        "osName": os_name(),
        "arch": std::env::consts::ARCH,
        "form": form(),
        "stats": stats(),
        // What it can do that older ones can't.
        "caps": [crate::remote_updates::CAP],
        // Whose server it is, if it's one at a provider winfer knows.
        "cloud": crate::cloud::identity::Identity::own().map(|i| i.to_json()),
    })
}

/// "macOS 26.1", "Ubuntu 24.04", "Windows 11".
pub fn os_name() -> String {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let name = sysinfo::System::name().unwrap_or_default();
        let version = sysinfo::System::os_version().unwrap_or_default();
        let name = match name.as_str() {
            "Darwin" | "" if cfg!(target_os = "macos") => "macOS".to_string(),
            n if n.starts_with("Windows") => "Windows".to_string(),
            n => n.to_string(),
        };
        // Windows reports its build ("10 (26100)"): 22000 and later is Windows 11.
        let version = if name == "Windows" {
            let build = version.split(['(', ')']).nth(1).and_then(|b| b.trim().parse::<u32>().ok()).unwrap_or(0);
            if build >= 22000 { "11".to_string() } else { version.split(' ').next().unwrap_or_default().to_string() }
        } else {
            version
        };
        format!("{name} {version}").trim().to_string()
    })
    .clone()
}

/// Load, CPU use, memory, disk, uptime and battery (`server.stats` in a winferd's mirror, `stats`
/// in `machine.get`'s answer). Sizes in bytes, uptime in seconds, CPU in percent of all cores.
pub fn stats() -> Value {
    static LAST: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
    static SYSTEM: OnceLock<Mutex<sysinfo::System>> = OnceLock::new();
    if let Some((at, v)) = LAST.lock().as_ref()
        && at.elapsed() < STATS_FRESH
    {
        return v.clone();
    }
    let mut first = false;
    let system = SYSTEM.get_or_init(|| {
        first = true;
        Mutex::new(sysinfo::System::new())
    });
    let (cpu, cpus, mem_total, mem_used) = {
        let mut sys = system.lock();
        sys.refresh_cpu_usage();
        if first {
            // Use is measured between two readings.
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            sys.refresh_cpu_usage();
        }
        sys.refresh_memory();
        (sys.global_cpu_usage(), sys.cpus().len().max(1), sys.total_memory(), sys.used_memory())
    };
    let load = sysinfo::System::load_average().one;
    let (disk_total, disk_used) = home_disk().unwrap_or((0, 0));
    let v = json!({
        "cpus": cpus,
        // Windows has no load average (it reads 0): CPU use stands in.
        "load": (load > 0.0 || !cfg!(windows)).then_some((load * 100.0).round() / 100.0),
        "cpu": (cpu * 10.0).round() / 10.0,
        "memTotal": (mem_total > 0).then_some(mem_total), "memUsed": (mem_total > 0).then_some(mem_used),
        "diskTotal": (disk_total > 0).then_some(disk_total), "diskUsed": (disk_total > 0).then_some(disk_used),
        "uptime": sysinfo::System::uptime(),
        "battery": battery(),
    });
    *LAST.lock() = Some((Instant::now(), v.clone()));
    v
}

/// Starts the CPU's first reading off the caller's thread, so the first answer has it at once.
pub fn warm() {
    std::thread::spawn(|| {
        stats();
    });
}

/// The disk the home folder is on: (total, used).
fn home_disk() -> Option<(u64, u64)> {
    let home = dirs::home_dir()?;
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let disk = disks.list().iter().filter(|d| home.starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len())?;
    Some((disk.total_space(), disk.total_space().saturating_sub(disk.available_space())))
}

/// A laptop's battery: percent, charging, on power, minutes left. None without one.
fn battery() -> Option<Value> {
    let (percent, charging, plugged, minutes) = read_battery()?;
    Some(json!({ "percent": percent, "charging": charging, "plugged": plugged, "minutes": minutes }))
}

#[cfg(target_os = "macos")]
fn read_battery() -> Option<(u8, bool, bool, Option<u32>)> {
    let out = std::process::Command::new("pmset").args(["-g", "batt"]).output().ok()?;
    parse_pmset(&String::from_utf8_lossy(&out.stdout))
}

/// `pmset -g batt`: "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=…)\t72%; discharging; 5:03 remaining present: true".
#[cfg(any(target_os = "macos", test))]
fn parse_pmset(text: &str) -> Option<(u8, bool, bool, Option<u32>)> {
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    let after = line.split_once('\t').map_or(line, |(_, rest)| rest);
    let mut parts = after.split(';').map(str::trim);
    let percent = parts.next()?.trim_end_matches('%').parse::<u8>().ok()?;
    let state = parts.next().unwrap_or_default();
    let rest = parts.next().unwrap_or_default();
    let plugged = text.contains("'AC Power'");
    let minutes = rest.split_whitespace().next().and_then(|t| t.split_once(':')).and_then(|(h, m)| Some(h.parse::<u32>().ok()? * 60 + m.parse::<u32>().ok()?)).filter(|m| *m > 0);
    Some((percent, state == "charging", plugged, minutes))
}

#[cfg(target_os = "windows")]
fn read_battery() -> Option<(u8, bool, bool, Option<u32>)> {
    #[repr(C)]
    #[derive(Default)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }
    unsafe extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }
    let mut s = SystemPowerStatus::default();
    // SAFETY: a plain out-struct of the documented layout.
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 || s.battery_flag == 128 || s.battery_flag == 255 || s.battery_life_percent > 100 {
        return None;
    }
    let minutes = (s.battery_life_time != u32::MAX).then_some(s.battery_life_time / 60).filter(|m| *m > 0);
    Some((s.battery_life_percent, s.battery_flag & 8 != 0, s.ac_line_status == 1, minutes))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn read_battery() -> Option<(u8, bool, bool, Option<u32>)> {
    let dir = std::fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("BAT")))?;
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).map(|s| s.trim().to_string()).unwrap_or_default();
    let percent = read("capacity").parse::<u8>().ok()?;
    let status = read("status");
    Some((percent.min(100), status == "Charging", status != "Discharging", None))
}

/// This machine's. Blocking the first time.
pub fn form() -> &'static str {
    static FORM: OnceLock<&str> = OnceLock::new();
    FORM.get_or_init(detect)
}

/// The Mac a product name, model id or computer name speaks of ("Mac Studio von Ricky").
pub fn mac_form(text: &str) -> Option<&'static str> {
    let text: String = text.to_lowercase().chars().filter(char::is_ascii_alphanumeric).collect();
    // `imac` before `macpro`: an "iMac Pro" is an iMac.
    [("macbook", "laptop"), ("imac", "imac"), ("macstudio", "mac-studio"), ("macmini", "mac-mini"), ("macpro", "mac-pro")]
        .into_iter()
        .find(|(model, _)| text.contains(model))
        .map(|(_, form)| form)
}

#[cfg(target_os = "macos")]
fn detect() -> &'static str {
    let run = |cmd: &str, args: &[&str]| std::process::Command::new(cmd).args(args).output().ok().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    // Apple Silicon's `hw.model` ("Mac14,13") doesn't say which Mac; the product name does.
    // Intel Macs have no product name, but their `hw.model` does ("MacBookPro16,1").
    let product = run("ioreg", &["-rd1", "-c", "IOPlatformDevice", "-k", "product-name"]);
    product.lines().find(|l| l.contains("\"product-name\"")).and_then(mac_form).or_else(|| mac_form(&run("sysctl", &["-n", "hw.model"]))).unwrap_or("desktop")
}

#[cfg(target_os = "windows")]
fn detect() -> &'static str {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", "(Get-CimInstance Win32_SystemEnclosure).ChassisTypes[0]"])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output();
    chassis(&out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn detect() -> &'static str {
    chassis(&std::fs::read_to_string("/sys/class/dmi/id/chassis_type").unwrap_or_default())
}

/// An SMBIOS chassis type: portables, notebooks, tablets and convertibles are laptops.
#[cfg(any(not(target_os = "macos"), test))]
fn chassis(kind: &str) -> &'static str {
    match kind.trim().parse::<u8>() {
        Ok(8..=11 | 14 | 30..=32) => "laptop",
        _ => "desktop",
    }
}

#[cfg(test)]
mod tests {
    use super::{chassis, mac_form, parse_pmset};

    #[test]
    fn reads_pmset() {
        let on_battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=4653155)\t72%; discharging; 5:03 remaining present: true\n";
        assert_eq!(parse_pmset(on_battery), Some((72, false, false, Some(303))));
        let charging = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t41%; charging; 1:12 remaining present: true\n";
        assert_eq!(parse_pmset(charging), Some((41, true, true, Some(72))));
        let full = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(parse_pmset(full), Some((100, false, true, None)));
        assert_eq!(parse_pmset("Now drawing from 'AC Power'\n"), None);
    }

    #[test]
    fn stats_say_how_the_machine_is() {
        let s = super::stats();
        assert!(s["cpus"].as_u64().unwrap() >= 1);
        assert!(s["memTotal"].as_u64().unwrap() > 0);
        assert!(s["uptime"].as_u64().is_some());
    }

    #[test]
    fn macs_are_told_apart() {
        assert_eq!(mac_form("Mac Studio von Ricky"), Some("mac-studio"));
        assert_eq!(mac_form("MacBook Pro (16-inch, 2021)"), Some("laptop"));
        assert_eq!(mac_form("Macmini8,1"), Some("mac-mini"));
        assert_eq!(mac_form("iMacPro1,1"), Some("imac"));
        assert_eq!(mac_form("MacPro7,1"), Some("mac-pro"));
        assert_eq!(mac_form("PC-RP-WORKS"), None);
    }

    #[test]
    fn chassis_types() {
        assert_eq!(chassis("10\n"), "laptop");
        assert_eq!(chassis("3"), "desktop");
        assert_eq!(chassis(""), "desktop");
    }
}
