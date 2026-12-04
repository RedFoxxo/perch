//! Windows runs open-computer-use's Go runtime (UI Automation, Win32 messages,
//! WGC/PrintWindow capture). perch calls its `op` command, one short-lived process per
//! operation: open-computer-use's own MCP server does the same internally, but answers
//! with trees as text, while `op` returns element records. This file answers perch's
//! tools in the shapes computer-use-linux uses, so the tools stay one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::OnceCell;

use crate::backend::{Backend, BackendResult, BoxFuture, Image};
use crate::js;
use crate::png::{fit_png, png_size};
use crate::tools::key;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Default, Deserialize)]
pub struct OpSnapshot {
    #[serde(rename = "windowBounds")]
    pub window_bounds: Option<Frame>,
    #[serde(rename = "screenshotPngBase64")]
    pub screenshot_png_base64: Option<String>,
    /// The focused element, when it belongs to this window's app: only the app in front has one.
    #[serde(rename = "focusedSummary")]
    pub focused_summary: Option<String>,
    #[serde(rename = "treeLines")]
    pub tree_lines: Option<Vec<String>>,
    /// Elements as the runtime reports them; sent back unchanged so the runtime can find them again.
    pub elements: Option<Vec<Value>>,
}

#[derive(Debug, Deserialize)]
pub struct OpWindow {
    pub app: String,
    pub id: f64,
    pub title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct OpResponse {
    pub ok: bool,
    pub error: Option<String>,
    pub snapshot: Option<OpSnapshot>,
    pub windows: Option<Vec<OpWindow>>,
}

pub trait WindowsRuntime: Send + Sync {
    /// One operation request of open-computer-use, as JSON.
    fn op<'a>(&'a self, request: &'a Value) -> BoxFuture<'a, Result<OpResponse, String>>;
    /// The whole virtual desktop as a PNG.
    fn capture_screen(&self) -> BoxFuture<'_, Result<Vec<u8>, String>>;
}

/// The runtime's own maximum: a tree this long was cut short.
const MAX_TREE_NODES: usize = 1200;
/// Wheel notches per scrolled page; the runtime counts 40 pixels per notch.
const NOTCHES_PER_PAGE: f64 = 5.0;
const BACKGROUND_NOTE: &str = "background: some apps ignore it, check the result";
const RAISED_NOTE: &str = "the app came to the front";

/// A request with every gate stated, so the user's environment can't widen one. Background
/// requests keep the runtime's own refusals: it won't move the real pointer, focus a
/// window, or set a field through UI Automation (which can raise the app).
fn request(fields: Value, foreground: bool, focus: bool) -> Value {
    let flag = |on: bool| if on { "1" } else { "0" };
    let mut request = fields;
    request["allow_foreground_input"] = json!(foreground);
    request["env_flags"] = json!({
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_FOREGROUND_INPUT": flag(foreground),
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_FOCUS_ACTIONS": flag(focus),
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_APP_LAUNCH": "0",
        "OPEN_COMPUTER_USE_WINDOWS_ALLOW_UIA_TEXT_FALLBACK": "0",
    });
    request
}

fn background(fields: Value) -> Value {
    request(fields, false, false)
}

fn foreground(fields: Value) -> Value {
    request(fields, true, false)
}

fn done(data: Value, note: Option<String>) -> BackendResult {
    BackendResult {
        ok: true,
        data,
        message: String::new(),
        images: Vec::new(),
        note,
    }
}

fn failed(message: impl Into<String>) -> BackendResult {
    BackendResult {
        ok: false,
        data: Value::Null,
        message: message.into(),
        images: Vec::new(),
        note: None,
    }
}

fn op_failure(res: &OpResponse, fallback: String) -> BackendResult {
    failed(
        res.error
            .clone()
            .filter(|e| !e.is_empty())
            .unwrap_or(fallback),
    )
}

/// `ControlType.CheckBox` → `check box`, the words AT-SPI uses for its roles.
pub fn role_of(control_type: Option<&str>) -> String {
    let Some(control) = control_type.filter(|c| !c.is_empty()) else {
        return "unknown".into();
    };
    let name = control.strip_prefix("ControlType.").unwrap_or(control);
    let mut role = String::with_capacity(name.len() + 2);
    let mut last_lower = false;
    for c in name.chars() {
        if last_lower && c.is_ascii_uppercase() {
            role.push(' ');
        }
        last_lower = c.is_ascii_lowercase();
        role.extend(c.to_lowercase());
    }
    role
}

/// Actions perch can run as an `action` step; values and scrolling have their own steps.
const ACTIONS: [&str; 6] = [
    "Invoke",
    "Toggle",
    "Select",
    "Expand",
    "Collapse",
    "ScrollIntoView",
];

fn actions_of(record: &Value) -> impl Iterator<Item = &str> {
    record
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The runtime's records in computer-use-linux's tree shape. Nesting comes from the tree
/// lines (one per record, in the same order, indented with a tab per level); an element
/// whose frame lies wholly outside the window counts as off screen.
pub fn tree_of(records: &[Value], lines: &[String], bounds: Option<Frame>) -> Vec<Value> {
    let nested = lines.len() == records.len();
    let mut parents: Vec<Value> = Vec::new();
    records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let index = r.get("index").cloned().unwrap_or(Value::Null);
            let mut parent = Value::Null;
            if nested {
                let depth = lines[i].bytes().take_while(|b| *b == b'\t').count();
                parents.resize(depth, Value::Null);
                if let Some(above) = depth.checked_sub(1) {
                    parent = parents[above].clone();
                }
                parents.push(index.clone());
            }
            let frame = r.get("frame").and_then(|f| Frame::deserialize(f).ok());
            let off = matches!((frame, bounds), (Some(f), Some(b))
                if f.x + f.width <= 0.0 || f.y + f.height <= 0.0 || f.x >= b.width || f.y >= b.height);
            let mut states = vec!["enabled"];
            if !off {
                states.push("showing");
            }
            if actions_of(r).any(|a| a == "SetValue") {
                states.push("editable");
            }
            let text = |key: &str| r.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
            json!({
                "index": index,
                "parent_index": parent,
                "role": role_of(text("controlType")),
                "name": text("name"),
                "states": states,
                "actions": actions_of(r).filter(|a| ACTIONS.contains(a)).collect::<Vec<_>>(),
                "value": text("value").map(|v| json!({ "text": v })),
            })
        })
        .collect()
}

