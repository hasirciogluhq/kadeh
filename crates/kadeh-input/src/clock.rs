//! Clocks. The sender stamps each posted event with mach time (nanoseconds). The probe
//! stamps with QueryPerformanceCounter ticks; `qpc_to_ns` converts those.

/// Nanoseconds for a QPC tick count at `hz` ticks per second.
pub fn qpc_to_ns(ticks: i64, hz: i64) -> i64 {
    if hz <= 0 {
        return 0;
    }
    ((ticks as i128) * 1_000_000_000 / hz as i128) as i64
}

#[cfg(target_os = "macos")]
mod mach {
    use std::sync::OnceLock;

    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }

    fn timebase() -> (u64, u64) {
        static TB: OnceLock<(u64, u64)> = OnceLock::new();
        *TB.get_or_init(|| {
            let mut tb = Timebase { numer: 0, denom: 0 };
            // SAFETY: valid out-pointer; the call only fills it.
            unsafe { mach_timebase_info(&mut tb) };
            (u64::from(tb.numer.max(1)), u64::from(tb.denom.max(1)))
        })
    }

    /// Mach ticks to nanoseconds.
    pub fn ticks_to_ns(ticks: u64) -> i64 {
        let (numer, denom) = timebase();
        ((ticks as u128) * numer as u128 / denom as u128) as i64
    }

    /// Current mach time in nanoseconds.
    pub fn now_ns() -> i64 {
        // SAFETY: no arguments, no preconditions.
        ticks_to_ns(unsafe { mach_absolute_time() })
    }
}

#[cfg(target_os = "macos")]
pub use mach::{now_ns, ticks_to_ns};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_mhz_counter() {
        assert_eq!(qpc_to_ns(10_000_000, 10_000_000), 1_000_000_000);
        assert_eq!(qpc_to_ns(1, 10_000_000), 100);
    }

    #[test]
    fn zero_frequency_does_not_divide() {
        assert_eq!(qpc_to_ns(5, 0), 0);
    }
}
