//! Seatbelt (sandbox-exec) profiles for bottles.
//!
//! Verified on macOS 27.0.1: the last matching rule wins; `(deny process-exec*)` then
//! allowing listed paths works; `(deny network-outbound (remote ip))` blocks TCP/UDP but
//! keeps unix sockets (wineserver needs them).

use kadeh_proto::BottleConfig;

use crate::runtime::Runtime;
use crate::Paths;

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Profile for one bottle:
/// - `(allow default)` as the base (light protection, keeps Metal/IOKit/WindowServer working);
/// - deny reads and writes under `/Users` and `/Volumes`, then allow the bottle dir (rw),
///   the runtime dir (ro), the session dir (rw) and the parent dirs Wine stats (literal, ro);
/// - deny writes everywhere except the bottle, the session dir, the temp dirs and `/dev`;
/// - deny process-exec except the runtime dir;
/// - when `config.network` is false, deny `network-outbound (remote ip)` and inbound ip.
pub fn profile(paths: &Paths, bottle: &str, config: &BottleConfig, runtime: &Runtime, session_dir: &std::path::Path) -> String {
    todo!()
}
