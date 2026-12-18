//! perch: a token-lean MCP server for desktop control.

mod backend;
mod client;
mod doctor;
mod fetch;
mod js;
mod linux;
mod macos;
mod mcp;
mod png;
mod tools;
mod tree;
mod upstream;
mod windows;

#[cfg(test)]
mod replay;

use std::process::{ExitCode, Stdio};
use std::sync::Arc;

use backend::Backend;
use serde_json::Value;

const HELP: &str =
    "perch: token-lean MCP server for desktop control, spoken over stdio by an MCP client.

Usage:
  perch                          serve MCP on stdio
  perch fetch                    download the desktop program now, instead of on the first tool call
  perch setup-window-targeting   GNOME: install the Shell extension that lists and focuses windows
  perch doctor [--json]          Linux, macOS: list what the desktop still needs, and how each item gets fixed
  perch fix <id>                 fix one problem doctor listed; may ask for your password (Linux)
  perch fix --all [--optional]   fix every problem perch can; --optional adds the optional ones (OCR)
  perch fix --undo               turn accessibility and the GNOME extension back off, remove /dev/uinput access

perch drives computer-use-linux (Linux) or open-computer-use (Windows, macOS). It downloads
one checked version of it on first use, into PERCH_HOME (default: ~/.local/share/perch,
on Windows %LOCALAPPDATA%\\perch).

Options:
  --version   print the version
  --help      print this help

https://github.com/RedFoxxo/perch";

// One thread: perch waits on stdio and on the desktop program.
#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => serve().await,
        Some("fetch") => fetch().await,
        Some("setup-window-targeting") => {
            if setup("setup-window-targeting").await {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Some("doctor") => doctor::doctor(&args[1..]).await,
        Some("fix") => doctor::fix(&args[1..]).await,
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
                "perch: unknown command \"{other}\". Usage: perch (MCP server on stdio) | perch fetch | perch setup-window-targeting | perch doctor | perch fix <id> | perch --help"
            );
            ExitCode::FAILURE
        }
    }
}

/// aws-lc-rs as rustls's provider: its first key exchange is the post-quantum X25519MLKEM768.
pub(crate) fn install_tls() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .expect("no other TLS provider is installed");
    });
}

async fn serve() -> ExitCode {
    install_tls();
    // The desktop program starts on the first tool call, and shows the client's name on screen.
    let server = mcp::server();
    let client_name = server.client_name();
    let backend: Arc<dyn Backend> = if cfg!(target_os = "linux") {
        Arc::new(linux::Linux::new(client_name.clone()))
    } else if cfg!(windows) {
        let runtime = windows::OpenComputerUse::new(|| Box::pin(fetch::open_computer_use()));
        Arc::new(windows::Windows::new(Arc::new(runtime)))
    } else if cfg!(target_os = "macos") {
        let runtime = macos::OpenComputerUseApp::new(|| Box::pin(fetch::open_computer_use_app()));
        Arc::new(macos::Mac::new(Arc::new(runtime)))
    } else {
        Arc::new(backend::Unsupported(std::env::consts::OS))
    };
    eprintln!("perch: ready on stdio");
    mcp::serve(server, Arc::new(tools::Ctx { backend })).await;
    ExitCode::SUCCESS
}

/// `perch fetch`: installers run it, so the first tool call does not wait for a download.
async fn fetch() -> ExitCode {
    install_tls();
    let fetched = if cfg!(target_os = "linux") {
        fetch::computer_use_linux().await.map(|p| p.main)
    } else if cfg!(windows) {
        fetch::open_computer_use().await
    } else if cfg!(target_os = "macos") {
        fetch::open_computer_use_app().await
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
/// perch uses, so setup never pins a second copy. Says what happened; true when it worked.
async fn setup(command: &str) -> bool {
    if !cfg!(target_os = "linux") {
        eprintln!("perch: {command} is for Linux desktops.");
        return false;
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
            return false;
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
            enabled
        }
        None => {
            print!("{stdout}");
            output.status.success()
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tls_provider_prefers_post_quantum_key_exchange() {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        assert_eq!(
            provider.kx_groups[0].name(),
            rustls::NamedGroup::X25519MLKEM768
        );
    }
}
