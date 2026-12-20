use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::{ApiError, Backend, ClientFrame, ErrorCode, Event, Reply, Request, ServerFrame};

/// Socket client. Every call opens its own connection, so one `Client` can be shared
/// freely across tasks.
#[derive(Debug)]
pub struct Client {
    socket: PathBuf,
    next_id: AtomicU64,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self { socket: socket.into(), next_id: AtomicU64::new(1) }
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// True when the service answers `Ping`.
    pub async fn is_up(&self) -> bool {
        matches!(self.call(Request::Ping, None).await, Ok(Reply::Pong { .. }))
    }

    async fn open(&self, request: Request) -> Result<(u64, BufReader<UnixStream>), ApiError> {
        let mut stream = UnixStream::connect(&self.socket).await.map_err(|e| {
            ApiError::new(ErrorCode::Unavailable, format!("cannot connect to {}: {e}", self.socket.display()))
                .with_hint("start the service with `kadeh service start`")
        })?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut line = serde_json::to_vec(&ClientFrame { id, request }).map_err(ApiError::internal)?;
        line.push(b'\n');
        stream.write_all(&line).await.map_err(|e| ApiError::new(ErrorCode::Unavailable, e.to_string()))?;
        Ok((id, BufReader::new(stream)))
    }

    async fn next_frame(reader: &mut BufReader<UnixStream>) -> Result<Option<ServerFrame>, ApiError> {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| ApiError::new(ErrorCode::Unavailable, e.to_string()))?;
        if n == 0 {
            return Ok(None);
        }
        serde_json::from_str(&line)
            .map(Some)
            .map_err(|e| ApiError::new(ErrorCode::Protocol, format!("bad frame from service: {e}: {line}")))
    }
}

#[async_trait]
impl Backend for Client {
    async fn call(&self, request: Request, progress: Option<mpsc::Sender<Event>>) -> Result<Reply, ApiError> {
        let (id, mut reader) = self.open(request).await?;
        loop {
            match Self::next_frame(&mut reader).await? {
                None => return Err(ApiError::new(ErrorCode::Unavailable, "service closed the connection")),
                Some(ServerFrame::Reply { id: rid, result }) if rid == id => return result,
                Some(ServerFrame::Event { id: rid, event }) if rid == id => {
                    if let Some(tx) = &progress {
                        let _ = tx.send(event).await;
                    }
                }
                Some(other) => {
                    return Err(ApiError::new(ErrorCode::Protocol, format!("unexpected frame: {other:?}")));
                }
            }
        }
    }

    async fn stream(&self, request: Request, events: mpsc::Sender<Event>) -> Result<(), ApiError> {
        let (id, mut reader) = self.open(request).await?;
        loop {
            let frame = tokio::select! {
                frame = Self::next_frame(&mut reader) => frame?,
                _ = events.closed() => return Ok(()),
            };
            match frame {
                None | Some(ServerFrame::End { .. }) => return Ok(()),
                Some(ServerFrame::Event { id: rid, event }) if rid == id => {
                    if events.send(event).await.is_err() {
                        return Ok(());
                    }
                }
                Some(ServerFrame::Reply { result: Err(e), .. }) => return Err(e),
                Some(other) => {
                    return Err(ApiError::new(ErrorCode::Protocol, format!("unexpected frame: {other:?}")));
                }
            }
        }
    }
}
