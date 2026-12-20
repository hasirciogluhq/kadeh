//! Fake backend for the MCP tests.

use async_trait::async_trait;
use chrono::Utc;
use kadeh_proto::{ApiError, Backend, ErrorCode, Event, LogLine, LogStreamSel, Reply, Request};
use tokio::sync::mpsc;

/// Answers `BottleList` and streams two log lines for `Logs { follow: true }`.
pub struct FakeBackend;

#[async_trait]
impl Backend for FakeBackend {
    async fn call(&self, request: Request, _progress: Option<mpsc::Sender<Event>>) -> Result<Reply, ApiError> {
        match request {
            Request::BottleList => Ok(Reply::Bottles(vec![])),
            _ => Err(ApiError::new(ErrorCode::NotFound, "no such bottle").with_hint("create it first")),
        }
    }

    async fn stream(&self, request: Request, events: mpsc::Sender<Event>) -> Result<(), ApiError> {
        if let Request::Logs { id, .. } = request {
            for text in ["starting", "Steam login ready"] {
                let line = LogLine { ts: Utc::now(), stream: LogStreamSel::Stdout, line: text.into() };
                if events.send(Event::Log { id, line }).await.is_err() {
                    break;
                }
            }
        }
        Ok(())
    }
}
