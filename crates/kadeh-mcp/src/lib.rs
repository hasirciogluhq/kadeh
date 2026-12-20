//! MCP server for agents. Every tool maps to a `kadeh_proto::Request` sent through a
//! [`Backend`]: the socket client for `kadeh mcp` (stdio), the in-process dispatcher for the
//! HTTP endpoint inside `kadeh service`.

mod http;
mod server;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use kadeh_proto::Backend;
use rmcp::ServiceExt;
use tokio::io::{AsyncRead, AsyncWrite};

pub use server::KadehServer;

pub const DEFAULT_HTTP_ADDR: &str = "127.0.0.1:7457";

/// Serve MCP over stdin/stdout until stdin closes.
pub async fn serve_stdio(backend: Arc<dyn Backend>) -> anyhow::Result<()> {
    serve_transport(backend, tokio::io::stdin(), tokio::io::stdout()).await
}

/// Serve MCP over any reader and writer (newline-delimited JSON-RPC) until the reader closes.
pub async fn serve_transport<R, W>(backend: Arc<dyn Backend>, reader: R, writer: W) -> anyhow::Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let running = KadehServer::new(backend)
        .serve((reader, writer))
        .await
        .map_err(|e| anyhow::anyhow!("MCP initialization failed: {e}"))?;
    running.waiting().await.map_err(|e| anyhow::anyhow!("MCP session failed: {e}"))?;
    Ok(())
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
    http::serve(backend, addr, &token_file, shutdown).await
}
