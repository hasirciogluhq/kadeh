//! Measures how much mouse motion the Wine input path loses or delays.
//!
//! - `analysis`: pure functions on motion series (loss, zero-motion ratio, latency, gaps,
//!   quantization, cross-correlation lag). Unit-tested on synthetic data.
//! - `plan`: the synthetic motion schedule (pure, deterministic).
//! - `report`: text table and JSON.
//! - `clock`: mach time and QPC conversion.
//! - `cg`, `hid`: macOS only. Posting CGEvents (synthetic input) and reading the physical
//!   mouse through IOHIDManager. Both are raw FFI, no extra crates.

pub mod analysis;
pub mod clock;
pub mod plan;
pub mod report;

#[cfg(target_os = "macos")]
pub mod cg;
#[cfg(target_os = "macos")]
pub mod hid;
