//! Port of `bento/interfaces/http/host_resources.py`.
//!
//! CPU cores and physical RAM of this machine, read with the standard library only.
//!
//! Used by the smart search onboarding suggestion (D8, `domain::smart_search::suggest_in_onboarding`). A value that
//! cannot be read is 0, which never suggests anything.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HostResources {
    pub cpu_cores: i64,
    pub ram_bytes: i64,
}

/// Cached for the process (`lru_cache(maxsize=1)`).
pub fn host_resources() -> HostResources {
    static CACHE: OnceLock<HostResources> = OnceLock::new();
    *CACHE.get_or_init(|| HostResources {
        cpu_cores: std::thread::available_parallelism()
            .map(|cores| cores.get() as i64)
            .unwrap_or(0),
        ram_bytes: physical_ram_bytes(),
    })
}

/// Total physical memory in bytes; 0 when unknown.
pub fn physical_ram_bytes() -> i64 {
    platform_ram_bytes().unwrap_or(0)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn platform_ram_bytes() -> Option<i64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    parse_meminfo_total(&text)
}

#[cfg(target_os = "macos")]
fn platform_ram_bytes() -> Option<i64> {
    let output = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|bytes| *bytes > 0)
}

#[cfg(target_os = "windows")]
fn platform_ram_bytes() -> Option<i64> {
    // `GlobalMemoryStatusEx` needs FFI (`unsafe` is denied in this workspace); ask PowerShell/CIM instead.
    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|bytes| *bytes > 0)
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_os = "macos",
    target_os = "windows"
)))]
fn platform_ram_bytes() -> Option<i64> {
    None
}

/// `MemTotal` of `/proc/meminfo` (reported in KiB) in bytes.
pub fn parse_meminfo_total(text: &str) -> Option<i64> {
    let line = text.lines().find(|line| line.starts_with("MemTotal:"))?;
    let mut parts = line["MemTotal:".len()..].split_whitespace();
    let value: i64 = parts.next()?.parse().ok()?;
    let multiplier = match parts.next() {
        Some(unit) if unit.eq_ignore_ascii_case("kb") => 1024,
        Some(unit) if unit.eq_ignore_ascii_case("mb") => 1024 * 1024,
        None => 1,
        Some(_) => return None,
    };
    let bytes = value.checked_mul(multiplier)?;
    (bytes > 0).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_total_is_read_in_bytes() {
        let text = "MemTotal:       16303428 kB\nMemFree:         1000000 kB\n";
        assert_eq!(parse_meminfo_total(text), Some(16_303_428 * 1024));
        assert_eq!(parse_meminfo_total("MemFree: 1 kB\n"), None);
        assert_eq!(parse_meminfo_total("MemTotal: 0 kB\n"), None);
    }

    #[test]
    fn host_resources_never_fail() {
        let resources = host_resources();
        assert!(resources.cpu_cores >= 0 && resources.ram_bytes >= 0);
        assert_eq!(resources, host_resources());
    }
}
