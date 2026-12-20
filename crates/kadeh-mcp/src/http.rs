//! Streamable HTTP endpoint: bearer token, Host and Origin checks, graceful shutdown.

use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, bail};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use kadeh_proto::Backend;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use tokio_util::sync::CancellationToken;

use crate::server::KadehServer;

/// Hosts accepted in the `Host` header (without the port).
const LOCAL_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "::1"];

pub async fn serve(
    backend: Arc<dyn Backend>,
    addr: SocketAddr,
    token_file: &Path,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let token = load_or_create_token(token_file)?;
    let cancel = CancellationToken::new();
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancel.child_token())
        .with_allowed_hosts(["localhost", "127.0.0.1", "[::1]"]);
    let factory = backend.clone();
    let service = StreamableHttpService::new(
        move || Ok(KadehServer::new(factory.clone())),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let guard = Arc::new(Guard { token });
    let app = axum::Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn_with_state(guard, check_request));

    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding the MCP endpoint on {addr}"))?;
    tracing::info!(%addr, "MCP HTTP endpoint listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            // Ends the open streams, so the server can finish.
            cancel.cancel();
        })
        .await
        .context("MCP HTTP server")?;
    Ok(())
}

struct Guard {
    token: String,
}

/// Reject non-local Host or Origin headers (403), then require the bearer token (401).
async fn check_request(State(guard): State<Arc<Guard>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    if !host_is_local(headers.get(header::HOST).and_then(|v| v.to_str().ok())) {
        return (StatusCode::FORBIDDEN, "host not allowed").into_response();
    }
    if let Some(origin) = headers.get(header::ORIGIN) {
        let local = origin
            .to_str()
            .ok()
            .and_then(|o| o.split_once("://"))
            .is_some_and(|(_, rest)| host_is_local(Some(rest.split('/').next().unwrap_or(""))));
        if !local {
            return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
        }
    }
    match bearer(headers) {
        Some(token) if constant_time_eq(token.as_bytes(), guard.token.as_bytes()) => next.run(request).await,
        _ => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer realm=\"kadeh\"")],
            "missing or wrong bearer token",
        )
            .into_response(),
    }
}

/// `host` or `host:port` (or `[v6]:port`) names a loopback address.
fn host_is_local(value: Option<&str>) -> bool {
    let Some(value) = value else { return false };
    let host = if let Some(rest) = value.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        value.rsplit_once(':').map(|(h, _)| h).unwrap_or(value)
    };
    LOCAL_HOSTS.contains(&host)
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ").map(str::trim)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Read the token from `path`. When the file is missing, write 32 random bytes as hex
/// with mode 0600.
pub fn load_or_create_token(path: &Path) -> anyhow::Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let token = text.trim().to_owned();
            if token.is_empty() {
                bail!("token file {} is empty; delete it to create a new token", path.display());
            }
            Ok(token)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut random = [0u8; 32];
            fs::File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut random))
                .context("reading random bytes for the MCP token")?;
            let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .with_context(|| format!("creating token file {}", path.display()))?;
            writeln!(file, "{token}")?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
            Ok(token)
        }
        Err(e) => Err(e).with_context(|| format!("reading token file {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_hosts() {
        assert!(host_is_local(Some("127.0.0.1:7457")));
        assert!(host_is_local(Some("localhost")));
        assert!(host_is_local(Some("[::1]:7457")));
        assert!(!host_is_local(Some("evil.example:7457")));
        assert!(!host_is_local(None));
    }

    #[test]
    fn token_is_created_once_with_mode_0600() {
        let dir = std::env::temp_dir().join(format!("kadeh-mcp-token-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("mcp.token");
        let first = load_or_create_token(&path).unwrap();
        assert_eq!(first.len(), 64);
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(load_or_create_token(&path).unwrap(), first);
        let _ = fs::remove_dir_all(&dir);
    }
}
