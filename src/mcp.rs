//! MCP over stdio, served by the shared `den` crate: protocol eras, `initialize` and
//! `server/discover`, cancellation and panic safety are den's. Here: perch's tool list, and one
//! tool call at a time, since calls share one desktop, one tree snapshot and one pointer.

use std::sync::Arc;

use den::{Call, Handler, OnClose, Reply, Server};
use tokio::sync::Mutex;

use crate::tools::{self, Ctx, Session};

/// The tools' context and the session their calls share.
struct Perch {
    ctx: Arc<Ctx>,
    session: Mutex<Session>,
}

impl Handler for Perch {
    async fn call(self: Arc<Self>, call: Call) -> Reply {
        let mut session = self.session.lock().await;
        tools::call(&self.ctx, &mut session, &call.name, &call.arguments)
            .await
            .to_json()
            .into()
    }
}

/// perch's server. Calls still running when stdin closes are dropped, and with them the
/// desktop program. `client_name()` receives the name the client gives itself.
pub fn server() -> Server {
    Server::new("perch", env!("CARGO_PKG_VERSION"), tools::list()).on_close(OnClose::Stop)
}

/// Serves on stdin and stdout until stdin closes.
pub async fn serve(server: Server, ctx: Arc<Ctx>) {
    server.serve(handler(ctx)).await;
}

fn handler(ctx: Arc<Ctx>) -> Arc<Perch> {
    Arc::new(Perch {
        ctx,
        session: Mutex::new(Session::default()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Unsupported;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    async fn serve_on(
        input: impl tokio::io::AsyncRead + Unpin,
        output: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
        ctx: Arc<Ctx>,
    ) {
        server().serve_on(input, output, handler(ctx)).await;
    }

    /// The tool list den sends is perch's, under perch's name.
    #[tokio::test]
    async fn lists_perchs_five_tools() {
        let requests = format!(
            "{}\n{}\n",
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","clientInfo":{"name":"pipe","version":"0"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        );
        let (output, written) = tokio::io::duplex(1 << 20);
        let ctx = Arc::new(Ctx {
            backend: Arc::new(Unsupported("test")),
        });
        serve_on(requests.as_bytes(), output, ctx).await;
        let mut lines = BufReader::new(written).lines();
        let init: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "perch");
        let list: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 5);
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
        let server = tokio::spawn(serve_on(input, output, ctx));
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
        let served = tokio::spawn(serve_on(stdin, output, ctx));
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
