//! `perch doctor` and `perch fix`: what a Linux desktop or a Mac still needs before the tools
//! work, and the repair of each item. `needs` is the list (pure, from a `Probe`); `route` says how
//! a repair gets administrator rights here. When nothing is missing, doctor asks the desktop
//! program the same question `read_status` does, so the two never disagree.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};

use crate::tools::read;
use crate::upstream::Doctor;
use crate::{fetch, linux, macos};

/// Every id doctor can report, for `perch fix` to tell a typo from a problem that is gone.
const IDS: [&str; 13] = [
    "accessibility",
    "gsettings",
    "gnome-extension",
    "gnome-extension-login",
    "packages",
    "grim-version",
    "uinput",
    "tesseract",
    "blocked",
    "desktop-program",
    "macos-app",
    "macos-accessibility",
    "macos-screen-recording",
];
/// How long `perch fix` waits for the user to allow Open Computer Use in System Settings.
const ALLOW_WAIT: Duration = Duration::from_secs(180);
const SKIPPED: &str = "no desktop session here; run it from a terminal on your desktop";
const USAGE: &str = "perch: usage: perch fix <id> | perch fix --all [--optional] | perch fix --undo (ids: perch doctor --json)";
const RESTART_APPS: &str = "Restart the apps the AI should use, so they pick up accessibility.";
const RESTART_PERCH: &str =
    "Restart your AI tool, so perch starts Open Computer Use with its new permissions.";
const LOG_OUT: &str = "Log out and back in, so GNOME loads the window extension.";
/// The desktop program answers its doctor in well under a second.
const ASK: Duration = Duration::from_secs(15);

const A11Y_KEY: [&str; 2] = ["org.gnome.desktop.interface", "toolkit-accessibility"];
/// computer-use-linux's GNOME Shell extension: GNOME Wayland only lets it list and focus windows through it.
const GNOME_EXTENSION: &str = "computer-use-linux@avifenesh.dev";
/// The commands a desktop may need, each provided by a package.
const COMMANDS: [&str; 5] = ["xdotool", "wtype", "hyprctl", "grim", "tesseract"];
// Double quotes only, so it fits inside sh -c '…' and a Lua long string as is.
const UINPUT_SCRIPT: &str = r#"set -e; printf "%s\n" "KERNEL==\"uinput\", TAG+=\"uaccess\"" > /etc/udev/rules.d/60-desktop-uinput.rules; printf "uinput\n" > /etc/modules-load.d/uinput.conf; modprobe uinput; udevadm control --reload; udevadm trigger --name-match=uinput"#;
const UNDO_SCRIPT: &str = "rm -f /etc/udev/rules.d/60-desktop-uinput.rules /etc/modules-load.d/uinput.conf; udevadm control --reload; udevadm trigger --name-match=uinput";

/// How a package manager installs, as shown to people and as run without questions.
#[derive(Debug)]
struct Manager {
    name: &'static str,
    shown: &'static str,
    run: &'static [&'static str],
}

const MANAGERS: [Manager; 3] = [
    Manager {
        name: "pacman",
        shown: "sudo pacman -S --needed",
        run: &["pacman", "-S", "--needed", "--noconfirm"],
    },
    Manager {
        name: "apt",
        shown: "sudo apt install",
        run: &["apt-get", "install", "-y"],
    },
    Manager {
        name: "dnf",
        shown: "sudo dnf install",
        run: &["dnf", "install", "-y"],
    },
];

