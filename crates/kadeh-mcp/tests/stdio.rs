//! MCP over an in-memory pipe, with raw JSON-RPC lines: initialize, tools/list, tools/call.

mod common;

use std::sync::Arc;

use common::FakeBackend;
use kadeh_mcp::serve_transport;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

async fn send(writer: &mut (impl AsyncWriteExt + Unpin), value: Value) {
    let mut line = value.to_string();
    line.push('\n');
    writer.write_all(line.as_bytes()).await.unwrap();
}

/// Next JSON-RPC message with the given id.
async fn reply(lines: &mut tokio::io::Lines<impl tokio::io::AsyncBufRead + Unpin>, id: u64) -> Value {
    loop {
        let line = tokio::time::timeout(std::time::Duration::from_secs(10), lines.next_line())
            .await
            .expect("server answered in time")
            .unwrap()
            .expect("server closed the pipe");
        let v: Value = serde_json::from_str(&line).expect("json-rpc line");
        if v["id"] == id {
            return v;
        }
    }
}

#[tokio::test]
async fn stdio_initialize_list_and_call() {
    let (client, server) = tokio::io::duplex(1 << 16);
    let (server_read, server_write) = tokio::io::split(server);
    let (client_read, mut client_write) = tokio::io::split(client);
    let server_task = tokio::spawn(serve_transport(Arc::new(FakeBackend), server_read, server_write));
    let mut lines = BufReader::new(client_read).lines();

    send(
        &mut client_write,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"0"}}}),
    )
    .await;
    let init = reply(&mut lines, 1).await;
    assert_eq!(init["result"]["serverInfo"]["name"], "kadeh", "{init}");
    assert!(init["result"]["capabilities"]["tools"].is_object(), "{init}");

    send(&mut client_write, json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await;

    send(&mut client_write, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).await;
    let list = reply(&mut lines, 2).await;
    let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for expected in ["doctor", "run", "logs", "wait_for_log", "bottle_remove", "win_service_control", "kill"] {
        assert!(names.contains(&expected), "missing tool {expected}: {names:?}");
    }

    send(
        &mut client_write,
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bottle_list","arguments":{}}}),
    )
    .await;
    let call = reply(&mut lines, 3).await;
    assert_eq!(call["result"]["isError"], false, "{call}");
    assert!(call["result"]["content"][0]["text"].as_str().unwrap().contains("\"type\":\"bottles\""));

    send(
        &mut client_write,
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"bottle_info","arguments":{"name":"x"}}}),
    )
    .await;
    let err = reply(&mut lines, 4).await;
    assert_eq!(err["result"]["isError"], true, "{err}");
    let text = err["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("no such bottle") && text.contains("hint: create it first"), "{text}");

    send(
        &mut client_write,
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"wait_for_log",
            "arguments":{"id":7,"pattern":"login ready","timeout_secs":5}}}),
    )
    .await;
    let waited = reply(&mut lines, 5).await;
    let text = waited["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("\"matched\":true") && text.contains("Steam login ready"), "{text}");

    drop(client_write);
    server_task.abort();
}