struct Snapshot {
    id: String,
    records: HashMap<i64, Value>,
}

#[derive(Default)]
struct State {
    snapshot: Option<Snapshot>,
    snapshots: u64,
    /// Per window, its bounds when the last screenshot was taken: [x, y] points are relative to them.
    shots: HashMap<u64, Frame>,
    /// Per window, whether its app had the keyboard focus, so was in front, at the last answer about it.
    in_front: HashMap<u64, bool>,
}

/// Windows desktop control over open-computer-use.
pub struct Windows {
    runtime: Arc<dyn WindowsRuntime>,
    state: Mutex<State>,
}

/// A result to hand back early, from a step that cannot go on.
type Early<T> = Result<T, BackendResult>;

impl Windows {
    pub fn new(runtime: Arc<dyn WindowsRuntime>) -> Self {
        Windows {
            runtime,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// An operation on a window; remembers whether the window's app was in front.
    async fn op(&self, window: f64, request: &Value) -> Result<OpResponse, String> {
        let res = self.runtime.op(request).await?;
        if let (true, Some(snapshot)) = (res.ok, &res.snapshot) {
            let front = snapshot
                .focused_summary
                .as_deref()
                .is_some_and(|s| !s.is_empty());
            self.state().in_front.insert(key(window), front);
        }
        Ok(res)
    }

    /// The record of an e-ref of the last read.
    fn record(&self, args: &Value) -> Early<Value> {
        let state = self.state();
        let index = &args["element_index"];
        state
            .snapshot
            .as_ref()
            .filter(|s| args["snapshot_id"].as_str() == Some(&s.id))
            .and_then(|s| s.records.get(&index.as_i64()?).cloned())
            .ok_or_else(|| {
                failed(format!(
                    "e{index} is not in the last read of this window; read_window again."
                ))
            })
    }

    /// The window's bounds now, for pointer input at screenshot points: refused when the
    /// window changed size since the screenshot, since the points would land elsewhere in it.
    async fn bounds_for_points(&self, window: f64) -> Result<Early<Frame>, String> {
        let name = js::num(window);
        let Some(shot) = self.state().shots.get(&key(window)).copied() else {
            return Ok(Err(failed(format!("read_screenshot window {name} first."))));
        };
        let res = self.op(window, &window_state(window, false, true)).await?;
        let now = res
            .snapshot
            .as_ref()
            .filter(|_| res.ok)
            .and_then(|s| s.window_bounds);
        let Some(now) = now else {
            return Ok(Err(op_failure(
                &res,
                format!("could not find window {name}'s position."),
            )));
        };
        if (now.width - shot.width).abs() > 1.0 || (now.height - shot.height).abs() > 1.0 {
            return Ok(Err(failed(format!(
                "window {name} changed size since its screenshot: take a new read_screenshot."
            ))));
        }
        Ok(Ok(now))
    }

    /// Runs one action. Some background routes still bring the window forward (UI Automation
    /// clicks on classic Win32 and WinForms controls do), so a background step whose app was
    /// behind and now has the focus says so.
    async fn act(
        &self,
        window: f64,
        request: Value,
        note: Option<&str>,
    ) -> Result<BackendResult, String> {
        let id = key(window);
        let before = self.state().in_front.get(&id).copied();
        let res = self.op(window, &request).await?;
        if !res.ok {
            return Ok(op_failure(
                &res,
                format!("{} failed.", request["tool"].as_str().unwrap_or_default()),
            ));
        }
        let mut state = self.state();
        if request["allow_foreground_input"] == json!(true)
            || request["tool"] == json!("activate_window")
        {
            // Meant to come forward, which sends every other window behind; activate_window answers
            // without a snapshot, so this one's state is unknown until the next answer about it.
            state.in_front.values_mut().for_each(|front| *front = false);
            state.in_front.remove(&id);
            return Ok(done(json!({}), note.map(String::from)));
        }
        let raised = before == Some(false) && state.in_front.get(&id) == Some(&true);
        let notes: Vec<&str> = note
            .into_iter()
            .chain(raised.then_some(RAISED_NOTE))
            .collect();
        Ok(done(
            json!({}),
            (!notes.is_empty()).then(|| notes.join("; ")),
        ))
    }

    async fn screenshot(&self, args: &Value) -> Result<BackendResult, String> {
        let max_edge = args["max_width"].as_f64().unwrap_or(1024.0);
        let file = args["screenshot_file_path"].as_str();
        if let Some(file) = file {
            let path = Path::new(file);
            let png = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png"));
            if !path.is_absolute() || !png {
                return Ok(failed(format!(
                    "file must be a new absolute path ending in .png, not {file}."
                )));
            }
        }
        let (png, unit_width) = match args["window_id"].as_f64() {
            None => {
                let png = self.runtime.capture_screen().await?;
                let width = f64::from(png_size(&png)?.0);
                (png, width)
            }
            Some(window) => {
                let name = js::num(window);
                let res = self.op(window, &window_state(window, true, true)).await?;
                if !res.ok {
                    return Ok(op_failure(
                        &res,
                        format!("could not capture window {name}."),
                    ));
                }
                let snapshot = res.snapshot.unwrap_or_default();
                let picture = snapshot.screenshot_png_base64.filter(|d| !d.is_empty());
                let (Some(bounds), Some(data)) = (snapshot.window_bounds, picture) else {
                    return Ok(failed(format!(
                        "window {name} could not be captured (minimized, or the capture failed)."
                    )));
                };
                let png = STANDARD
                    .decode(data)
                    .map_err(|e| format!("open-computer-use's screenshot is not base64: {e}"))?;
                self.state().shots.insert(key(window), bounds);
                (png, bounds.width)
            }
        };
        let fit = fit_png(png, max_edge)?;
        // Image pixels per window (or screen) unit: act_window divides points by it.
        let mut meta = json!({ "width": fit.width, "height": fit.height, "scale": f64::from(fit.width) / unit_width });
        let Some(file) = file else {
            let image = Image {
                data: STANDARD.encode(&fit.png),
                mime_type: "image/png".into(),
            };
            return Ok(BackendResult {
                images: vec![image],
                ..done(meta, None)
            });
        };
        // As computer-use-linux does: a new file only, so a screenshot never replaces one.
        let saved = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(file)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &fit.png));
        match saved {
            Ok(()) => {
                meta["file_path"] = json!(file);
                Ok(done(meta, None))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(failed(format!(
                "could not save {file}: the file already exists"
            ))),
            Err(e) => Ok(failed(format!("could not save {file}: {e}"))),
        }
    }

    async fn run(&self, tool: &str, args: Value) -> Result<BackendResult, String> {
        let window = args["window_id"].as_f64().unwrap_or(0.0);
        let name = js::num(window);
        let id = js::number(window);
        /// Hands a refusal back as the step's answer.
        macro_rules! early {
            ($e:expr) => {
                match $e {
                    Ok(value) => value,
                    Err(result) => return Ok(result),
                }
            };
        }
        match tool {
            "list_windows" => {
                let res = self
                    .runtime
                    .op(&background(json!({ "tool": "list_windows" })))
                    .await?;
                if !res.ok {
                    return Ok(op_failure(&res, "could not list windows.".into()));
                }
                let windows: Vec<Value> = res
                    .windows
                    .unwrap_or_default()
                    .into_iter()
                    .map(|w| json!({ "window_id": js::number(w.id), "app_id": w.app, "title": w.title.unwrap_or_default() }))
                    .collect();
                Ok(done(json!({ "windows": windows }), None))
            }
            "get_app_state" => {
                let res = self.op(window, &window_state(window, false, false)).await?;
                let Some(snapshot) = res.snapshot.as_ref().filter(|_| res.ok) else {
                    return Ok(op_failure(&res, format!("could not read window {name}.")));
                };
                let records = snapshot.elements.as_deref().unwrap_or_default();
                let lines = snapshot.tree_lines.as_deref().unwrap_or_default();
                let tree = tree_of(records, lines, snapshot.window_bounds);
                let mut state = self.state();
                state.snapshots += 1;
                let snapshot_id = format!("w{}", state.snapshots);
                state.snapshot = Some(Snapshot {
                    id: snapshot_id.clone(),
                    records: records
                        .iter()
                        .filter_map(|r| Some((r.get("index")?.as_i64()?, r.clone())))
                        .collect(),
                });
                Ok(done(
                    json!({
                        "snapshot_id": snapshot_id,
                        "accessibility_tree": tree,
                        "accessibility_tree_truncated": records.len() >= MAX_TREE_NODES,
                    }),
                    None,
                ))
            }
            "screenshot" => self.screenshot(&args).await,
            "doctor" => {
                let res = self
                    .runtime
                    .op(&background(json!({ "tool": "list_windows" })))
                    .await;
                let blockers = match res {
                    Ok(res) if res.ok => Vec::new(),
                    Ok(res) => vec![res.error.unwrap_or_else(|| "no reason given".into())],
                    Err(e) => vec![e],
                };
                let works = blockers.is_empty();
                let blockers: Vec<String> = blockers
                    .iter()
                    .map(|why| format!("open-computer-use could not list windows: {why}"))
                    .collect();
                Ok(done(
                    json!({
                        "readiness": {
                            "can_build_accessibility_tree": works,
                            "can_send_development_input": works,
                            "can_query_windows": works,
                            "blockers": blockers,
                        },
                        "notes": [
                            "Windows: apps running as administrator can be read but not clicked or typed into unless perch runs as administrator too.",
                            "Terminals, PowerShell, password managers and Windows Security are refused by open-computer-use.",
                        ],
                        "setup_hint": "Run perch in the signed-in desktop session (not over SSH or as a service).",
                    }),
                    None,
                ))
            }
            "activate_window" => {
                self.act(
                    window,
                    request(
                        json!({ "tool": "activate_window", "windowId": id }),
                        false,
                        true,
                    ),
                    None,
                )
                .await
            }
            "perform_action" => {
                let r = early!(self.record(&args));
                let action = match args["action"].as_str() {
                    Some(action) => Some(action),
                    None => actions_of(&r).find(|a| ACTIONS.contains(a)),
                };
                let Some(action) = action.filter(|a| !a.is_empty()) else {
                    return Ok(failed(format!("e{} has no actions.", r["index"])));
                };
                let fields = json!({ "tool": "perform_secondary_action", "windowId": id, "element": r, "action": action.to_lowercase() });
                self.act(window, background(fields), None).await
            }
            "set_value" => {
                let r = early!(self.record(&args));
                let fields = json!({ "tool": "set_value", "windowId": id, "element": r, "value": args["value"] });
                self.act(window, background(fields), None).await
            }
            "type_text" | "press_key" => {
                let field = if tool == "type_text" { "text" } else { "key" };
                let mut fields = json!({ "tool": tool, "windowId": id });
                fields[field] = args[field].clone();
                // Focused input: the runtime brings this window forward itself right before SendInput.
                if args["focused"] == json!(true) {
                    fields["input_method"] = json!("global");
                    return self.act(window, foreground(fields), None).await;
                }
                fields["input_method"] = json!("auto");
                self.act(window, background(fields), Some(BACKGROUND_NOTE))
                    .await
            }
            "click" => {
                let mut fields = json!({ "tool": "click", "windowId": id });
                if args.get("element_index").is_some() {
                    fields["element"] = early!(self.record(&args));
                } else {
                    fields["windowBounds"] = json!(early!(self.bounds_for_points(window).await?));
                    fields["x"] = args["x"].clone();
                    fields["y"] = args["y"].clone();
                }
                fields["mouse_button"] = json!(args["button"].as_str().unwrap_or("left"));
                fields["click_count"] = if args["click_count"].is_number() {
                    args["click_count"].clone()
                } else {
                    json!(1)
                };
                fields["click_method"] = json!("global");
                self.act(window, foreground(fields), None).await
            }
            "scroll" => {
                let pages = args["pages"].as_f64().unwrap_or(1.0);
                let direction = args["direction"].as_str().unwrap_or_default();
                if args.get("element_index").is_some() {
                    let r = early!(self.record(&args));
                    // The element's scroll pattern, or wheel messages posted to it: no pointer, no focus.
                    let fields = json!({ "tool": "scroll", "windowId": id, "element": r, "direction": direction, "pages": js::number(pages), "input_method": "auto" });
                    return self.act(window, background(fields), None).await;
                }
                let bounds = early!(self.bounds_for_points(window).await?);
                let delta = pages * NOTCHES_PER_PAGE * 40.0;
                let along = |back: &str, forth: &str| {
                    js::number(if direction == back {
                        -delta
                    } else if direction == forth {
                        delta
                    } else {
                        0.0
                    })
                };
                let fields = json!({
                    "tool": "scroll", "windowId": id, "windowBounds": bounds, "x": args["x"], "y": args["y"],
                    "scrollX": along("left", "right"), "scrollY": along("up", "down"), "input_method": "global",
                });
                self.act(window, foreground(fields), None).await
            }
            "drag" => {
                let bounds = early!(self.bounds_for_points(window).await?);
                let fields = json!({
                    "tool": "drag", "windowId": id, "windowBounds": bounds,
                    "from_x": args["start_x"], "from_y": args["start_y"], "to_x": args["end_x"], "to_y": args["end_y"],
                    "input_method": "global",
                });
                self.act(window, foreground(fields), None).await
            }
            other => Ok(failed(format!(
                "perch: {other} is not available on Windows."
            ))),
        }
    }
}

/// `get_window_state`: the window's tree (`whole`), or only its bounds and, if asked, its picture.
fn window_state(window: f64, screenshot: bool, bounds_only: bool) -> Value {
    let mut fields = json!({ "tool": "get_window_state", "windowId": js::number(window), "include_screenshot": screenshot });
    if bounds_only {
        fields["max_tree_nodes"] = json!(1);
    }
    background(fields)
}

impl Backend for Windows {
    fn call<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<BackendResult, String>> {
        Box::pin(self.run(tool, args))
    }

