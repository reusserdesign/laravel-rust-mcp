//! The stdio transport: newline-delimited JSON-RPC over a process's standard streams.

use std::collections::HashMap;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::Server;
use crate::dispatch::Call;
use crate::protocol::{RpcError, code};

/// Serve `server` over a reader and writer until the reader ends: one JSON-RPC message per line
/// in, one per line out. Requests run concurrently, and `notifications/cancelled` stops one.
///
/// `mcp:start` serves a local server over stdin and stdout with this; tests and custom
/// transports may pass any stream, such as one half of `tokio::io::duplex`. Call it inside the
/// application's context, as commands and `#[laravel::test]` bodies run.
///
/// # Errors
///
/// Fails when reading or writing the streams fails.
pub async fn serve_stdio<R, W>(server: Server, reader: R, writer: W) -> laravel::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (output, mut outgoing) = mpsc::unbounded_channel::<Value>();

    let writing: JoinHandle<std::io::Result<()>> = tokio::spawn(async move {
        let mut writer = writer;
        while let Some(message) = outgoing.recv().await {
            let mut line = serde_json::to_vec(&message).unwrap_or_default();
            line.push(b'\n');
            writer.write_all(&line).await?;
            writer.flush().await?;
        }
        Ok(())
    });

    let mut lines = BufReader::new(reader).lines();
    let mut running: HashMap<String, JoinHandle<()>> = HashMap::new();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        running.retain(|_, task| !task.is_finished());

        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(_) => {
                let _ = output.send(
                    RpcError::new(
                        code::PARSE_ERROR,
                        "Parse error: Invalid JSON was received by the server.",
                    )
                    .into_message(None),
                );
                continue;
            }
        };

        if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled") {
            if let Some(id) = message.pointer("/params/requestId")
                && let Some(task) = running.remove(&id.to_string())
            {
                task.abort();
            }
            continue;
        }

        let key = message.get("id").map(Value::to_string);
        let server = server.clone();
        let output = output.clone();
        let task = laravel::task::spawn(async move {
            let call = Call {
                notifier: Some(output.clone()),
                ..Call::default()
            };
            if let Some(response) = server.handle_value(message, call).await {
                let _ = output.send(response);
            }
        });

        if let Some(key) = key {
            running.insert(key, task);
        }
    }

    for (_, task) in running {
        let _ = task.await;
    }
    drop(output);

    writing.await??;
    Ok(())
}
