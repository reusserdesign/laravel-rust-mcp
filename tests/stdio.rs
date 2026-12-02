mod common;

use common::rpc;
use laravel::testing::prelude::*;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Write each message as a line, close the input, and read every line the server writes back.
async fn exchange(messages: &[String]) -> Vec<Value> {
    let (client, server_side) = tokio::io::duplex(64 * 1024);
    let (server_read, server_write) = tokio::io::split(server_side);
    let (client_read, mut client_write) = tokio::io::split(client);

    let serving = laravel::task::spawn(laravel_mcp::serve_stdio(common::weather(), server_read, server_write));

    for message in messages {
        client_write.write_all(message.as_bytes()).await.unwrap();
        client_write.write_all(b"\n").await.unwrap();
    }
    client_write.shutdown().await.unwrap();
    drop(client_write);

    let mut lines = BufReader::new(client_read).lines();
    let mut received = Vec::new();
    while let Some(line) = lines.next_line().await.unwrap() {
        received.push(serde_json::from_str(&line).unwrap());
    }

    serving.await.unwrap().unwrap();
    received
}

#[laravel::test(app = common::create)]
async fn requests_are_answered_one_line_each(_app: Application) {
    let mut call = rpc("tools/call", json!({ "name": "import-cities", "arguments": {} }));
    call["id"] = json!("call");
    let messages = vec![
        rpc("server/discover", json!({})).to_string(),
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string(),
        call.to_string(),
        "{broken".to_owned(),
    ];

    let received = exchange(&messages).await;

    let discover = received.iter().find(|message| message["id"] == 1).unwrap();
    assert_eq!(discover["result"]["supportedVersions"], json!(["2026-07-28"]));

    let progress: Vec<&Value> = received
        .iter()
        .filter(|message| message["method"] == "notifications/progress")
        .collect();
    assert_eq!(progress.len(), 2);

    let call = received.iter().find(|message| message["id"] == "call").unwrap();
    assert_eq!(call["result"]["content"][0]["text"], "All cities imported.");

    let parse_error = received.iter().find(|message| message.get("error").is_some()).unwrap();
    assert_eq!(parse_error["error"]["code"], -32700);

    assert_eq!(received.len(), 5, "{received:?}");
}

#[laravel::test(app = common::create)]
async fn legacy_clients_initialize_over_stdio(_app: Application) {
    let received = exchange(&[json!({
        "jsonrpc": "2.0",
        "id": 0,
        "method": "initialize",
        "params": { "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "x", "version": "1" } },
    })
    .to_string()])
    .await;

    assert_eq!(received[0]["result"]["protocolVersion"], "2025-11-25");
}

#[laravel::test(app = common::create)]
async fn cancelled_requests_get_no_answer(_app: Application) {
    let mut slow = rpc("tools/call", json!({ "name": "slow", "arguments": {} }));
    slow["id"] = json!(42);
    let cancel = json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 42, "reason": "The user stopped waiting." },
    });

    let started = std::time::Instant::now();
    let received = exchange(&[slow.to_string(), cancel.to_string()]).await;

    assert!(received.is_empty(), "{received:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[laravel::test(app = common::create)]
async fn starting_an_unknown_server_fails(app: Application) {
    app.command("mcp:start nope")
        .await
        .assert_failed()
        .assert_error_output_contains("No local MCP server is registered as `nope`. Registered: weather.");
}
