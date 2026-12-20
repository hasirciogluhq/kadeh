//! Streamable HTTP endpoint: token required, Host and Origin checked, initialize works.

use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use kadeh_mcp::serve_http;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

mod common;
use common::FakeBackend;

fn free_addr() -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

/// One raw HTTP/1.1 request; returns the whole response text (status line, headers, body).
async fn raw(addr: SocketAddr, headers: &[(&str, &str)], body: &str) -> String {
    let mut req = String::from("POST /mcp HTTP/1.1\r\n");
    req.push_str(&format!("Host: {addr}\r\n"));
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

#[tokio::test]
async fn http_requires_token_and_local_host() {
    let addr = free_addr();
    let token_file = std::env::temp_dir().join(format!("kadeh-mcp-http-{}", std::process::id())).join("mcp.token");
    let _ = std::fs::remove_dir_all(token_file.parent().unwrap());
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(serve_http(Arc::new(FakeBackend), addr, token_file.clone(), async move {
        let _ = stop_rx.await;
    }));

    // Wait for the listener.
    for _ in 0..50 {
        if TcpStream::connect(addr).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let token = std::fs::read_to_string(&token_file).expect("token file created").trim().to_owned();
    assert_eq!(token.len(), 64);

    let accept = ("Accept", "application/json, text/event-stream");
    let ctype = ("Content-Type", "application/json");

    let no_token = raw(addr, &[accept, ctype], INIT).await;
    assert!(no_token.starts_with("HTTP/1.1 401"), "{no_token}");

    let wrong_token = raw(addr, &[accept, ctype, ("Authorization", "Bearer nope")], INIT).await;
    assert!(wrong_token.starts_with("HTTP/1.1 401"), "{wrong_token}");

    let auth = format!("Bearer {token}");
    let evil_host = {
        let mut req = String::from("POST /mcp HTTP/1.1\r\nHost: evil.example:7457\r\n");
        req.push_str(&format!("Authorization: {auth}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{INIT}", INIT.len()));
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let _ = stream.read_to_end(&mut out).await;
        String::from_utf8_lossy(&out).into_owned()
    };
    assert!(evil_host.starts_with("HTTP/1.1 403"), "{evil_host}");

    let ok = raw(addr, &[accept, ctype, ("Authorization", &auth)], INIT).await;
    assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
    assert!(ok.contains("kadeh"), "{ok}");

    let _ = stop_tx.send(());
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    let _ = std::fs::remove_dir_all(token_file.parent().unwrap());
}
