//! perch: a token-lean MCP server for desktop control.

mod backend;
mod fetch;
mod js;
mod linux;
mod mcp;
mod png;
mod tools;
mod tree;
mod upstream;
mod windows;

#[cfg(test)]
mod replay;

use std::process::{ExitCode, Stdio};
use std::sync::{Arc, OnceLock};

use backend::Backend;
use serde_json::Value;

const HELP: &str =
    "perch: token-lean MCP server for desktop control, spoken over stdio by an MCP client.

Usage:
  perch                          serve MCP on stdio
  perch fetch                    download the desktop program now, instead of on the first tool call
  perch setup-window-targeting   GNOME: install the Shell extension that lists and focuses windows

perch drives computer-use-linux (Linux) or open-computer-use (Windows). It downloads one
checked version of it on first use, into PERCH_HOME (default: ~/.local/share/perch,
on Windows %LOCALAPPDATA%\\perch).

Options:
  --version   print the version
  --help      print this help

https://github.com/RedFoxxo/perch";

// One thread: perch waits on stdio and on the desktop program.
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        None => serve().await,
        Some("fetch") => fetch().await,
        Some("setup-window-targeting") => setup("setup-window-targeting").await,
        Some("--version" | "-V") => {
            println!("perch {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help" | "-h") => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!(
                "perch: unknown command \"{other}\". Usage: perch (MCP server on stdio) | perch fetch | perch setup-window-targeting | perch --help"
            );
            ExitCode::FAILURE
        }
    }
}

/// ring builds for every release target with only a C compiler. rustls marks it deprecated for
/// lacking post-quantum key exchange, which downloads checked against a SHA-256 written in
/// perch do not depend on.
#[allow(deprecated)]
fn install_tls() {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("no other TLS provider is installed");
}

async fn serve() -> ExitCode {
    install_tls();
    // The desktop program starts on the first tool call, and shows the client's name on screen.
    let client_name = Arc::new(OnceLock::new());
    let backend: Arc<dyn Backend> = if cfg!(target_os = "linux") {
        Arc::new(linux::Linux::new(client_name.clone()))
    } else if cfg!(windows) {
        let runtime = windows::OpenComputerUse::new(|| Box::pin(fetch::open_computer_use()));
        Arc::new(windows::Windows::new(Arc::new(runtime)))
    } else {
        Arc::new(backend::Unsupported(std::env::consts::OS))
    };
    eprintln!("perch: ready on stdio");
    mcp::serve(Arc::new(tools::Ctx { backend }), client_name).await;
    ExitCode::SUCCESS
}

/// `perch fetch`: installers run it, so the first tool call does not wait for a download.
async fn fetch() -> ExitCode {
    install_tls();
    let fetched = if cfg!(target_os = "linux") {
        fetch::computer_use_linux().await.map(|p| p.main)
    } else if cfg!(windows) {
        fetch::open_computer_use().await
    } else {
        Err(format!(
            "desktop control on {} is not available yet.",
            std::env::consts::OS
        ))
    };
    match fetched {
        Ok(program) => {
            println!("{}", program.display());
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("perch: {why}");
            ExitCode::FAILURE
        }
    }
}

/// Desktop setup that needs computer-use-linux's own command line, run with the version
/// perch uses, so setup never pins a second copy.
async fn setup(command: &str) -> ExitCode {
    if !cfg!(target_os = "linux") {
        eprintln!("perch: {command} is for Linux desktops.");
        return ExitCode::FAILURE;
    }
    install_tls();
    let output = match linux::program().await {
        Ok(mut program) => program
            .arg(command)
            .stdout(Stdio::piped())
            .output()
            .await
            .map_err(|e| e.to_string()),
        Err(why) => Err(why),
    };
    let output = match output {
        Ok(output) => output,
        Err(why) => {
            eprintln!("perch: {why}");
            return ExitCode::FAILURE;
        }
    };
    // computer-use-linux prints a JSON report and exits 0 even when the setup failed; its
    // enable_command says whether the extension got enabled.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report: Option<Value> = serde_json::from_str(&stdout).ok();
    let read = report.as_ref().and_then(|r| {
        Some((
            r.get("message")?.as_str()?,
            r.pointer("/enable_command/ok")?.as_bool()?,
        ))
    });
    match read {
        Some((message, enabled)) => {
            println!("{message}");
            if enabled {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        None => {
            print!("{stdout}");
            if output.status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
