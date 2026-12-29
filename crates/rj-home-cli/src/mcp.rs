use std::io::{self, Write};

use anyhow::Result;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::client::ApiClient;

/// Run stdio JSON-RPC 2.0 MCP server delegating to the running `rj-home-server` HTTP `/mcp` endpoint.
/// Strictly reserves stdout for JSON-RPC frames; diagnostics go to stderr.
pub async fn run_stdio_mcp(client: &ApiClient) -> Result<()> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = io::stdout();
    let mcp_url = format!("{}/mcp", client.base_url());

    loop {
        let next_line = tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            res = lines.next_line() => res?,
        };
        let Some(line) = next_line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                });
                writeln!(stdout, "{err_resp}")?;
                stdout.flush()?;
                continue;
            }
        };

        let resp = client
            .http()
            .post(&mcp_url)
            .header("x-request-id", client.run_id())
            .json(&req)
            .send()
            .await;

        let out = match resp {
            Ok(r) => r.json::<Value>().await.unwrap_or_else(|e| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req.get("id").cloned().unwrap_or(Value::Null),
                    "error": { "code": -32603, "message": format!("invalid MCP server JSON: {e}") }
                })
            }),
            Err(e) => json!({
                "jsonrpc": "2.0",
                "id": req.get("id").cloned().unwrap_or(Value::Null),
                "error": { "code": -32603, "message": format!("rj-home-server unreachable: {e}") }
            }),
        };

        writeln!(stdout, "{out}")?;
        stdout.flush()?;
    }

    Ok(())
}
