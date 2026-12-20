//! MCP server for agents. Every tool maps to a `kadeh_proto::Request` sent through a
//! [`Backend`]: the socket client for `kadeh mcp` (stdio), the in-process dispatcher for the
//! HTTP endpoint inside `kadeh service`.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use kadeh_proto::Backend;

pub const DEFAULT_HTTP_ADDR: &str = "127.0.0.1:7457";

/// Serve MCP over stdin/stdout until stdin closes.
pub async fn serve_stdio(backend: Arc<dyn Backend>) -> anyhow::Result<()> {
    todo!()
}

/// Serve MCP (streamable HTTP) at `http://<addr>/mcp` until `shutdown` resolves.
/// Requests must carry `Authorization: Bearer <token>`, where the token is read from
/// `token_file` (created with mode 0600 when missing). Requests with a non-local `Host` or
/// `Origin` header are rejected (DNS rebinding).
pub async fn serve_http(
    backend: Arc<dyn Backend>,
    addr: SocketAddr,
    token_file: PathBuf,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    todo!()
}