/// The packages that provide `commands` with this package manager.
fn packages_for(commands: &[&'static str], manager: Option<&Manager>) -> Vec<&'static str> {
    let packages = |command: &'static str| -> &'static [&'static str] {
        match (command, manager.map(|m| m.name)) {
            ("hyprctl", _) => &["hyprland"],
            ("tesseract", Some("pacman")) => &["tesseract", "tesseract-data-eng"],
            ("tesseract", Some("apt")) => &["tesseract-ocr"],
            ("tesseract", Some("dnf")) => &["tesseract", "tesseract-langpack-eng"],
            ("xdotool", _) => &["xdotool"],
            ("wtype", _) => &["wtype"],
            ("grim", _) => &["grim"],
            _ => &["tesseract"],
        }
    };
    commands.iter().flat_map(|c| packages(c)).copied().collect()
}

/// The install command for `commands` with this computer's package manager, as text.
fn install_text(commands: &[&'static str], probe: &Probe) -> String {
    let place = if probe.in_container {
        " inside this container"
    } else {
        ""
    };
    let packages = packages_for(commands, probe.package_manager).join(" ");
    match probe.package_manager {
        Some(manager) => format!("run `{} {packages}`{place}", manager.shown),
        None => format!("install {packages}{place} with your package manager"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Session {
    X11,
    Wayland,
}

/// The window extension as GNOME Shell sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
enum GnomeExtension {
    Active,
    /// Installed and enabled, loaded at the next login.
    NeedsLogin,
    Missing,
}

/// What doctor looked up on this computer.
#[derive(Debug, Default)]
struct Probe {
    /// `None` over SSH or in CI.
    session: Option<Session>,
    /// `XDG_CURRENT_DESKTOP`.
    desktop: String,
    in_container: bool,
    package_manager: Option<&'static Manager>,
    /// Those of `COMMANDS` that are on `PATH`.
    found: Vec<&'static str>,
    uinput_writable: bool,
    /// `None` without gsettings.
    accessibility: Option<bool>,
    /// Hyprland background mode is on.
    background: bool,
    /// grim has `-T`, from 1.5.
    grim_captures_windows: bool,
    /// `None` without GNOME Shell.
    gnome_extension: Option<GnomeExtension>,
    sudo_no_password: bool,
    /// sudo can ask for the password: it is installed and stdin is a terminal.
    sudo_terminal: bool,
    /// pkexec can show its dialog: it is installed and there is a display.
    pkexec: bool,
}

struct Ran {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// Runs a command to read what it says.
fn run(program: &str, args: &[&str]) -> Ran {
    match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
    {
        Ok(output) => Ran {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(e) => Ran {
            ok: false,
            stdout: String::new(),
            stderr: format!("could not run {program}: {e}"),
        },
    }
}

/// Runs a command that talks to the user itself. `Err` is empty when the command said why.
fn run_shown(argv: &[&str]) -> Result<(), String> {
    match Command::new(argv[0]).args(&argv[1..]).status() {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(String::new()),
        Err(e) => Err(format!("could not run {}: {e}", argv[0])),
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn on_path(command: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(command).is_file()))
}

/// Calls GNOME Shell's extensions interface; fails when GNOME Shell is not on the session bus.
fn gnome_shell(method: &str, arg: &str) -> Ran {
    let method = format!("org.gnome.Shell.Extensions.{method}");
    run(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell",
            "--object-path",
            "/org/gnome/Shell",
            "--method",
            &method,
            arg,
        ],
    )
}

/// Asks over D-Bus, whose answers are not translated like `gnome-extensions info` is.
fn gnome_extension_state() -> Option<GnomeExtension> {
    let info = gnome_shell("GetExtensionInfo", GNOME_EXTENSION);
    if !info.ok {
        return None;
    }
    // State 1 is ENABLED (ACTIVE in newer GNOME).
    if info.stdout.contains("'state': <1>") || info.stdout.contains("'state': <1.0>") {
        return Some(GnomeExtension::Active);
    }
    let data = var("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".local").join("share")));
    let installed = data.is_some_and(|data| {
        data.join("gnome-shell")
            .join("extensions")
            .join(GNOME_EXTENSION)
            .join("metadata.json")
            .exists()
    });
    let enabled = run(
        "gsettings",
        &["get", "org.gnome.shell", "enabled-extensions"],
    )
    .stdout
    .contains(GNOME_EXTENSION);
    Some(if installed && enabled {
        GnomeExtension::NeedsLogin
    } else {
        GnomeExtension::Missing
    })
}

impl Probe {
    fn read() -> Probe {
        let (wayland, x11) = (var("WAYLAND_DISPLAY"), var("DISPLAY"));
        // Sessions started without a login manager may lack XDG_SESSION_TYPE; the display variables still tell.
        let session = match var("XDG_SESSION_TYPE").as_deref() {
            Some("x11") => Some(Session::X11),
            Some("wayland") => Some(Session::Wayland),
            _ if wayland.is_some() => Some(Session::Wayland),
            _ if x11.is_some() => Some(Session::X11),
            _ => None,
        };
        let a11y = run("gsettings", &[&["get"][..], &A11Y_KEY].concat());
        let grim = run("grim", &["-h"]);
        // Background mode is on unless the user set the variable to something other than 1 (perch defaults it to 1).
        let background =
            var("COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND").is_none_or(|value| value == "1");
        let sudo = on_path("sudo");
        Probe {
            session,
            desktop: var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            in_container: Path::new("/run/.containerenv").exists()
                || Path::new("/.dockerenv").exists(),
            package_manager: MANAGERS.iter().find(|m| on_path(m.name)),
            found: COMMANDS.into_iter().filter(|c| on_path(c)).collect(),
            uinput_writable: std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/uinput")
                .is_ok(),
            accessibility: a11y.ok.then(|| a11y.stdout.trim() == "true"),
            background,
            grim_captures_windows: format!("{} {}", grim.stdout, grim.stderr)
                .split_whitespace()
                .any(|word| word == "-T"),
            gnome_extension: on_path("gdbus").then(gnome_extension_state).flatten(),
            sudo_no_password: sudo && run("sudo", &["-n", "true"]).ok,
            sudo_terminal: sudo && std::io::stdin().is_terminal(),
            pkexec: on_path("pkexec") && (wayland.is_some() || x11.is_some()),
        }
    }

    fn has(&self, command: &str) -> bool {
        self.found.contains(&command)
    }

    fn on(&self, desktop: &str) -> bool {
        self.desktop.to_lowercase().contains(desktop)
    }

    /// Desktops whose RemoteDesktop portal gives computer-use-linux its mouse and keyboard; others need wtype and /dev/uinput.
    fn portal_input(&self) -> bool {
        ["gnome", "kde", "cosmic"].iter().any(|d| self.on(d))
    }
}

/// What `perch fix` does for a need.
#[derive(Debug, Clone, PartialEq)]
enum Action {
    Accessibility,
    /// Installs the packages of these commands.
    Packages(Vec<&'static str>),
    Uinput,
    GnomeExtension,
    /// Downloads open-computer-use's macOS app.
    MacosApp,
    /// Opens System Settings at each macOS permission still off, for the user to drag the
    /// app in, and waits until it is on.
    MacosPermissions,
}

/// One thing the desktop tools still need here.
#[derive(Debug)]
struct Need {
    id: &'static str,
    problem: String,
    /// What the user does by hand.
    manual: Option<String>,
    /// Nice to have: the setup works without it.
    optional: bool,
    /// Done, but waits for the user (log out and back in).
    pending: bool,
    action: Option<Action>,
}

impl Need {
    fn new(id: &'static str, problem: impl Into<String>, manual: impl Into<String>) -> Need {
        Need {
            id,
            problem: problem.into(),
            manual: Some(manual.into()),
            optional: false,
            pending: false,
            action: None,
        }
    }

    fn fixed_by(mut self, action: Action) -> Need {
        self.action = Some(action);
        self
    }

    fn route(&self, probe: &Probe) -> Option<Route> {
        route(self.action.as_ref()?, probe)
    }

    fn by_hand(&self) -> String {
        match &self.manual {
            Some(manual) => format!(" By hand: {manual}."),
            None => String::new(),
        }
    }
}

/// What the desktop tools still need on the computer `probe` describes, in the order doctor
/// shows it; `Err` says why nothing can be checked.
fn needs(probe: &Probe) -> Result<Vec<Need>, &'static str> {
    let Some(session) = probe.session else {
        return Err(SKIPPED);
    };
    let mut needs = Vec::new();
    match probe.accessibility {
        Some(true) => {}
        Some(false) => needs.push(
            Need::new(
                "accessibility",
                "accessibility is off",
                "turn on accessibility (`gsettings set org.gnome.desktop.interface toolkit-accessibility true`), then restart the apps the AI should use",
            )
            .fixed_by(Action::Accessibility),
        ),
        None => needs.push(Need::new(
            "gsettings",
            "gsettings not found, so accessibility cannot be turned on",
            "install gsettings (part of GLib)",
        )),
    }
    if session == Session::Wayland {
        match probe.gnome_extension {
            Some(GnomeExtension::Missing) => needs.push(
                Need::new(
                    "gnome-extension",
                    "the GNOME window extension is not set up, so the AI cannot list or focus windows",
                    "run `perch setup-window-targeting`, then log out and back in",
                )
                .fixed_by(Action::GnomeExtension),
            ),
            Some(GnomeExtension::NeedsLogin) => needs.push(Need {
                pending: true,
                ..Need::new(
                    "gnome-extension-login",
                    "the GNOME window extension is set up but not loaded yet",
                    "log out and back in, so GNOME loads the window extension",
                )
            }),
            Some(GnomeExtension::Active) | None => {}
        }
    }
    let mut missing = Vec::new();
    // Needs that come after the packages, in the order they get fixed.
    let mut after = Vec::new();
    if session == Session::X11 {
        if !probe.has("xdotool") {
            missing.push("xdotool");
        }
    } else if !probe.portal_input() {
        if !probe.has("wtype") {
            missing.push("wtype");
        }
        if probe.on("hyprland") {
            if !probe.has("hyprctl") {
                missing.push("hyprctl");
            }
            // Background mode captures windows with `grim -T`, and fails without it rather than using the portal.
            if probe.background && !probe.has("grim") {
                missing.push("grim");
            } else if probe.background && !probe.grim_captures_windows {
                after.push(Need::new(
                    "grim-version",
                    "grim is older than 1.5, so screenshots of windows in the background fail",
                    "install grim 1.5 or newer, or set COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND=0",
                ));
            }
        }
        if !probe.uinput_writable {
            let place = if probe.in_container {
                " on the host, outside this container"
            } else {
                ""
            };
            after.push(
                Need::new(
                    "uinput",
                    "no access to /dev/uinput, so the AI cannot use the mouse",
                    format!(
                        "give your login access to /dev/uinput{place}: run `sudo sh -c '{UINPUT_SCRIPT}'`"
                    ),
                )
                .fixed_by(Action::Uinput),
            );
        }
    }
    if !missing.is_empty() {
        needs.push(
            Need::new(
                "packages",
                format!("{} not found", missing.join(", ")),
                install_text(&missing, probe),
            )
            .fixed_by(Action::Packages(missing)),
        );
    }
    needs.append(&mut after);
    if !probe.has("tesseract") {
        needs.push(Need {
            optional: true,
            ..Need::new(
                "tesseract",
                "tesseract not found",
                format!(
                    "to read apps that show no buttons, {}",
                    install_text(&["tesseract"], probe)
                ),
            )
            .fixed_by(Action::Packages(vec!["tesseract"]))
        });
    }
    Ok(needs)
}

/// How `perch fix` runs an action.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Route {
    /// As the user: no administrator rights.
    User,
    /// sudo without a password.
    Sudo,
    /// sudo, which asks for the password in the terminal.
    SudoTerminal,
    /// pkexec's system password dialog here.
    Dialog,
    /// The same dialog on the host, started through Hyprland from a container.
    HostDialog,
}

impl Route {
    fn says(self) -> &'static str {
        match self {
            Route::User => "",
            Route::Sudo => " (with sudo, no password needed)",
            Route::SudoTerminal => " (sudo asks for your password in the terminal)",
            Route::Dialog => " (asks for your password in a system dialog)",
            Route::HostDialog => " on the host (asks for your password in a system dialog)",
        }
    }
}

/// How `perch fix` gets what `action` needs, or `None` when only the user can do it.
fn route(action: &Action, probe: &Probe) -> Option<Route> {
    match action {
        Action::Accessibility
        | Action::GnomeExtension
        | Action::MacosApp
        | Action::MacosPermissions => return Some(Route::User),
        Action::Packages(_) if probe.package_manager.is_none() => return None,
        Action::Uinput if probe.in_container => {
            return probe.on("hyprland").then_some(Route::HostDialog);
        }
        Action::Packages(_) | Action::Uinput => {}
    }
    if probe.sudo_no_password {
        Some(Route::Sudo)
    } else if probe.sudo_terminal {
        Some(Route::SudoTerminal)
    } else {
        probe.pkexec.then_some(Route::Dialog)
    }
}

/// What running the fix does, for the user to agree to.
fn say(action: &Action, route: Route, probe: &Probe) -> String {
    let what = match action {
        Action::Accessibility => {
            "turns on accessibility; restart the apps the AI should use afterwards".into()
        }
        Action::GnomeExtension => {
            "installs GNOME's window extension; log out and back in afterwards".into()
        }
        Action::Packages(commands) => format!(
            "installs {} with {}",
            packages_for(commands, probe.package_manager).join(" "),
            probe.package_manager.map_or("", |m| m.name)
        ),
        Action::Uinput => "gives your login access to /dev/uinput".into(),
        Action::MacosApp => {
            "downloads Open Computer Use (9 MB), the app perch drives, and checks it".into()
        }
        Action::MacosPermissions => format!(
            "opens System Settings and shows Open Computer Use in Finder: drag it into the list and turn it on; perch waits up to {} minutes",
            ALLOW_WAIT.as_secs() / 60
        ),
    };
    format!("{what}{}", route.says())
}

/// A blocker `read_status` would show although nothing above is missing, or the reason the
/// desktop program could not be asked.
fn blocker(answer: Result<Doctor, String>) -> Option<Need> {
    let doctor = match answer {
        Ok(doctor) => doctor,
        Err(why) => {
            return Some(Need {
                manual: None,
                ..Need::new(
                    "desktop-program",
                    format!(
                        "the desktop program could not check the desktop: {}",
                        why.trim_end_matches('.')
                    ),
                    "",
                )
            });
        }
    };
    let blockers: Vec<&str> = doctor
        .readiness
        .blockers
        .iter()
        .map(|b| b.trim_end_matches('.'))
        .collect();
    (!blockers.is_empty()).then(|| {
        Need::new(
            "blocked",
            format!("the desktop program reports: {}", blockers.join("; ")),
            doctor
                .setup_hint
                .as_deref()
                .unwrap_or(read::SETUP_HINT)
                .trim_end_matches('.'),
        )
    })
}

/// Asks the desktop program, when it is here already: doctor never downloads.
async fn ask_desktop_program() -> Option<Need> {
    if var("COMPUTER_USE_LINUX_BIN").is_none() && !fetch::has_computer_use_linux() {
        return None;
    }
    let backend = linux::Linux::new(Arc::new(OnceLock::new()));
    let answer = match tokio::time::timeout(ASK, read::doctor(&backend)).await {
        Ok(Ok(Ok(doctor))) => Ok(doctor),
        Ok(Ok(Err(why)) | Err(why)) => Err(why),
        Err(_) => Err(format!("no answer in {} s", ASK.as_secs())),
    };
    blocker(answer)
}

/// Everything doctor reports here, with the probe it came from.
async fn look() -> (Probe, Result<Vec<Need>, &'static str>) {
    if cfg!(target_os = "macos") {
        return (Probe::default(), Ok(macos_needs().await));
    }
    if !cfg!(target_os = "linux") {
        return (Probe::default(), Ok(Vec::new()));
    }
    let probe = Probe::read();
    let mut found = needs(&probe);
    if let Ok(needs) = &mut found {
        // A missing item above already explains what the desktop program would report.
        if needs.iter().all(|n| n.optional) {
            if let Some(blocked) = ask_desktop_program().await {
                needs.insert(0, blocked);
            }
        }
    }
    (probe, found)
}

fn macos_app() -> macos::OpenComputerUseApp {
    macos::OpenComputerUseApp::new(|| Box::pin(fetch::open_computer_use_app()))
}

/// What a Mac still needs: the app perch drives, and its two permissions. Doctor never
/// downloads; with nothing missing it asks the app what `read_status` asks.
async fn macos_needs() -> Vec<Need> {
    if !fetch::has_open_computer_use_app() {
        return vec![
            Need::new(
                "macos-app",
                "Open Computer Use, the app perch drives on macOS, is not downloaded yet",
                "run `perch fetch`",
            )
            .fixed_by(Action::MacosApp),
        ];
    }
    let app = macos_app();
    let permissions = match tokio::time::timeout(ASK, macos::MacRuntime::permissions(&app)).await {
        Ok(Ok(permissions)) => permissions,
        Ok(Err(why)) => return blocker(Err(why)).into_iter().collect(),
        Err(_) => {
            return blocker(Err(format!("no answer in {} s", ASK.as_secs())))
                .into_iter()
                .collect();
        }
    };
    macos_permission_needs(permissions, async {
        let backend = macos::Mac::new(Arc::new(app));
        match tokio::time::timeout(ASK, read::doctor(&backend)).await {
            Ok(Ok(Ok(doctor))) => Ok(doctor),
            Ok(Ok(Err(why)) | Err(why)) => Err(why),
            Err(_) => Err(format!("no answer in {} s", ASK.as_secs())),
        }
    })
    .await
}

/// The permissions Open Computer Use still needs; with both allowed, what `ask` reports.
async fn macos_permission_needs(
    permissions: macos::Permissions,
    ask: impl Future<Output = Result<Doctor, String>>,
) -> Vec<Need> {
    let settings = "System Settings › Privacy & Security";
    let mut needs = Vec::new();
    if !permissions.accessibility {
        needs.push(
            Need::new(
                "macos-accessibility",
                "Open Computer Use is not allowed to use Accessibility, so the AI can neither read nor use windows",
                format!("turn on Open Computer Use in {settings} › Accessibility"),
            )
            .fixed_by(Action::MacosPermissions),
        );
    }
    if !permissions.screen_recording {
        needs.push(
            Need::new(
                "macos-screen-recording",
                "Open Computer Use is not allowed to record the screen, so the AI gets no screenshots",
                format!("turn on Open Computer Use in {settings} › Screen & System Audio Recording"),
            )
            .fixed_by(Action::MacosPermissions),
        );
    }
    if needs.is_empty() {
        needs.extend(blocker(ask.await));
    }
    needs
}

/// The two macOS permissions: System Settings' pane for each, and its name there.
const MACOS_PANES: [(&str, &str); 2] = [
    ("Privacy_Accessibility", "Accessibility"),
    ("Privacy_ScreenCapture", "Screen & System Audio Recording"),
];

/// Opens System Settings at a permission's list and shows the app in Finder next to it.
fn show_pane_and_app(pane: &str, app: &Path) {
    let url = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
    for args in [vec![url.as_str()], vec!["-R", &app.to_string_lossy()]] {
        let _ = Command::new("/usr/bin/open")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// For each permission still off: opens its list in System Settings and shows the app in
/// Finder, for the user to drag it in, then waits until macOS reports it on. The lists only
/// show apps that asked, and Open Computer Use never asks, so dragging it in is the way.
async fn allow_macos_permissions() -> Result<(), String> {
    let program = fetch::open_computer_use_app().await?;
    let Some(app) = program.ancestors().nth(3).map(Path::to_path_buf) else {
        return Err(format!("{} is not inside an app", program.display()));
    };
    let runtime = macos_app();
    let granted = |p: macos::Permissions, step: usize| {
        if step == 0 {
            p.accessibility
        } else {
            p.screen_recording
        }
    };
    for (step, (pane, list)) in MACOS_PANES.into_iter().enumerate() {
        if macos::MacRuntime::permissions(&runtime)
            .await
            .is_ok_and(|p| granted(p, step))
        {
            continue;
        }
        show_pane_and_app(pane, &app);
        println!(
            "  {list}: drag \"Open Computer Use\" from the Finder window into the list in System\n  Settings and turn it on (macOS asks for your password or Touch ID). Waiting…"
        );
        let start = std::time::Instant::now();
        loop {
            if start.elapsed() >= ALLOW_WAIT {
                return Err(format!(
                    "{list} not allowed within {} minutes",
                    ALLOW_WAIT.as_secs() / 60
                ));
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
            if macos::MacRuntime::permissions(&runtime)
                .await
                .is_ok_and(|p| granted(p, step))
            {
                println!("  ✔ {list}");
                break;
            }
            // macOS applies Screen Recording to the app's next start: a helper started before
            // it was allowed keeps answering no, unless the user chose Quit & Reopen.
            if step == 1 {
                macos::restart_helper(&program);
            }
        }
    }
    Ok(())
}

/// The findings as `perch doctor --json` prints them.
fn report(found: &Result<Vec<Need>, &'static str>, probe: &Probe) -> Value {
    let needs = match found {
        Ok(needs) => needs,
        Err(why) => return json!({ "skipped": why, "problems": [] }),
    };
    let problems: Vec<Value> = needs
        .iter()
        .map(|need| {
            let mut problem = json!({
                "id": need.id,
                "problem": need.problem,
                "optional": need.optional,
                "pending": need.pending,
            });
            let fix = match (&need.action, need.route(probe)) {
                (Some(action), Some(route)) => {
                    let mut fix = json!({
                        "run": ["perch", "fix", need.id],
                        "say": say(action, route, probe),
                    });
                    if route != Route::User {
                        fix["needs"] = json!("password");
                    }
                    Some(fix)
                }
                _ => need.manual.as_ref().map(|m| json!({ "manual": m })),
            };
            if let Some(fix) = fix {
                problem["fix"] = fix;
            }
            problem
        })
        .collect();
    json!({ "problems": problems })
}

/// `perch doctor [--json]`.
pub async fn doctor(args: &[String]) -> ExitCode {
    let as_json = match args {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => {
            eprintln!("perch: usage: perch doctor [--json]");
            return ExitCode::FAILURE;
        }
    };
    let (probe, found) = look().await;
    if as_json {
        println!("{}", report(&found, &probe));
        return ExitCode::SUCCESS;
    }
    let needs = match found {
        Ok(needs) => needs,
        Err(why) => {
            println!("- skipped: {why}");
            return ExitCode::SUCCESS;
        }
    };
    if needs.is_empty() {
        println!("✔ the desktop setup is ready");
    }
    for need in &needs {
        let how = match (&need.action, need.route(&probe)) {
            (Some(action), Some(route)) => format!(
                ": run `perch fix {}`, which {}",
                need.id,
                say(action, route, &probe)
            ),
            _ => need
                .manual
                .as_ref()
                .map(|m| format!(": {m}"))
                .unwrap_or_default(),
        };
        let mark = if need.optional { "- (optional)" } else { "✘" };
        println!("{mark} {}{how}", need.problem);
    }
    if needs.iter().all(|n| n.optional) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs `argv` as root the way `route` allows.
fn as_root(argv: &[&str], route: Route) -> Result<(), String> {
    let runner: &[&str] = match route {
        Route::Sudo => &["sudo", "-n"],
        Route::SudoTerminal => &["sudo"],
        _ => &["pkexec"],
    };
    run_shown(&[runner, argv].concat())
}

/// The shell command Hyprland runs on the host: `runner` (pkexec) with the root commands
/// inline, so the password dialog shows exactly what runs as root; its errors go to
/// `<result_file>.err` and its exit status to `result_file`.
fn host_command(result_file: &Path, runner: &str, script: &str) -> Result<String, String> {
    let file = result_file.display().to_string();
    if file.contains(['"', '$', '`', '\\', ']']) {
        return Err(format!("unsupported path {file}"));
    }
    Ok(format!(
        "{runner} sh -c '{script}' 2>\"{file}.err\"; echo $? > \"{file}\""
    ))
}

/// Runs root commands on the host through Hyprland (`hyprctl`, as a command line) and waits
/// for the user to answer the dialog. Its two files in `dir` are removed afterwards.
fn root_on_host(script: &str, hyprctl: &[&str], runner: &str, dir: &Path) -> Result<(), String> {
    let result_file = dir.join("host.status");
    let errors_file = dir.join("host.status.err");
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let _ = std::fs::remove_file(&result_file);
    let command = host_command(&result_file, runner, script)?;
    let dispatch = |args: &[&str]| {
        let ran = run(hyprctl[0], &[&hyprctl[1..], &["dispatch"], args].concat());
        ran.stdout.trim() == "ok"
    };
    // Lua configs (Hyprland 0.56+) take hl.dsp.exec_cmd, with a long string that needs no escaping; older configs take exec.
    if !dispatch(&[&format!("hl.dsp.exec_cmd([[{command}]])")]) && !dispatch(&["exec", &command]) {
        return Err("Hyprland did not start the command on the host".into());
    }
    for _ in 0..120 {
        if result_file.exists() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let Ok(status) = std::fs::read_to_string(&result_file) else {
        return Err("no answer after 2 minutes: no polkit agent showed the password dialog, or it was left open".into());
    };
    let said = std::fs::read_to_string(&errors_file).unwrap_or_default();
    let said = said.trim().lines().next().unwrap_or("");
    for file in [&result_file, &errors_file] {
        let _ = std::fs::remove_file(file);
    }
    let why = match status.trim() {
        "0" => return Ok(()),
        "126" => "the password dialog was cancelled".to_string(),
        "127" => "polkit refused, or its password dialog could not open".to_string(),
        other => format!("status {other}"),
    };
    let said = if said.is_empty() {
        String::new()
    } else {
        format!(" (pkexec: {said})")
    };
    Err(format!("the host step failed: {why}{said}"))
}

/// Runs a root shell script the way `route` allows.
fn root_script(script: &str, route: Route) -> Result<(), String> {
    if route != Route::HostDialog {
        return as_root(&["sh", "-c", script], route);
    }
    let cache = var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".cache")))
        .ok_or("perch cannot find your cache folder: set XDG_CACHE_HOME")?;
    root_on_host(script, &["hyprctl"], "pkexec", &cache.join("perch"))
}

/// Does one action. `Err` is empty when the command it ran said why itself.
async fn apply(action: &Action, route: Route, probe: &Probe) -> Result<(), String> {
    match action {
        Action::Accessibility => {
            let set = run("gsettings", &[&["set"][..], &A11Y_KEY, &["true"]].concat());
            if set.ok {
                Ok(())
            } else {
                Err(set.stderr.trim().to_string())
            }
        }
        Action::Packages(commands) => {
            let manager = probe
                .package_manager
                .ok_or("no known package manager here")?;
            let packages = packages_for(commands, Some(manager));
            as_root(&[manager.run, &packages].concat(), route)
        }
        Action::Uinput => root_script(UINPUT_SCRIPT, route),
        Action::GnomeExtension => {
            if crate::setup("setup-window-targeting").await {
                Ok(())
            } else {
                Err(String::new())
            }
        }
        Action::MacosApp => {
            crate::install_tls();
            fetch::open_computer_use_app().await.map(|_| ())
        }
        Action::MacosPermissions => allow_macos_permissions().await,
    }
}

/// `": why"` for a failure that gave a reason.
fn reason(result: &Result<(), String>) -> String {
    match result {
        Err(why) if !why.is_empty() => format!(": {why}"),
        _ => String::new(),
    }
}

/// `perch fix <id>`: looks again, repairs that one problem, and checks that it is gone.
async fn fix_one(id: &str) -> ExitCode {
    if !IDS.contains(&id) {
        eprintln!(
            "perch: unknown problem \"{id}\". Known: {}.",
            IDS.join(", ")
        );
        return ExitCode::FAILURE;
    }
    let (probe, found) = look().await;
    let needs = match found {
        Ok(needs) => needs,
        Err(why) => {
            eprintln!("perch: {why}.");
            return ExitCode::FAILURE;
        }
    };
    let Some(need) = needs.iter().find(|n| n.id == id) else {
        println!("✔ {id}: nothing to fix here");
        return ExitCode::SUCCESS;
    };
    let (Some(action), Some(route)) = (&need.action, need.route(&probe)) else {
        eprintln!(
            "✘ {}: perch cannot fix this here.{}",
            need.problem,
            need.by_hand()
        );
        return ExitCode::FAILURE;
    };
    println!("→ {}: fixing{}", need.problem, route.says());
    let result = apply(action, route, &probe).await;
    let left = look().await.1.unwrap_or_default();
    if left.iter().any(|n| n.id == id) {
        eprintln!("✘ not fixed{}.{}", reason(&result), need.by_hand());
        return ExitCode::FAILURE;
    }
    println!("✔ fixed");
    match action {
        Action::Accessibility => println!("{RESTART_APPS}"),
        Action::GnomeExtension => println!("{LOG_OUT}"),
        Action::MacosPermissions => println!("{RESTART_PERCH}"),
        Action::Packages(_) | Action::Uinput | Action::MacosApp => {}
    }
    ExitCode::SUCCESS
}

/// `perch fix --all`: every problem perch can fix here, optional ones only on request.
async fn fix_all(optional: bool) -> ExitCode {
    let (mut probe, found) = look().await;
    let needs = match found {
        Ok(needs) => needs,
        Err(why) => {
            eprintln!("perch: {why}.");
            return ExitCode::FAILURE;
        }
    };
    let mut todo: Vec<(&Need, &Action)> = needs
        .iter()
        .filter(|n| optional || !n.optional)
        .filter_map(|n| Some((n, n.action.as_ref()?)))
        .collect();
    // Packages first: on Hyprland in a container, the host step needs hyprctl.
    todo.sort_by_key(|(_, action)| match action {
        Action::Accessibility | Action::GnomeExtension | Action::MacosApp => 0,
        Action::Packages(_) | Action::MacosPermissions => 1,
        Action::Uinput => 2,
    });
    // Both macOS permissions are allowed in the one guide.
    todo.dedup_by(|(_, a), (_, b)| a == b);
    let mut restart_apps = false;
    let mut restart_perch = false;
    for (need, action) in todo {
        let Some(route) = route(action, &probe) else {
            continue;
        };
        println!("→ {}: fixing{}", need.problem, route.says());
        let result = apply(action, route, &probe).await;
        if result.is_err() {
            println!("  failed{}", reason(&result));
        }
        restart_apps |= *action == Action::Accessibility && result.is_ok();
        restart_perch |= *action == Action::MacosPermissions && result.is_ok();
        probe = Probe::read();
    }
    if restart_perch {
        println!("{RESTART_PERCH}");
    }
    let left = look().await.1.unwrap_or_default();
    let left: Vec<&Need> = left.iter().filter(|n| optional || !n.optional).collect();
    if left.is_empty() {
        println!("✔ the desktop setup is ready");
    }
    if restart_apps {
        println!("{RESTART_APPS}");
    }
    let (pending, missing): (Vec<&Need>, Vec<&Need>) = left.into_iter().partition(|n| n.pending);
    if !pending.is_empty() {
        println!("\nTo finish:");
        for need in pending {
            println!("- {}", need.manual.as_deref().unwrap_or(&need.problem));
        }
    }
    if missing.is_empty() {
        return ExitCode::SUCCESS;
    }
    println!("\nStill missing:");
    for need in missing {
        println!("✘ {}.{}", need.problem, need.by_hand());
    }
    ExitCode::FAILURE
}

/// `perch fix --undo`: accessibility back to its default, the GNOME extension off, no
/// /dev/uinput access. Installed packages stay.
fn undo() -> ExitCode {
    if !cfg!(target_os = "linux") {
        println!("✔ nothing to undo here");
        return ExitCode::SUCCESS;
    }
    let probe = Probe::read();
    println!("→ accessibility: back to the default (off)");
    let a11y = run("gsettings", &[&["reset"][..], &A11Y_KEY].concat());
    if !a11y.ok {
        println!("  failed: {}", a11y.stderr.trim());
    }
    if matches!(
        probe.gnome_extension,
        Some(GnomeExtension::Active | GnomeExtension::NeedsLogin)
    ) {
        println!("→ GNOME window extension: turning it off");
        let off = gnome_shell("DisableExtension", GNOME_EXTENSION);
        if !off.ok {
            println!(
                "  failed: {}. By hand: gnome-extensions disable {GNOME_EXTENSION}",
                off.stderr.trim()
            );
        }
    }
    if probe.session != Some(Session::Wayland) || probe.portal_input() {
        return ExitCode::SUCCESS;
    }
    let Some(route) = route(&Action::Uinput, &probe) else {
        let place = if probe.in_container {
            " on the host"
        } else {
            ""
        };
        println!("✘ /dev/uinput access: remove it by hand{place}: sudo sh -c '{UNDO_SCRIPT}'");
        return ExitCode::FAILURE;
    };
    println!("→ /dev/uinput access: removing{}", route.says());
    let result = root_script(UNDO_SCRIPT, route);
    if result.is_err() {
        println!(
            "  failed{}. By hand: sudo sh -c '{UNDO_SCRIPT}'",
            reason(&result)
        );
        return ExitCode::FAILURE;
    }
    println!("  done; the access ends at the next reboot");
    ExitCode::SUCCESS
}

/// `perch fix <id>`, `perch fix --all [--optional]`, `perch fix --undo`.
pub async fn fix(args: &[String]) -> ExitCode {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["--undo"] => undo(),
        ["--all"] => fix_all(false).await,
        ["--all", "--optional"] | ["--optional", "--all"] => fix_all(true).await,
        [id] if !id.starts_with('-') => fix_one(id).await,
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upstream::Readiness;

    #[tokio::test]
    async fn a_mac_needs_both_permissions_of_the_app_and_one_fix_allows_them() {
        let allowed = |accessibility, screen_recording| macos::Permissions {
            accessibility,
            screen_recording,
        };
        let ready = || async {
            Ok(Doctor {
                readiness: Readiness {
                    can_build_accessibility_tree: true,
                    can_send_development_input: true,
                    can_query_windows: true,
                    blockers: Vec::new(),
                },
                notes: None,
                setup_hint: None,
            })
        };
        let needs = macos_permission_needs(allowed(false, false), ready()).await;
        let ids: Vec<&str> = needs.iter().map(|n| n.id).collect();
        assert_eq!(ids, ["macos-accessibility", "macos-screen-recording"]);
        assert!(
            needs
                .iter()
                .all(|n| n.action == Some(Action::MacosPermissions))
        );
        let probe = Probe::default();
        let report = report(&Ok(needs), &probe);
        assert_eq!(
            report["problems"][0]["fix"]["run"],
            json!(["perch", "fix", "macos-accessibility"])
        );
        // As the user: no password.
        assert!(report["problems"][0]["fix"].get("needs").is_none());

        assert!(
            macos_permission_needs(allowed(true, true), ready())
                .await
                .is_empty()
        );
        // Both allowed, but the app reports a problem: that is what doctor shows.
        let stuck = macos_permission_needs(allowed(true, true), async {
            Err("Timed out waiting for Open Computer Use.app agent to start.".to_string())
        })
        .await;
        assert_eq!(stuck[0].id, "desktop-program");
        for id in ["macos-app", "macos-accessibility", "macos-screen-recording"] {
            assert!(IDS.contains(&id));
        }
    }

    fn manager(name: &str) -> Option<&'static Manager> {
        MANAGERS.iter().find(|m| m.name == name)
    }

    /// Hyprland on Wayland with pacman and nothing installed; tests change what they are about.
    fn probe() -> Probe {
        Probe {
            session: Some(Session::Wayland),
            desktop: "Hyprland".into(),
            package_manager: manager("pacman"),
            background: true,
            grim_captures_windows: true,
            accessibility: Some(true),
            ..Probe::default()
        }
    }

    fn all_but_tesseract() -> Vec<&'static str> {
        COMMANDS.into_iter().filter(|c| *c != "tesseract").collect()
    }

    /// What the user is told to do by hand for everything that is not optional.
    fn required(probe: &Probe) -> Vec<String> {
        let needs = needs(probe).unwrap();
        let required = needs.into_iter().filter(|n| !n.optional);
        required.map(|n| n.manual.unwrap()).collect()
    }

    fn routes(probe: &Probe) -> Vec<(&'static str, Option<Route>)> {
        let needs = needs(probe).unwrap();
        let fixable = needs.iter().filter(|n| n.action.is_some());
        fixable.map(|n| (n.id, n.route(probe))).collect()
    }

    fn problem<'a>(report: &'a Value, id: &str) -> &'a Value {
        let problems = report["problems"].as_array().unwrap();
        problems.iter().find(|p| p["id"] == id).unwrap()
    }

    #[test]
    fn hyprland_in_a_container_installs_in_the_container_and_opens_uinput_on_the_host() {
        let p = Probe {
            in_container: true,
            ..probe()
        };
        let told = required(&p);
        assert_eq!(
            told[0],
            "run `sudo pacman -S --needed wtype hyprland grim` inside this container"
        );
        assert!(
            told[1].starts_with(
                "give your login access to /dev/uinput on the host, outside this container: run `sudo sh -c 'set -e; "
            ),
            "{}",
            told[1]
        );
        assert_eq!(told.len(), 2);
    }

    #[test]
    fn portal_desktops_need_nothing_installed_and_x11_needs_xdotool() {
        for desktop in ["GNOME", "KDE", "COSMIC"] {
            let p = Probe {
                desktop: desktop.into(),
                ..probe()
            };
            assert_eq!(required(&p), [""; 0], "{desktop}");
        }
        let gnome = Probe {
            desktop: "GNOME".into(),
            gnome_extension: Some(GnomeExtension::Active),
            ..probe()
        };
        assert_eq!(required(&gnome), [""; 0]);
        let x11 = Probe {
            session: Some(Session::X11),
            desktop: "i3".into(),
            package_manager: manager("apt"),
            ..probe()
        };
        assert_eq!(required(&x11), ["run `sudo apt install xdotool`"]);
        let ready = Probe {
            found: all_but_tesseract(),
            uinput_writable: true,
            ..probe()
        };
        assert_eq!(required(&ready), [""; 0]);
    }

    #[test]
    fn gnome_wayland_sets_up_the_window_extension_without_a_password() {
        let p = Probe {
            desktop: "ubuntu:GNOME".into(),
            gnome_extension: Some(GnomeExtension::Missing),
            ..probe()
        };
        assert_eq!(
            required(&p),
            ["run `perch setup-window-targeting`, then log out and back in"]
        );
        let report = report(&needs(&p), &p);
        let fix = &problem(&report, "gnome-extension")["fix"];
        assert_eq!(fix["run"], json!(["perch", "fix", "gnome-extension"]));
        assert!(fix.get("needs").is_none(), "{fix}");
        assert!(fix.get("manual").is_none(), "{fix}");
        // GNOME on X11 lists windows without the extension.
        let x11 = Probe {
            session: Some(Session::X11),
            found: vec!["xdotool"],
            ..p
        };
        assert_eq!(required(&x11), [""; 0]);
    }

    #[test]
    fn a_set_up_gnome_extension_waits_for_a_new_login_and_is_not_offered_again() {
        let p = Probe {
            desktop: "GNOME".into(),
            gnome_extension: Some(GnomeExtension::NeedsLogin),
            ..probe()
        };
        let report = report(&needs(&p), &p);
        assert_eq!(
            report["problems"][0],
            json!({
                "id": "gnome-extension-login",
                "problem": "the GNOME window extension is set up but not loaded yet",
                "optional": false,
                "pending": true,
                "fix": { "manual": "log out and back in, so GNOME loads the window extension" },
            })
        );
    }

    #[test]
    fn hyprland_flags_a_grim_too_old_for_background_screenshots_unless_background_is_off() {
        let ubuntu = || Probe {
            package_manager: manager("apt"),
            found: all_but_tesseract(),
            uinput_writable: true,
            grim_captures_windows: false,
            ..probe()
        };
        assert_eq!(
            required(&ubuntu()),
            ["install grim 1.5 or newer, or set COMPUTER_USE_LINUX_HYPRLAND_BACKGROUND=0"]
        );
        let off = Probe {
            background: false,
            ..ubuntu()
        };
        assert_eq!(required(&off), [""; 0]);
        // Without background mode grim is not needed at all.
        let none = Probe {
            background: false,
            found: vec!["wtype", "hyprctl"],
            ..ubuntu()
        };
        assert_eq!(required(&none), [""; 0]);
    }

    #[test]
    fn ocr_is_optional_with_each_distribution_its_own_package_names() {
        let ocr = |package_manager| {
            let p = Probe {
                desktop: "GNOME".into(),
                package_manager,
                pkexec: true,
                ..probe()
            };
            let needs = needs(&p).unwrap();
            assert_eq!(needs.len(), 1);
            assert!(needs[0].optional);
            (needs[0].manual.clone().unwrap(), needs[0].route(&p))
        };
        let (pacman, route) = ocr(manager("pacman"));
        assert!(
            pacman.contains("`sudo pacman -S --needed tesseract tesseract-data-eng`"),
            "{pacman}"
        );
        assert_eq!(route, Some(Route::Dialog));
        let (apt, _) = ocr(manager("apt"));
        assert!(apt.contains("`sudo apt install tesseract-ocr`"), "{apt}");
        let (dnf, _) = ocr(manager("dnf"));
        assert!(
            dnf.contains("`sudo dnf install tesseract tesseract-langpack-eng`"),
            "{dnf}"
        );
        let (unknown, route) = ocr(None);
        assert!(
            unknown.contains("install tesseract with your package manager"),
            "{unknown}"
        );
        assert_eq!(route, None);
        let ready = Probe {
            found: COMMANDS.to_vec(),
            uinput_writable: true,
            ..probe()
        };
        assert!(needs(&ready).unwrap().is_empty());
    }

    #[test]
    fn accessibility_is_turned_on_as_the_user_and_gsettings_missing_is_left_to_them() {
        let off = Probe {
            desktop: "GNOME".into(),
            accessibility: Some(false),
            ..probe()
        };
        let needs_off = needs(&off).unwrap();
        assert_eq!(needs_off[0].id, "accessibility");
        assert_eq!(needs_off[0].route(&off), Some(Route::User));
        let none = Probe {
            accessibility: None,
            ..off
        };
        let report = report(&needs(&none), &none);
        assert_eq!(
            problem(&report, "gsettings")["fix"],
            json!({ "manual": "install gsettings (part of GLib)" })
        );
    }

    #[test]
    fn root_fixes_go_the_way_this_computer_allows_and_the_rest_stays_with_the_user() {
        // distrobox on Hyprland: passwordless sudo in the container, a password dialog on the host for /dev/uinput.
        let distrobox = Probe {
            in_container: true,
            sudo_no_password: true,
            accessibility: Some(false),
            ..probe()
        };
        assert_eq!(
            routes(&distrobox),
            [
                ("accessibility", Some(Route::User)),
                ("packages", Some(Route::Sudo)),
                ("uinput", Some(Route::HostDialog)),
                ("tesseract", Some(Route::Sudo)),
            ]
        );
        // A container on another desktop cannot reach the host: /dev/uinput stays the user's.
        let sway = Probe {
            desktop: "sway".into(),
            in_container: true,
            sudo_no_password: true,
            ..probe()
        };
        assert!(routes(&sway).contains(&("uinput", None)));
        // sudo asks in a terminal; without one, pkexec shows its dialog.
        let both = Probe {
            sudo_terminal: true,
            pkexec: true,
            ..probe()
        };
        assert_eq!(routes(&both)[0], ("packages", Some(Route::SudoTerminal)));
        assert_eq!(routes(&both)[1], ("uinput", Some(Route::SudoTerminal)));
        let dialog = Probe {
            pkexec: true,
            ..probe()
        };
        assert_eq!(routes(&dialog)[0], ("packages", Some(Route::Dialog)));
        let no_manager = Probe {
            package_manager: None,
            pkexec: true,
            ..probe()
        };
        assert_eq!(routes(&no_manager)[0], ("packages", None));
        assert_eq!(routes(&probe())[0], ("packages", None));
    }

    #[test]
    fn the_report_offers_a_fix_only_where_there_is_a_route_and_names_the_password() {
        let p = Probe {
            pkexec: true,
            ..probe()
        };
        let with_dialog = report(&needs(&p), &p);
        assert_eq!(
            problem(&with_dialog, "packages"),
            &json!({
                "id": "packages",
                "problem": "wtype, hyprctl, grim not found",
                "optional": false,
                "pending": false,
                "fix": {
                    "run": ["perch", "fix", "packages"],
                    "say": "installs wtype hyprland grim with pacman (asks for your password in a system dialog)",
                    "needs": "password",
                },
            })
        );
        assert_eq!(problem(&with_dialog, "tesseract")["optional"], true);
        let p = probe();
        let alone = report(&needs(&p), &p);
        assert_eq!(
            problem(&alone, "packages")["fix"],
            json!({ "manual": "run `sudo pacman -S --needed wtype hyprland grim`" })
        );
        let ids: Vec<&str> = alone["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["packages", "uinput", "tesseract"]);
        assert!(ids.iter().all(|id| IDS.contains(id)));
    }

    #[test]
    fn without_a_desktop_session_nothing_is_checked() {
        let ssh = Probe {
            session: None,
            ..probe()
        };
        assert_eq!(
            report(&needs(&ssh), &ssh),
            json!({
                "skipped": "no desktop session here; run it from a terminal on your desktop",
                "problems": [],
            })
        );
    }

    #[test]
    fn what_read_status_reports_as_blocked_is_a_problem_with_its_setup_advice() {
        let doctor = |blockers: &[&str], setup_hint: Option<&str>| Doctor {
            readiness: Readiness {
                can_build_accessibility_tree: true,
                can_send_development_input: blockers.is_empty(),
                can_query_windows: true,
                blockers: blockers.iter().map(|b| b.to_string()).collect(),
            },
            notes: Some(vec!["A note.".into()]),
            setup_hint: setup_hint.map(String::from),
        };
        assert!(blocker(Ok(doctor(&[], Some("Not shown.")))).is_none());
        let blocked = blocker(Ok(doctor(
            &["uinput is not writable.", "no portal"],
            Some("Add yourself to the input group."),
        )))
        .unwrap();
        assert_eq!(blocked.id, "blocked");
        assert_eq!(
            blocked.problem,
            "the desktop program reports: uinput is not writable; no portal"
        );
        assert_eq!(
            blocked.manual.as_deref(),
            Some("Add yourself to the input group")
        );
        assert!(blocked.action.is_none());
        let unhinted = blocker(Ok(doctor(&["AT-SPI is off"], None))).unwrap();
        assert!(read::SETUP_HINT.starts_with(unhinted.manual.as_deref().unwrap()));
        let silent = blocker(Err("doctor crashed.".into())).unwrap();
        assert_eq!(silent.id, "desktop-program");
        assert_eq!(
            silent.problem,
            "the desktop program could not check the desktop: doctor crashed"
        );
        assert!(silent.manual.is_none());
    }

    #[cfg(unix)]
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("perch-doctor-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    #[test]
    fn the_host_command_hands_root_the_exact_udev_rule_and_reports_the_exit_status() {
        let dir = temp_dir("command");
        let status = dir.join("uinput.status");
        // `/bin/echo` in place of pkexec prints the command line root would get; Hyprland runs the
        // command through sh -c. Not the shell's own echo: dash's turns `\n` into a line break.
        let command = host_command(&status, "/bin/echo", UINPUT_SCRIPT).unwrap();
        let printed = run("sh", &["-c", &command]).stdout;
        let script = printed.trim().strip_prefix("sh -c ").unwrap();
        assert_eq!(script, UINPUT_SCRIPT);
        let rule = dir.join("rule");
        let write_rule = script.split("; ").nth(1).unwrap().replace(
            "/etc/udev/rules.d/60-desktop-uinput.rules",
            &rule.display().to_string(),
        );
        assert!(run("sh", &["-c", &write_rule]).ok);
        assert_eq!(
            std::fs::read_to_string(&rule).unwrap(),
            "KERNEL==\"uinput\", TAG+=\"uaccess\"\n"
        );
        assert_eq!(std::fs::read_to_string(&status).unwrap().trim(), "0");
        assert!(
            !command.contains("]]"),
            "the command must fit in a Lua long string"
        );
        assert!(host_command(Path::new("/tmp/a]b"), "pkexec", UINPUT_SCRIPT).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_host_step_reports_what_the_dialog_answered_and_deletes_only_its_own_files() {
        let dir = temp_dir("host");
        // A stand-in hyprctl that runs the dispatched command here; `true` and `false` stand in for pkexec.
        let hyprctl = dir.join("hyprctl");
        std::fs::write(
            &hyprctl,
            "cmd=${2#hl.dsp.exec_cmd([[}; cmd=${cmd%]])}\nsh -c \"$cmd\"\necho ok\n",
        )
        .unwrap();
        let hyprctl = ["sh", hyprctl.to_str().unwrap()];
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("other"), "kept").unwrap();
        assert_eq!(root_on_host("exit 3", &hyprctl, "true", &cache), Ok(()));
        assert_eq!(
            root_on_host("exit 3", &hyprctl, "false", &cache),
            Err("the host step failed: status 1".into())
        );
        let left: Vec<_> = std::fs::read_dir(&cache)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["other"]);
        assert_eq!(
            root_on_host("exit 3", &["false"], "true", &cache),
            Err("Hyprland did not start the command on the host".into())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
