//! Command implementations. Each returns the process exit code.

pub mod bottle;
pub mod config;
pub mod debug;
pub mod graphics;
pub mod input;
pub mod misc;
pub mod runs;
pub mod runtime;
pub mod service;
pub mod svc;

use anyhow::{Result, anyhow};
use kadeh_proto::Reply;

/// Print a reply as JSON, one line (for `--json`).
pub fn print_json(reply: &Reply) -> Result<()> {
    println!("{}", serde_json::to_string(reply)?);
    Ok(())
}

/// A reply of the wrong kind for the request. Should not happen with a matching service.
pub fn unexpected(reply: &Reply) -> anyhow::Error {
    let json = serde_json::to_string(reply).unwrap_or_default();
    anyhow!("unexpected reply from the service: {json}")
}