    fn focused_input_by_window(&self) -> bool {
        true
    }

    fn drag_in_window(&self) -> bool {
        true
    }
}

/// Reads that crashed are retried, as open-computer-use does: a window still settling can kill the worker.
const RETRIED: [&str; 2] = ["list_windows", "get_window_state"];

/// The runtime as separate processes of open-computer-use's program.
pub struct OpenComputerUse {
    /// Where the program is, found (or downloaded) on first use.
    find: Box<dyn Fn() -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync>,
    exe: OnceCell<PathBuf>,
}

impl OpenComputerUse {
    pub fn new(
        find: impl Fn() -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync + 'static,
    ) -> Self {
        OpenComputerUse {
            find: Box::new(find),
            exe: OnceCell::new(),
        }
    }

    async fn run(&self, command: &str, input: &[u8]) -> Result<String, String> {
        let exe = self.exe.get_or_try_init(|| (self.find)()).await?;
        let mut program = tokio::process::Command::new(exe);
        program
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Without a DPI manifest the runtime would see scaled coordinates on scaled displays, while
        // UI Automation reports real ones; system DPI awareness keeps both in pixels.
        if std::env::var_os("__COMPAT_LAYER").is_none() {
            program.env("__COMPAT_LAYER", "HighDpiAware");
        }
        // No console window flashing up for every operation.
        #[cfg(windows)]
        program.creation_flags(0x0800_0000);
        let mut child = program
            .spawn()
            .map_err(|e| format!("could not start {}: {e}", exe.display()))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let (mut stdout, mut stderr) = (
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let finished = async {
            // A runtime that exits before reading its request breaks the pipe; its exit code reports it instead.
            let write = async {
                let _ = stdin.write_all(input).await;
                drop(stdin);
            };
            let (_, _, _, status) = tokio::join!(
                write,
                stdout.read_to_end(&mut out),
                stderr.read_to_end(&mut err),
                child.wait()
            );
            status
        };
        let code = match tokio::time::timeout(Duration::from_secs(90), finished).await {
            Ok(status) => status
                .map_err(|e| format!("open-computer-use {command} failed: {e}"))?
                .code(),
            // Dropping the child kills it.
            Err(_) => None,
        };
        let (out, err) = (String::from_utf8_lossy(&out), String::from_utf8_lossy(&err));
        if code == Some(0) && !js::trim(&out).is_empty() {
            return Ok(out.into_owned());
        }
        let said = if err.is_empty() { out } else { err };
        Err(format!(
            "open-computer-use {command} exited with {}: {}",
            code.map_or("null".to_string(), |c| c.to_string()),
            js::slice_units(js::trim(&said), 300)
        ))
    }
}

impl WindowsRuntime for OpenComputerUse {
    fn op<'a>(&'a self, request: &'a Value) -> BoxFuture<'a, Result<OpResponse, String>> {
        Box::pin(async move {
            let attempts = if RETRIED.contains(&request["tool"].as_str().unwrap_or_default()) {
                3
            } else {
                1
            };
            let input = request.to_string();
            let mut attempt = 1;
            loop {
                let answer = self.run("op", input.as_bytes()).await.and_then(|out| {
                    let last = js::trim(&out).rsplit('\n').next().unwrap_or_default();
                    serde_json::from_str::<OpResponse>(last).map_err(|e| {
                        format!("perch did not understand open-computer-use's answer: {e}")
                    })
                });
                match answer {
                    Err(_) if attempt < attempts => {
                        attempt += 1;
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                    answer => return answer,
                }
            }
        })
    }

    fn capture_screen(&self) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let out = self.run("screenshot", &[]).await?;
            STANDARD
                .decode(js::trim(&out))
                .map_err(|e| format!("open-computer-use's screenshot is not base64: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_roles_the_way_at_spi_does() {
        assert_eq!(role_of(Some("ControlType.CheckBox")), "check box");
        assert_eq!(role_of(Some("ControlType.MenuItem")), "menu item");
        assert_eq!(role_of(Some("Edit")), "edit");
        assert_eq!(role_of(None), "unknown");
    }

    /// `false` exits at once, while perch is still writing the request.
    #[cfg(unix)]
    #[tokio::test]
    async fn reports_a_runtime_that_exits_without_reading_its_request() {
        let runtime = OpenComputerUse::new(|| Box::pin(async { Ok(PathBuf::from("false")) }));
        let big = json!({ "tool": "type_text", "text": "x".repeat(8 << 20) });
        let answer = runtime.op(&big).await.unwrap_err();
        assert!(
            answer.starts_with("open-computer-use op exited with 1"),
            "{answer}"
        );
    }
}
