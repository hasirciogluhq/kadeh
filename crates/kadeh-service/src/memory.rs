//! System memory: `kern.memorystatus_level`, swap usage and RAM size, plus pressure levels.

use kadeh_proto::MemoryPressure;
use tokio::process::Command;

/// Below this percentage of "available" memory the pressure level is `Warn`.
pub const WARN_FREE_PERCENT: u32 = 25;
/// Below this percentage the pressure level is `Critical`; helpers get killed under `KillHelpers`.
pub const CRITICAL_FREE_PERCENT: u32 = 12;
/// How often the monitor samples memory.
pub const SAMPLE_INTERVAL_SECS: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemSample {
    pub free_percent: u32,
    pub swap_used_bytes: u64,
    pub total_bytes: u64,
}

pub fn pressure_for(free_percent: u32) -> MemoryPressure {
    if free_percent < CRITICAL_FREE_PERCENT {
        MemoryPressure::Critical
    } else if free_percent < WARN_FREE_PERCENT {
        MemoryPressure::Warn
    } else {
        MemoryPressure::Normal
    }
}

/// Read the three values with one `sysctl -n` call. Output order: the three keys, one per line.
pub async fn sample() -> std::io::Result<MemSample> {
    let out = Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.memorystatus_level", "hw.memsize", "vm.swapusage"])
        .output()
        .await?;
    let text = String::from_utf8_lossy(&out.stdout);
    parse_sysctl(&text).ok_or_else(|| std::io::Error::other(format!("unexpected sysctl output: {text:?}")))
}

/// Parse the output of `sysctl -n kern.memorystatus_level hw.memsize vm.swapusage`.
pub fn parse_sysctl(text: &str) -> Option<MemSample> {
    let mut lines = text.lines();
    let free_percent: u32 = lines.next()?.trim().parse().ok()?;
    let total_bytes: u64 = lines.next()?.trim().parse().ok()?;
    let swap_used_bytes = parse_swap_used(lines.next().unwrap_or(""));
    Some(MemSample { free_percent, swap_used_bytes, total_bytes })
}

/// `vm.swapusage`: `total = 5120.00M  used = 3662.06M  free = 1457.94M  (encrypted)`.
pub fn parse_swap_used(text: &str) -> u64 {
    let mut tokens = text.split_whitespace();
    while let Some(t) = tokens.next() {
        if t == "used" {
            tokens.next(); // "="
            let value = tokens.next().unwrap_or("");
            let (num, unit) = value.split_at(value.trim_end_matches(|c: char| c.is_ascii_alphabetic()).len());
            let n: f64 = num.parse().unwrap_or(0.0);
            let mult = match unit {
                "G" => 1024.0 * 1024.0 * 1024.0,
                "M" => 1024.0 * 1024.0,
                "K" => 1024.0,
                _ => 1.0,
            };
            return (n * mult) as u64;
        }
    }
    0
}

/// Ask every malloc zone to return freed pages to the OS. Used when pressure turns critical.
pub fn release_malloc_caches() {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: a null zone means "all zones"; the function only releases free memory.
    unsafe {
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_thresholds() {
        assert_eq!(pressure_for(60), MemoryPressure::Normal);
        assert_eq!(pressure_for(24), MemoryPressure::Warn);
        assert_eq!(pressure_for(11), MemoryPressure::Critical);
    }

    #[test]
    fn parses_sysctl_output() {
        let s = parse_sysctl("49\n17179869184\ntotal = 5120.00M  used = 3662.06M  free = 1457.94M  (encrypted)\n")
            .unwrap();
        assert_eq!(s.free_percent, 49);
        assert_eq!(s.total_bytes, 17_179_869_184);
        assert_eq!(s.swap_used_bytes, (3662.06 * 1024.0 * 1024.0) as u64);
        assert!(parse_sysctl("oops").is_none());
    }

    #[tokio::test]
    async fn live_sample_is_sane() {
        let s = sample().await.unwrap();
        assert!(s.total_bytes > 1 << 30);
        assert!(s.free_percent <= 100);
    }
}
