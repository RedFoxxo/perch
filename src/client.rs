//! A minimal MCP client over stdio, for the desktop programs that are MCP servers of their
//! own (computer-use-linux, open-computer-use's macOS app): perch starts one, says hello, and
//! sends it tool calls one at a time.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

pub const CLOSED: &str = "MCP error -32000: Connection closed";
/// A desktop action can wait on the user's desktop; starting up cannot.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// Starts `command` as an MCP server on stdio and initializes it; `program` names it in errors.
/// Its stderr explains what it could not do; it ends up in the client's log.
pub async fn start(mut command: Command, program: &str) -> Result<Client, String> {
    command
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command
        .spawn()
        .map_err(|e| format!("could not start {program}: {e}"))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut client = Client {
        _child: child,
        stdin,
        lines,
        next_id: 0,
    };
    let hello = json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": { "name": "perch", "version": env!("CARGO_PKG_VERSION") },
    });
    client.request("initialize", hello, START_TIMEOUT).await?;
    client
        .send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await?;
    Ok(client)
}

/// Calls one tool; the raw MCP result, or what an MCP client reports.
pub async fn call_tool(client: &mut Client, tool: &str, args: Value) -> Result<Value, String> {
    client
        .request(
            "tools/call",
            json!({ "name": tool, "arguments": args }),
            CALL_TIMEOUT,
        )
        .await
}

pub struct Client {
    // Killed when dropped, so it never outlives perch or a failed start.
    _child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Client {
    async fn send(&mut self, message: Value) -> Result<(), String> {
        let line = format!("{message}\n");
        let sent = async {
            self.stdin.write_all(line.as_bytes()).await?;
            self.stdin.flush().await
        };
        sent.await.map_err(|_| CLOSED.to_string())
    }

    /// Sends a request and reads until its answer; `Err` carries what an MCP client reports.
    pub async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        let answer = async {
            loop {
                let line = self.lines.next_line().await.ok().flatten().ok_or(CLOSED)?;
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if message.get("method").is_some() {
                    // perch offers the server nothing: its requests get an error, its notifications no answer.
                    if let Some(theirs) = message.get("id") {
                        let refusal = json!({ "jsonrpc": "2.0", "id": theirs, "error": { "code": -32601, "message": "Method not found" } });
                        self.send(refusal).await?;
                    }
                    continue;
                }
                // An answer to an earlier request that timed out is skipped.
                if message.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                if let Some(error) = message.get("error") {
                    let code = error.get("code").and_then(Value::as_i64).unwrap_or(-32603);
                    let text = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("Internal error");
                    return Err(format!("MCP error {code}: {text}"));
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        };
        match tokio::time::timeout(timeout, answer).await {
            Ok(answer) => answer,
            Err(_) => {
                let cancel = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": id, "reason": "Request timed out" } });
                let _ = self.send(cancel).await;
                Err("MCP error -32001: Request timed out".into())
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::backend::parse_result;

    /// A stand-in server in shell: answers `initialize`, one `tools/call`, then exits.
    async fn client(script: &str) -> Client {
        let mut child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Client {
            _child: child,
            stdin,
            lines,
            next_id: 0,
        }
    }

    #[tokio::test]
    async fn matches_answers_by_id_past_notifications_and_server_requests() {
        let script = r#"read line
echo '{"jsonrpc":"2.0","method":"notifications/message","params":{}}'
echo 'not json'
echo '{"jsonrpc":"2.0","id":99,"method":"roots/list"}'
read refusal
echo '{"jsonrpc":"2.0","id":7,"result":{"late":true}}'
echo '{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"{\"ok\":true}"}]}}'
read line
echo '{"jsonrpc":"2.0","id":2,"error":{"code":-32602,"message":"Unknown tool"}}'
read line"#;
        let mut c = client(script).await;
        let first = c
            .request("tools/call", json!({}), Duration::from_secs(10))
            .await
            .unwrap();
        assert!(parse_result(&first).ok);
        let second = c
            .request("tools/call", json!({}), Duration::from_secs(10))
            .await;
        assert_eq!(second.unwrap_err(), "MCP error -32602: Unknown tool");
        let third = c
            .request("tools/call", json!({}), Duration::from_secs(10))
            .await;
        assert_eq!(third.unwrap_err(), CLOSED);
    }

    #[tokio::test]
    async fn gives_up_on_a_server_that_does_not_answer() {
        let mut c = client("read line; sleep 30").await;
        let answer = c
            .request("tools/call", json!({}), Duration::from_millis(50))
            .await;
        assert_eq!(answer.unwrap_err(), "MCP error -32001: Request timed out");
    }
}
