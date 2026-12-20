//! Unix-socket server: NDJSON frames (`kadeh_proto`), one task per request, many connections.
//! Replies and events of one connection go through one writer task. When the client leaves,
//! the connection's request tasks are aborted, which ends its streams.

use kadeh_proto::{ApiError, Backend, ClientFrame, ErrorCode, Event, Reply, Request, ServerFrame};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;

use crate::dispatch::Dispatcher;

const FRAME_BUFFER: usize = 256;
const EVENT_BUFFER: usize = 256;

/// Resolves once the flag is (or becomes) true.
pub(crate) async fn wait_flag(mut rx: watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Accept connections until the shutdown flag is set.
pub(crate) async fn accept_loop(listener: UnixListener, dispatcher: Dispatcher, stop: watch::Receiver<bool>) {
    let stop = wait_flag(stop);
    tokio::pin!(stop);
    loop {
        tokio::select! {
            _ = &mut stop => return,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(connection(stream, dispatcher.clone()));
                }
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            },
        }
    }
}

async fn connection(stream: UnixStream, dispatcher: Dispatcher) {
    let (read, write) = stream.into_split();
    let (tx, rx) = mpsc::channel::<ServerFrame>(FRAME_BUFFER);
    let writer = tokio::spawn(write_frames(write, rx));
    let mut lines = BufReader::new(read).lines();
    let mut tasks = JoinSet::new();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<ClientFrame>(&line) {
            Ok(frame) => {
                tasks.spawn(handle_frame(frame, dispatcher.clone(), tx.clone()));
            }
            Err(e) => {
                let err = ApiError::new(ErrorCode::Protocol, format!("bad request frame: {e}"));
                let _ = tx.send(ServerFrame::Reply { id: 0, result: Err(err) }).await;
            }
        }
        while tasks.try_join_next().is_some() {}
    }
    // The client is gone: abort what it was still waiting for (streams end here).
    drop(tasks);
    drop(tx);
    let _ = writer.await;
}

async fn write_frames(mut write: OwnedWriteHalf, mut rx: mpsc::Receiver<ServerFrame>) {
    while let Some(frame) = rx.recv().await {
        let mut bytes = match serde_json::to_vec(&frame) {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(error = %e, "cannot encode frame");
                continue;
            }
        };
        bytes.push(b'\n');
        if write.write_all(&bytes).await.is_err() {
            break;
        }
    }
    let _ = write.shutdown().await;
}

async fn handle_frame(frame: ClientFrame, dispatcher: Dispatcher, tx: mpsc::Sender<ServerFrame>) {
    let id = frame.id;
    if is_streaming(&frame.request) {
        let (events_tx, mut events_rx) = mpsc::channel::<Event>(EVENT_BUFFER);
        let frames = tx.clone();
        let forward = tokio::spawn(async move {
            while let Some(event) = events_rx.recv().await {
                if frames.send(ServerFrame::Event { id, event }).await.is_err() {
                    break;
                }
            }
        });
        let result = dispatcher.stream(frame.request, events_tx).await;
        let _ = forward.await;
        let last = match result {
            Ok(()) => ServerFrame::End { id },
            Err(e) => ServerFrame::Reply { id, result: Err(e) },
        };
        let _ = tx.send(last).await;
    } else {
        let (progress_tx, mut progress_rx) = mpsc::channel::<Event>(EVENT_BUFFER);
        let frames = tx.clone();
        let forward = tokio::spawn(async move {
            while let Some(event) = progress_rx.recv().await {
                if frames.send(ServerFrame::Event { id, event }).await.is_err() {
                    break;
                }
            }
        });
        let result: Result<Reply, ApiError> = dispatcher.call(frame.request, Some(progress_tx)).await;
        let _ = forward.await;
        let _ = tx.send(ServerFrame::Reply { id, result }).await;
    }
}

fn is_streaming(request: &Request) -> bool {
    matches!(request, Request::Logs { follow: true, .. } | Request::Events { .. })
}
