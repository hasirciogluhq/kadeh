use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::{ApiError, Event, Reply, Request};

/// Something that answers [`Request`]s: the socket [`crate::Client`] in the CLI and the
/// stdio MCP bridge, or the in-process dispatcher inside `kadeh service`.
#[async_trait]
pub trait Backend: Send + Sync {
    /// One request, one reply. `progress` receives `Event::Progress` (and any other event)
    /// sent before the reply, when given.
    async fn call(&self, request: Request, progress: Option<mpsc::Sender<Event>>) -> Result<Reply, ApiError>;

    /// A streaming request (`Logs { follow: true }`, `Events`). Events go to `events` until
    /// the stream ends; returns when it ends or when `events` is closed.
    async fn stream(&self, request: Request, events: mpsc::Sender<Event>) -> Result<(), ApiError>;
}
