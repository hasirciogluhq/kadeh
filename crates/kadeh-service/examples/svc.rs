//! Test helper: runs the service in the foreground, like `kadeh service run`.
//! The watchdog tests start this binary as the "service" (KADEH_HOME selects the root).

use kadeh_core::Paths;
use kadeh_service::ServiceOptions;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let root = std::env::var("KADEH_HOME").map_err(|_| anyhow::anyhow!("KADEH_HOME is not set"))?;
    kadeh_service::serve(ServiceOptions { paths: Paths::at(root), mcp_addr: None, log_to_stderr: false }).await
}
