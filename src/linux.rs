//! Linux runs computer-use-linux as an MCP server of its own: perch is its client,
//! starts it on the first tool call and starts it again after it exits.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::backend::{Backend, BackendResult, BoxFuture, parse_result};
use crate::client::{self, CLOSED, Client};
use crate::fetch;

/// computer-use-linux and the environment it starts with. `COMPUTER_USE_LINUX_BIN` names
/// another copy of the program; otherwise perch's own is used, downloaded on first use.
pub async fn program() -> Result<Command, String> {
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let mut command = match std::env::var_os("COMPUTER_USE_LINUX_BIN").filter(|v| !v.is_empty()) {
        Some(path) => {
            let path = PathBuf::from(path);
            if !path.exists() {
                return Err(format!(
                    "computer-use-linux was not found at {} (COMPUTER_USE_LINUX_BIN).",
                    path.display()
                ));
            }
            Command::new(path)
        }
        None => {
            let programs = fetch::computer_use_linux().await?;
            let mut command = Command::new(programs.main);
            for (name, helper) in [
                ("COMPUTER_USE_LINUX_COSMIC_HELPER", programs.cosmic_helper),
                ("COMPUTER_USE_LINUX_INDICATOR_BIN", programs.indicator),
            ] {
                if !set(name) && helper.exists() {
                    command.env(name, helper);
                }
            }
            command
        }
    };
    // Background keys and window captures on Hyprland: on unless the user set 0.
    if !set("COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND") {
        command.env("COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND", "1");
    }
    Ok(command)
}

pub struct Linux {
    client: Mutex<Option<Client>>,
    /// The MCP client's name, which computer-use-linux shows on screen while it acts.
    agent_name: Arc<OnceLock<String>>,
}

impl Linux {
    pub fn new(agent_name: Arc<OnceLock<String>>) -> Self {
        Linux {
            client: Mutex::new(None),
            agent_name,
        }
    }

    async fn start(&self) -> Result<Client, String> {
        let mut command = program().await?;
        if let Some(name) = self.agent_name.get().filter(|n| !n.is_empty()) {
            if std::env::var_os("COMPUTER_USE_LINUX_AGENT_NAME").is_none_or(|v| v.is_empty()) {
                command.env("COMPUTER_USE_LINUX_AGENT_NAME", name);
            }
        }
        client::start(command, "computer-use-linux").await
    }
}

impl Backend for Linux {
    fn call<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<BackendResult, String>> {
        Box::pin(async move {
            let mut slot = self.client.lock().await;
            let client = match slot.as_mut() {
                Some(client) => client,
                None => slot.insert(self.start().await?),
            };
            let answer = client::call_tool(client, tool, args).await;
            if matches!(&answer, Err(why) if why == CLOSED) {
                // It exited: the next call starts it again.
                *slot = None;
            }
            Ok(parse_result(&answer?))
        })
    }
}
