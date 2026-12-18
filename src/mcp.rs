//! MCP over stdio: one JSON-RPC message per line. perch only serves tools, so it answers
//! `initialize`, `server/discover`, `ping`, `tools/list` and `tools/call`. A
//! `notifications/cancelled` for a running call stops it, and that call gets no answer.
//!
//! Both eras of the protocol are served. A client of 2025-11-25 or earlier opens with
//! `initialize`; a client of 2026-07-28 or later sends no handshake and names its version in
//! each request's `_meta`, and gets `resultType`, the server's identity and cache hints back.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::tools::{self, Ctx, Session};

const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = [
    LATEST_PROTOCOL_VERSION,
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
    "2024-10-07",
];
/// Revisions without the `initialize` handshake: each request names its version in `_meta`.
const STATELESS_PROTOCOL_VERSIONS: [&str; 1] = ["2026-07-28"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;
/// How long a stateless client may keep the tool list: it never changes while perch runs.
const LIST_TTL_MS: u64 = 3_600_000;

fn reply(id: Value, result: Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

fn error(id: Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn server_info() -> Value {
    json!({ "name": "perch", "version": env!("CARGO_PKG_VERSION") })
}

/// Every version served: the stateless ones first, then those that open with `initialize`.
fn all_versions() -> Vec<&'static str> {
    STATELESS_PROTOCOL_VERSIONS
        .iter()
        .chain(SUPPORTED_PROTOCOL_VERSIONS.iter())
        .copied()
        .collect()
}

/// The protocol version a request names in its `_meta` (2026-07-28 and later), if any.
fn requested_version(params: &Value) -> Option<&str> {
    params.get("_meta")?.get(VERSION_KEY)?.as_str()
}

/// A result as a stateless request gets it: marked complete and naming the server.
fn stateless(mut result: Value) -> Value {
    result["resultType"] = json!("complete");
    if !result["_meta"].is_object() {
        result["_meta"] = json!({});
    }
    result["_meta"][SERVER_INFO_KEY] = server_info();
    result
}

/// A result that may be cached: a stateless client keeps it for [`LIST_TTL_MS`].
fn cacheable(mut result: Value) -> Value {
    result["ttlMs"] = json!(LIST_TTL_MS);
    result["cacheScope"] = json!("private");
    stateless(result)
}

/// Serves until stdin closes. `client_name` receives the name the client gives itself.
pub async fn serve(ctx: Arc<Ctx>, client_name: Arc<OnceLock<String>>) {
    serve_on(tokio::io::stdin(), tokio::io::stdout(), ctx, client_name).await;
}

async fn serve_on(
    input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin + Send + 'static,
    ctx: Arc<Ctx>,
    client_name: Arc<OnceLock<String>>,
) {
    // The list is built once and says the same on every request.
    let listed = tools::list();
    // One call at a time: they share one desktop, one tree snapshot and one pointer.
    let session = Arc::new(Mutex::new(Session::default()));
    // The tool calls still running, by request id, for `notifications/cancelled`.
    let running: Arc<std::sync::Mutex<HashMap<String, AbortHandle>>> = Arc::default();
    let (out, mut lines_out) = mpsc::unbounded_channel::<String>();
    let (closed, mut stdin_closed) = oneshot::channel::<()>();
    let writer = tokio::spawn(async move {
        let mut open = true;
        loop {
            let line = tokio::select! {
                biased;
                line = lines_out.recv() => line,
                // Answers already queued still go out; calls still running are not waited for.
                _ = &mut stdin_closed, if open => {
                    open = false;
                    lines_out.close();
                    continue;
                }
            };
            let Some(line) = line else { break };
            let written = async {
                output.write_all(line.as_bytes()).await?;
                output.write_all(b"\n").await?;
                output.flush().await
            };
            if written.await.is_err() {
                break;
            }
        }
    });

    let mut lines = BufReader::new(input).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            let _ = out.send(error(Value::Null, -32700, "Parse error"));
            continue;
        };
        if message.get("method").and_then(Value::as_str) == Some("notifications/cancelled")
            && let Some(asked) = message.pointer("/params/requestId")
        {
            // Dropping the call's future stops it at its next await: no further step is sent.
            if let Some(call) = running.lock().unwrap().remove(&asked.to_string()) {
                call.abort();
            }
            continue;
        }
        // Notifications (no id) and the client's answers (no method) need nothing back.
        let (Some(method), Some(id)) = (
            message.get("method").and_then(Value::as_str),
            message.get("id").cloned(),
        ) else {
            continue;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        // A version in `_meta` makes the request stateless (2026-07-28); none keeps the old era.
        let modern = match requested_version(&params) {
            Some(asked) if STATELESS_PROTOCOL_VERSIONS.contains(&asked) => true,
            // An older version named in `_meta` is served as that era: no handshake needed.
            Some(asked) if SUPPORTED_PROTOCOL_VERSIONS.contains(&asked) => false,
            Some(asked) if method != "initialize" => {
                let refused = json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": UNSUPPORTED_PROTOCOL_VERSION,
                    "message": "Unsupported protocol version",
                    "data": { "supported": all_versions(), "requested": asked },
                } });
                let _ = out.send(refused.to_string());
                continue;
            }
            _ => false,
        };
        if let Some(name) = params
            .pointer("/_meta/io.modelcontextprotocol~1clientInfo/name")
            .and_then(Value::as_str)
        {
            let _ = client_name.set(name.to_string());
        }
        match method {
            "server/discover" => {
                let result = json!({
                    "supportedVersions": all_versions(),
                    "capabilities": { "tools": {} },
                });
                let _ = out.send(reply(id, cacheable(result)));
            }
            "initialize" => {
                if let Some(name) = params.pointer("/clientInfo/name").and_then(Value::as_str) {
                    let _ = client_name.set(name.to_string());
                }
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&asked) {
                    asked
                } else {
                    LATEST_PROTOCOL_VERSION
                };
                let result = json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": server_info(),
                });
                let _ = out.send(reply(id, result));
            }
            // Gone in 2026-07-28, still answered: legacy clients need it.
            "ping" => {
                let _ = out.send(reply(id, json!({})));
            }
            "tools/list" => {
                let result = if modern {
                    cacheable(listed.clone())
                } else {
                    listed.clone()
                };
                let _ = out.send(reply(id, result));
            }
            "tools/call" => {
                let Some(name) = params
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                else {
                    let _ = out.send(error(
                        id,
                        -32602,
                        "Invalid params: tools/call needs a tool name",
                    ));
                    continue;
                };
                let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                let (ctx, session, out) = (ctx.clone(), session.clone(), out.clone());
                // A panic in one tool answers that call with an error instead of leaving it unanswered.
                let run = tokio::spawn(async move {
                    let mut session = session.lock().await;
                    tools::call(&ctx, &mut session, &name, &args).await
                });
                let call_key = id.to_string();
                running
                    .lock()
                    .unwrap()
                    .insert(call_key.clone(), run.abort_handle());
                let running = running.clone();
                tokio::spawn(async move {
                    let result = run.await;
                    running.lock().unwrap().remove(&call_key);
                    let result = match result {
                        Ok(result) => result,
                        // Cancelled by the client: the spec wants no answer.
                        Err(e) if e.is_cancelled() => return,
                        Err(_) => tools::failure("perch: internal error"),
                    };
                    let result = if modern {
                        stateless(result.to_json())
                    } else {
                        result.to_json()
                    };
                    let _ = out.send(reply(id, result));
                });
            }
            _ => {
                let _ = out.send(error(id, -32601, "Method not found"));
            }
        }
    }
    // The client is gone: calls still running are dropped, and with them the desktop program.
    let _ = closed.send(());
    let _ = writer.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Unsupported;
    use tokio::io::AsyncReadExt;

    /// A client that writes its requests and closes at once (a pipe, a script) still gets its answers.
    #[tokio::test]
    async fn answers_what_was_asked_before_stdin_closed() {
        let requests = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"pipe","version":"0"}}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
        );
        let (output, mut written) = tokio::io::duplex(64 * 1024);
        let name = Arc::new(OnceLock::new());
        let ctx = Arc::new(Ctx {
            backend: Arc::new(Unsupported("test")),
        });
        serve_on(requests.as_bytes(), output, ctx, name.clone()).await;
        // Already written when `serve_on` returns, since the program exits right after it:
        // one poll, without letting any other task run, must find everything.
        let mut answers = String::new();
        let mut read = std::pin::pin!(written.read_to_string(&mut answers));
        let polled =
            std::future::poll_fn(|cx| std::task::Poll::Ready(read.as_mut().poll(cx))).await;
        assert!(
            polled.is_ready(),
            "answers were still queued when serve_on returned"
        );
        let answers: Vec<Value> = answers
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(answers.len(), 2);
        assert_eq!(answers[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(answers[1]["result"]["tools"].as_array().unwrap().len(), 5);
        assert_eq!(name.get().map(String::as_str), Some("pipe"));
    }

    async fn exchange(requests: &[Value]) -> (Vec<Value>, Option<String>) {
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let (output, mut written) = tokio::io::duplex(1 << 20);
        let name = Arc::new(OnceLock::new());
        let ctx = Arc::new(Ctx {
            backend: Arc::new(Unsupported("test")),
        });
        serve_on(input.as_bytes(), output, ctx, name.clone()).await;
        let mut text = String::new();
        written.read_to_string(&mut text).await.unwrap();
        let mut answers: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        answers.sort_by_key(|a| a["id"].as_u64());
        (answers, name.get().cloned())
    }

    fn meta(version: &str) -> Value {
        json!({ "_meta": {
            VERSION_KEY: version,
            "io.modelcontextprotocol/clientCapabilities": {},
            "io.modelcontextprotocol/clientInfo": { "name": "modern", "version": "0" },
        } })
    }

    #[tokio::test]
    async fn a_stateless_client_discovers_and_lists_without_a_handshake() {
        let (answers, name) = exchange(&[
            json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":meta("2026-07-28")}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":meta("2026-07-28")}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list","params":meta("1900-01-01")}),
        ])
        .await;
        let discovered = &answers[0]["result"];
        assert_eq!(discovered["supportedVersions"], json!(all_versions()));
        assert_eq!(discovered["supportedVersions"][0], "2026-07-28");
        assert_eq!(discovered["capabilities"], json!({ "tools": {} }));
        assert_eq!(discovered["resultType"], "complete");
        assert_eq!(discovered["_meta"][SERVER_INFO_KEY]["name"], "perch");
        let listed = &answers[1]["result"];
        assert!(listed["tools"].is_array());
        assert_eq!(listed["ttlMs"], LIST_TTL_MS);
        assert_eq!(listed["cacheScope"], "private");
        let refused = &answers[2]["error"];
        assert_eq!(refused["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert_eq!(refused["data"]["requested"], "1900-01-01");
        assert_eq!(name.as_deref(), Some("modern"));
    }

    #[tokio::test]
    async fn an_older_version_in_meta_is_served_as_that_era() {
        let answers = exchange(&[
            json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{VERSION_KEY:"2025-11-25"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
        ])
        .await;
        let (answers, _) = answers;
        assert!(answers[0]["result"]["tools"].is_array());
        assert!(answers[0]["result"].get("resultType").is_none());
        assert_eq!(answers[1]["result"], json!({}));
    }

    /// Answers `list_windows` with one window and records every call it gets.
    struct Recorder {
        calls: std::sync::Mutex<Vec<String>>,
        listed: tokio::sync::Notify,
    }

    impl crate::backend::Backend for Recorder {
        fn call<'a>(
            &'a self,
            tool: &'a str,
            _args: Value,
        ) -> crate::backend::BoxFuture<'a, Result<crate::backend::BackendResult, String>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(tool.to_string());
                if tool == "list_windows" {
                    self.listed.notify_one();
                }
                Ok(crate::backend::parse_result(&json!({ "content": [{
                    "type": "text",
                    "text": json!({ "windows": [{ "window_id": 7, "app_id": "app", "pid": 1 }] }).to_string(),
                }] })))
            })
        }
    }

    #[tokio::test]
    async fn a_cancelled_act_window_stops_between_steps_and_gets_no_answer() {
        let recorder = Arc::new(Recorder {
            calls: Default::default(),
            listed: Default::default(),
        });
        let ctx = Arc::new(Ctx {
            backend: recorder.clone(),
        });
        let (client_out, input) = tokio::io::duplex(1 << 16);
        let (output, client_in) = tokio::io::duplex(1 << 16);
        let server = tokio::spawn(serve_on(input, output, ctx, Arc::new(OnceLock::new())));
        let (mut client_out, mut answers) = (client_out, BufReader::new(client_in).lines());
        let mut send = async |message: Value| {
            client_out
                .write_all(format!("{message}\n").as_bytes())
                .await
                .unwrap();
        };
        send(json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"act_window","arguments":{
            "window": 7, "steps": [{ "wait": 500 }, { "focus": true }], "then": "none" }}})).await;
        recorder.listed.notified().await;
        send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}}))
            .await;
        // The wait would have ended by now; the step after it must not be sent.
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        send(json!({"jsonrpc":"2.0","id":6,"method":"ping"})).await;
        let answer: Value =
            serde_json::from_str(&answers.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(answer["id"], 6, "the cancelled call was answered: {answer}");
        assert_eq!(*recorder.calls.lock().unwrap(), ["list_windows"]);
        drop(client_out);
        server.await.unwrap();
    }

    struct Panics;

    impl crate::backend::Backend for Panics {
        fn call<'a>(
            &'a self,
            _tool: &'a str,
            _args: Value,
        ) -> crate::backend::BoxFuture<'a, Result<crate::backend::BackendResult, String>> {
            panic!("boom");
        }
    }

    #[tokio::test]
    async fn a_tool_that_panics_answers_that_call_with_an_error_and_the_next_call_still_works() {
        let input = [
            json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_windows"}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_windows"}}),
        ]
        .map(|m| format!("{m}\n"))
        .concat();
        let (mut client_out, stdin) = tokio::io::duplex(1 << 16);
        let (output, written) = tokio::io::duplex(1 << 20);
        let ctx = Arc::new(Ctx {
            backend: Arc::new(Panics),
        });
        let served = tokio::spawn(serve_on(stdin, output, ctx, Arc::new(OnceLock::new())));
        client_out.write_all(input.as_bytes()).await.unwrap();
        let mut answers = BufReader::new(written).lines();
        for id in [1, 2] {
            let line = answers.next_line().await.unwrap().unwrap();
            let answer: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(answer["id"], id);
            assert_eq!(answer["result"]["isError"], true);
            assert_eq!(
                answer["result"]["content"][0]["text"],
                "perch: internal error"
            );
        }
        drop(client_out);
        served.await.unwrap();
    }
}
