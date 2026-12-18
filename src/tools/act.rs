//! `act_window`: steps in one window. Every step that could show a window or reach
//! another app is refused unless the agent asked for it.

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::args::Args;
use super::{Content, Ctx, Screenshot, Session, ToolResult, failure, key, read, text};
use crate::backend::BackendResult;
use crate::js;

pub const DESCRIPTION: &str = "Run steps in one window, in order; stops at the first that fails. \
    Targets: e-refs from read_window, or [x, y] pixels of this window's last read_screenshot (drag: of a whole-screen read_screenshot; Windows, macOS: of the window's). \
    Element clicks, set and action don't bring the window to the front (Windows: classic controls may, and the step says so). \
    Keys and typing stay in the background on Hyprland, Windows and macOS (some apps ignore them, macOS shortcuts too: check); elsewhere they focus the window. \
    Mouse steps ([x, y] clicks, right or double clicks, scroll, drag) need a focus step first, which shows the window to the user. \
    focused: true sends real keys (any layout and characters) to the window after a focus step; refused if the focus moved. \
    then: tree (default after read_window; only what changed), screenshot (raises the window except on Hyprland, Windows, macOS) or none.";

// The tool description says what refs and points are, once; per-field descriptions would repeat it in every step.
fn ref_schema() -> Value {
    json!({ "type": "string", "pattern": "^e\\d+$" })
}

// An array of two rather than a tuple: shorter in the tool list, and read the same by every JSON Schema draft.
fn point_schema() -> Value {
    json!({ "minItems": 2, "maxItems": 2, "type": "array", "items": { "type": "number" } })
}

fn target_schema() -> Value {
    json!({ "anyOf": [ref_schema(), point_schema()] })
}

pub fn step_schema() -> Value {
    let step = |properties: Value, required: &[&str]| json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false });
    json!({ "anyOf": [
        step(json!({
            "click": target_schema(),
            "button": { "type": "string", "enum": ["left", "right", "middle"] },
            "count": { "description": "2 for a double click", "type": "integer", "minimum": 1, "maximum": 3 },
        }), &["click"]),
        step(json!({ "type": { "type": "string", "description": "Literal text" }, "focused": { "type": "boolean" } }), &["type"]),
        step(json!({
            "key": { "type": "string", "description": "Key or chord, e.g. Return, ctrl+s, alt+F4" },
            "focused": { "type": "boolean" },
        }), &["key"]),
        step(json!({ "set": ref_schema(), "value": { "type": "string", "description": "Fills a field or slider directly" } }), &["set", "value"]),
        step(json!({ "action": ref_schema(), "name": { "description": "Named action; default: its first", "type": "string" } }), &["action"]),
        step(json!({
            "scroll": target_schema(),
            "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
            "pages": { "type": "number", "exclusiveMinimum": 0 },
        }), &["scroll", "direction"]),
        step(json!({ "drag": point_schema(), "to": point_schema() }), &["drag", "to"]),
        step(json!({ "focus": { "type": "boolean", "const": true } }), &["focus"]),
        step(json!({ "wait": { "type": "integer", "minimum": 0, "maximum": 10000, "description": "Milliseconds" } }), &["wait"]),
    ] })
}

type Point = [f64; 2];

enum Target {
    /// An element's index, from an `e12` ref.
    Element(u64),
    Point(Point),
}

enum Step {
    Click {
        target: Target,
        button: Option<&'static str>,
        count: Option<f64>,
    },
    Type {
        text: String,
        focused: bool,
    },
    Key {
        key: String,
        focused: bool,
    },
    Set {
        element: u64,
        value: String,
    },
    Action {
        element: u64,
        name: Option<String>,
    },
    Scroll {
        target: Target,
        direction: &'static str,
        pages: Option<f64>,
    },
    Drag {
        from: Point,
        to: Point,
    },
    Focus,
    Wait(u64),
}

#[derive(Clone, Copy, PartialEq)]
enum Then {
    Tree,
    Screenshot,
    None,
}

pub struct Request {
    window: f64,
    steps: Vec<Step>,
    then: Option<Then>,
}

/// The step kinds, by the argument that names them, with the other arguments each takes.
const KINDS: [(&str, &[&str]); 9] = [
    ("click", &["button", "count"]),
    ("type", &["focused"]),
    ("key", &["focused"]),
    ("set", &["value"]),
    ("action", &["name"]),
    ("scroll", &["direction", "pages"]),
    ("drag", &["to"]),
    ("focus", &[]),
    ("wait", &[]),
];

fn element_ref(args: &Args, key: &str) -> Result<u64, String> {
    let problem = || format!("{}: expected an e-ref such as e12", args.name(key));
    let text = args.required(key)?.as_str().ok_or_else(problem)?;
    let digits = text
        .strip_prefix('e')
        .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()));
    digits.and_then(|d| d.parse().ok()).ok_or_else(problem)
}

fn point(args: &Args, key: &str) -> Result<Point, String> {
    let problem = || format!("{}: expected [x, y], two numbers", args.name(key));
    match args
        .required(key)?
        .as_array()
        .ok_or_else(problem)?
        .as_slice()
    {
        [x, y] => Ok([
            x.as_f64().ok_or_else(problem)?,
            y.as_f64().ok_or_else(problem)?,
        ]),
        _ => Err(problem()),
    }
}

fn target(args: &Args, key: &str) -> Result<Target, String> {
    if args.required(key)?.is_string() {
        return element_ref(args, key).map(Target::Element);
    }
    point(args, key).map(Target::Point).map_err(|_| {
        format!(
            "{}: expected an e-ref such as e12, or [x, y]",
            args.name(key)
        )
    })
}

fn step(value: &Value, path: String) -> Result<Step, String> {
    let names: Vec<&str> = KINDS.iter().map(|(kind, _)| *kind).collect();
    let Some(map) = value.as_object() else {
        return Err(format!(
            "{path}: expected a step: an object with one of {}",
            names.join(", ")
        ));
    };
    let args = Args::at(map, path.clone());
    let mut kinds = KINDS.iter().filter(|(kind, _)| args.has(kind));
    let (Some((kind, others)), None) = (kinds.next(), kinds.next()) else {
        return Err(format!(
            "{path}: a step has exactly one of {}",
            names.join(", ")
        ));
    };
    let mut known = vec![*kind];
    known.extend_from_slice(others);
    args.only(&known)?;
    Ok(match *kind {
        "click" => Step::Click {
            target: target(&args, "click")?,
            button: args.choice("button", &["left", "right", "middle"])?,
            count: args.integer("count", 1.0, 3.0)?,
        },
        "type" => Step::Type {
            text: args.required_string("type")?.into(),
            focused: args.boolean("focused")?.unwrap_or(false),
        },
        "key" => Step::Key {
            key: args.required_string("key")?.into(),
            focused: args.boolean("focused")?.unwrap_or(false),
        },
        "set" => Step::Set {
            element: element_ref(&args, "set")?,
            value: args.required_string("value")?.into(),
        },
        "action" => Step::Action {
            element: element_ref(&args, "action")?,
            name: args.string("name")?.map(String::from),
        },
        "scroll" => {
            let target = target(&args, "scroll")?;
            args.required("direction")?;
            let direction = args
                .choice("direction", &["up", "down", "left", "right"])?
                .unwrap_or("down");
            let pages = args.number("pages")?;
            if pages.is_some_and(|p| p <= 0.0) {
                return Err(format!("{}: must be more than 0", args.name("pages")));
            }
            Step::Scroll {
                target,
                direction,
                pages,
            }
        }
        "drag" => Step::Drag {
            from: point(&args, "drag")?,
            to: point(&args, "to")?,
        },
        "focus" => {
            if args.required("focus")?.as_bool() != Some(true) {
                return Err(format!("{}: expected true", args.name("focus")));
            }
            Step::Focus
        }
        _ => {
            args.required("wait")?;
            Step::Wait(args.integer("wait", 0.0, 10_000.0)?.unwrap_or(0.0) as u64)
        }
    })
}

/// The waits of one call together: calls run one at a time, so a long one holds up every other.
const MAX_WAIT_MS: u64 = 30_000;

pub fn parse(args: &Args) -> Result<Request, String> {
    args.only(&["window", "steps", "then"])?;
    let window = args.required_number("window")?;
    let Some(list) = args.required("steps")?.as_array() else {
        return Err("steps: expected an array".into());
    };
    if list.is_empty() {
        return Err("steps: needs at least 1 step".into());
    }
    if list.len() > 20 {
        return Err("steps: takes at most 20 steps".into());
    }
    let steps: Vec<Step> = list
        .iter()
        .enumerate()
        .map(|(i, s)| step(s, format!("steps.{i}")))
        .collect::<Result<_, _>>()?;
    let waited: u64 = steps
        .iter()
        .map(|s| if let Step::Wait(ms) = s { *ms } else { 0 })
        .sum();
    if waited > MAX_WAIT_MS {
        return Err(format!(
            "steps: the waits add up to {waited} ms; at most {MAX_WAIT_MS} ms in one call (split it, or read in between)."
        ));
    }
    let then = match args.choice("then", &["tree", "screenshot", "none"])? {
        Some("tree") => Some(Then::Tree),
        Some("screenshot") => Some(Then::Screenshot),
        Some(_) => Some(Then::None),
        None => None,
    };
    Ok(Request {
        window,
        steps,
        then,
    })
}

/// Why a step did not report a result.
enum Stop {
    /// perch refused the step before sending anything.
    Refused(String),
    /// The desktop program could not be reached: the step may have run.
    Unknown(String),
}

fn refused<T>(message: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Refused(message.into()))
}

/// `[10,10]`, as the step was written.
fn written(p: Point) -> String {
    format!("[{},{}]", js::num(p[0]), js::num(p[1]))
}

/// The element's index and the snapshot it belongs to, or a refusal when another window was read since.
fn element(index: u64, window: f64, session: &Session) -> Result<Map<String, Value>, Stop> {
    match &session.snapshot {
        Some(snapshot) if snapshot.window == window => {
            let mut args = Map::new();
            args.insert("element_index".into(), json!(index));
            args.insert("snapshot_id".into(), json!(snapshot.id));
            Ok(args)
        }
        _ => refused(format!(
            "read_window {} first: e{index} comes from its last read.",
            js::num(window)
        )),
    }
}

/// Converts image pixels of a screenshot to the capture pixels the server takes. A point
/// outside the image would land outside the window, in whatever the user has there.
fn to_capture([x, y]: Point, shot: Screenshot, of: &str) -> Result<[Value; 2], Stop> {
    if x < 0.0 || y < 0.0 || x >= shot.width || y >= shot.height {
        return refused(format!(
            "[{}, {}] is outside {of} ({}×{} px).",
            js::num(x),
            js::num(y),
            js::num(shot.width),
            js::num(shot.height)
        ));
    }
    Ok([x, y].map(|v| js::number(js::round(v / shot.scale))))
}

fn target_args(
    target: &Target,
    window: f64,
    session: &Session,
) -> Result<Map<String, Value>, Stop> {
    match target {
        Target::Element(index) => element(*index, window, session),
        // The window-relative capture pixels of a point of the window's last screenshot.
        Target::Point(p) => {
            let name = js::num(window);
            let Some(shot) = session.screenshots.get(&Some(key(window))) else {
                return refused(format!(
                    "read_screenshot window {name} first: [x, y] are pixels of its last screenshot."
                ));
            };
            let [x, y] = to_capture(*p, *shot, &format!("the last screenshot of window {name}"))?;
            let mut args = Map::new();
            args.insert("x".into(), x);
            args.insert("y".into(), y);
            args.insert("relative".into(), json!(true));
            Ok(args)
        }
    }
}

/// Window ids are compositor addresses that come back for new windows once a window closes.
/// Refuses when `window` is gone, or now belongs to another app than when perch last saw it.
async fn check_window(
    window: f64,
    ctx: &Ctx,
    session: &mut Session,
) -> Result<Result<(), String>, String> {
    let list = match read::list_windows(ctx).await? {
        Ok(list) => list,
        Err(error) => return Ok(Err(format!("could not list windows: {error}"))),
    };
    let name = js::num(window);
    let mut now = None;
    for w in list {
        let id = key(w.window_id);
        if id == key(window) {
            now = Some(w);
        } else {
            // Keep what perch knew about other windows, so their ids stay checked too.
            session.windows.entry(id).or_insert(w);
        }
    }
    let Some(now) = now else {
        return Ok(Err(format!("window {name} is gone; call read_windows.")));
    };
    if let Some(known) = session.windows.get(&key(window))
        && (known.app_id != now.app_id || known.pid != now.pid)
    {
        let app =
            |w: &crate::upstream::Window| w.app_id.clone().unwrap_or_else(|| "another app".into());
        return Ok(Err(format!(
            "window {name} was {} and is now {}: the first one closed and its id was reused. Call read_windows.",
            app(known),
            app(&now)
        )));
    }
    session.windows.insert(key(window), now);
    Ok(Ok(()))
}

/// How a step is reported; typed text is never echoed.
fn label(step: &Step) -> String {
    let place = |t: &Target| match t {
        Target::Element(index) => format!("e{index}"),
        Target::Point(p) => written(*p),
    };
    match step {
        Step::Click { target, .. } => format!("click {}", place(target)),
        Step::Type { text, .. } => format!("type ({} characters)", js::units(text)),
        Step::Key { key, .. } => format!("key {key}"),
        Step::Set { element, .. } => format!("set e{element}"),
        Step::Action { element, name } => match name.as_deref().filter(|n| !n.is_empty()) {
            Some(name) => format!("action e{element} {name}"),
            None => format!("action e{element}"),
        },
        Step::Scroll {
            target, direction, ..
        } => format!("scroll {} {direction}", place(target)),
        Step::Drag { from, to } => format!("drag {} to {}", written(*from), written(*to)),
        Step::Focus => "focus".into(),
        Step::Wait(ms) => format!("wait {ms} ms"),
    }
}

/// Primary actions that mean "click" (AT-SPI's, then UI Automation's); the server substitutes only these for a pointer click too.
const CLICK_ACTIONS: [&str; 5] = ["click", "press", "toggle", "invoke", "select"];

/// Steps that move the real pointer: the window, and its workspace, must be on screen, so they come to the front.
fn uses_pointer(step: &Step) -> bool {
    match step {
        Step::Click {
            target,
            button,
            count,
        } => {
            matches!(target, Target::Point(_))
                || button.unwrap_or("left") != "left"
                || count.unwrap_or(1.0) != 1.0
        }
        Step::Scroll { .. } | Step::Drag { .. } => true,
        _ => false,
    }
}

struct Run<'a> {
    window: f64,
    ctx: &'a Ctx,
    session: &'a Session,
    /// A focus step worked earlier in this call.
    focused: bool,
}

impl Run<'_> {
    async fn send(
        &self,
        tool: &str,
        args: Map<String, Value>,
    ) -> Result<Option<BackendResult>, Stop> {
        self.ctx
            .backend
            .call(tool, Value::Object(args))
            .await
            .map(Some)
            .map_err(Stop::Unknown)
    }

    /// Arguments that start with the window.
    fn for_window(&self) -> Map<String, Value> {
        let mut args = Map::new();
        args.insert("window_id".into(), js::number(self.window));
        args
    }

    /// Refuses untargeted keys unless the window still has the focus, so they can't land in the user's windows.
    async fn ensure_focused(&self) -> Result<(), Stop> {
        let res = self
            .ctx
            .backend
            .call("focused_window", json!({}))
            .await
            .map_err(Stop::Unknown)?;
        let id = res
            .data
            .get("focused_window")
            .and_then(|w| w.get("window_id"))
            .and_then(Value::as_f64);
        if id != Some(self.window) {
            return refused(format!(
                "window {} does not have the focus (the user may have moved it); nothing was sent.",
                js::num(self.window)
            ));
        }
        Ok(())
    }

    /// A drag runs in whole-desktop capture pixels: window positions from the compositor are
    /// logical and per-monitor, so the points come from a full-screen screenshot instead.
    /// Backends that place window-relative points themselves (Windows) take them from the
    /// window's screenshot.
    fn drag_args(&self, from: Point, to: Point) -> Result<Map<String, Value>, Stop> {
        let in_window = self.ctx.backend.drag_in_window();
        let name = js::num(self.window);
        let Some(shot) = self
            .session
            .screenshots
            .get(&in_window.then(|| key(self.window)))
        else {
            return refused(if in_window {
                format!(
                    "read_screenshot window {name} first: drag points are pixels of its last screenshot."
                )
            } else {
                "read_screenshot without a window first: drag points are pixels of the whole screen.".into()
            });
        };
        let of = if in_window {
            format!("the last screenshot of window {name}")
        } else {
            "the last whole-screen screenshot".into()
        };
        let [start_x, start_y] = to_capture(from, *shot, &of)?;
        let [end_x, end_y] = to_capture(to, *shot, &of)?;
        let mut args = if in_window {
            self.for_window()
        } else {
            Map::new()
        };
        for (name, value) in [
            ("start_x", start_x),
            ("start_y", start_y),
            ("end_x", end_x),
            ("end_y", end_y),
        ] {
            args.insert(name.into(), value);
        }
        Ok(args)
    }

    /// Sends one step; `None` for a wait. `Stop::Refused` when it can't be sent safely.
    async fn step(&self, step: &Step) -> Result<Option<BackendResult>, Stop> {
        let (window, session) = (self.window, self.session);
        if uses_pointer(step) && !self.focused {
            return refused(
                "this step uses the mouse, which brings the window (and its workspace) in front of the user: add { focus: true } before it.",
            );
        }
        let mut args = self.for_window();
        match step {
            // A plain click on an element runs its own action, which neither focuses nor raises the
            // window, but only when that action is a click; otherwise it would expand, edit or activate instead.
            Step::Click {
                target: Target::Element(index),
                ..
            } if !uses_pointer(step) => {
                args.extend(element(*index, window, session)?);
                let none = Vec::new();
                let actions = session
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.actions.get(&i64::try_from(*index).ok()?))
                    .unwrap_or(&none);
                match actions
                    .first()
                    .filter(|a| CLICK_ACTIONS.contains(&a.to_lowercase().as_str()))
                {
                    Some(primary) => {
                        args.insert("action".into(), json!(primary));
                        self.send("perform_action", args).await
                    }
                    None => {
                        let has = if actions.is_empty() {
                            "it has no actions".to_string()
                        } else {
                            let quoted: Vec<String> =
                                actions.iter().map(|a| js::quote(a)).collect();
                            format!("its actions are {}", quoted.join(", "))
                        };
                        refused(format!(
                            "e{index} can't be clicked in the background ({has}): use {{ action: \"e{index}\", name }} or a focus step and a click on a screenshot point."
                        ))
                    }
                }
            }
            Step::Click {
                target,
                button,
                count,
            } => {
                args.extend(target_args(target, window, session)?);
                if let Some(button) = button {
                    args.insert("button".into(), json!(button));
                }
                if let Some(count) = count {
                    args.insert("click_count".into(), js::number(*count));
                }
                self.send("click", args).await
            }
            Step::Type { focused, .. } | Step::Key { focused, .. } => {
                let (tool, name, value) = match step {
                    Step::Type { text, .. } => ("type_text", "text", text),
                    Step::Key { key, .. } => ("press_key", "key", key),
                    _ => unreachable!("matched as keys or typing"),
                };
                if !focused {
                    args.insert(name.into(), json!(value));
                    return self.send(tool, args).await;
                }
                if self.ctx.backend.focused_input_by_window() {
                    // The backend brings the window forward itself; require the explicit focus step all the same.
                    if !self.focused {
                        return refused(
                            "focused keys bring the window in front of the user: add { focus: true } before them.",
                        );
                    }
                    args.insert(name.into(), json!(value));
                    args.insert("focused".into(), json!(true));
                    return self.send(tool, args).await;
                }
                self.ensure_focused().await?;
                let mut untargeted = Map::new();
                untargeted.insert(name.into(), json!(value));
                self.send(tool, untargeted).await
            }
            Step::Set {
                element: index,
                value,
            } => {
                args.extend(element(*index, window, session)?);
                args.insert("value".into(), json!(value));
                self.send("set_value", args).await
            }
            Step::Action {
                element: index,
                name,
            } => {
                args.extend(element(*index, window, session)?);
                if let Some(name) = name {
                    args.insert("action".into(), json!(name));
                }
                self.send("perform_action", args).await
            }
            Step::Scroll {
                target,
                direction,
                pages,
            } => {
                args.extend(target_args(target, window, session)?);
                args.insert("direction".into(), json!(direction));
                if let Some(pages) = pages {
                    args.insert("pages".into(), js::number(*pages));
                }
                self.send("scroll", args).await
            }
            Step::Drag { from, to } => self.send("drag", self.drag_args(*from, *to)?).await,
            Step::Focus => self.send("activate_window", args).await,
            Step::Wait(ms) => {
                tokio::time::sleep(Duration::from_millis(*ms)).await;
                Ok(None)
            }
        }
    }
}

pub async fn run(request: Request, ctx: &Ctx, session: &mut Session) -> Result<ToolResult, String> {
    let Request {
        window,
        steps,
        then,
    } = request;
    if let Err(why) = check_window(window, ctx, session).await? {
        return Ok(failure(format!("Nothing sent: {why}")));
    }
    let mut lines: Vec<String> = Vec::new();
    let mut stopped = false;
    let mut run = Run {
        window,
        ctx,
        session,
        focused: false,
    };
    for (i, step) in steps.iter().enumerate() {
        let (n, label) = (i + 1, label(step));
        match run.step(step).await {
            Ok(Some(res)) if !res.ok => {
                let reason = if res.message.is_empty() {
                    "no reason given".to_string()
                } else {
                    perch_terms(&res.message)
                };
                lines.push(format!("{n} failed {label}: {reason}"));
                stopped = true;
            }
            Ok(res) => {
                if matches!(step, Step::Focus) {
                    run.focused = true;
                }
                let unfocused_keys = matches!(
                    step,
                    Step::Type { focused: false, .. } | Step::Key { focused: false, .. }
                );
                let note = res.and_then(|r| {
                    r.note.or_else(|| {
                        if r.message.contains("send_key_state") {
                            Some("background".to_string())
                        } else {
                            // computer-use-linux outside Hyprland: it focuses the window to send keys.
                            unfocused_keys.then(|| "the window came to the front".to_string())
                        }
                    })
                });
                lines.push(match note {
                    Some(note) => format!("{n} ok {label} ({note})"),
                    None => format!("{n} ok {label}"),
                });
            }
            // Report what already ran, so the agent doesn't send those steps again.
            Err(Stop::Refused(why)) => {
                lines.push(format!("{n} refused {label}: {why}"));
                stopped = true;
            }
            Err(Stop::Unknown(why)) => {
                lines.push(format!(
                    "{n} unknown {label}: the desktop server failed ({why}); this step may have run. Look before retrying."
                ));
                stopped = true;
            }
        }
        if stopped {
            break;
        }
    }
    if stopped && lines.len() < steps.len() {
        lines.push(format!(
            "Stopped; steps {}–{} not run.",
            lines.len() + 1,
            steps.len()
        ));
    }
    let report = lines.join("\n");
    let read_last = session
        .snapshot
        .as_ref()
        .is_some_and(|s| s.window == window);
    let after = match then.unwrap_or(if read_last { Then::Tree } else { Then::None }) {
        Then::None => {
            return Ok(if stopped {
                failure(report)
            } else {
                text(report, Vec::new())
            });
        }
        Then::Tree => read::window_after(window, ctx, session).await,
        Then::Screenshot => read::screenshot(Some(window), 1024.0, None, ctx, session).await,
    };
    let after = after.unwrap_or_else(|why| failure(format!("Could not show the result: {why}")));
    let mut content = vec![Content::Text(report)];
    content.extend(after.content);
    Ok(ToolResult {
        content,
        is_error: stopped || after.is_error,
    })
}

/// The desktop program's reason in the words of perch's tools: an agent knows e-refs and
/// read_window, not the program's `element_index` and `get_app_state`. The reason itself stays whole.
fn perch_terms(message: &str) -> String {
    let mut out = message
        // The window was just read and still its elements belong to another process: a
        // Flatpak app's accessibility goes through xdg-dbus-proxy. Reading again gives the
        // same answer, so the way out is input that needs no element.
        .replace(
            "Call get_app_state for the target app and use an index from that result.",
            "If read_window was just called for this window, its elements belong to another process (often a Flatpak app): they can be read, not acted on. Use keys and typing, or a focus step and clicks at screenshot points.",
        )
        .replace(
            "Call get_app_state for the target window and use an index from that result.",
            "Read the window again (read_window) and use an e-ref from that.",
        )
        .replace("re-observe the element", "read the window again")
        .replace("get_app_state", "read_window");
    // `element_index 14` is perch's e14, `window_id 42` its window 42.
    for (theirs, ours) in [("element_index ", "e"), ("window_id ", "window ")] {
        let mut done = String::with_capacity(out.len());
        let mut rest = out.as_str();
        while let Some(at) = rest.find(theirs) {
            let after = &rest[at + theirs.len()..];
            let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            done.push_str(&rest[..at]);
            done.push_str(if digits > 0 { ours } else { theirs });
            rest = after;
        }
        done.push_str(rest);
        out = done;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Args, parse, perch_terms};
    use serde_json::json;

    #[test]
    fn waits_in_one_call_are_capped_before_anything_is_sent() {
        let request = |waits: &[u64]| {
            let steps: Vec<_> = waits.iter().map(|ms| json!({ "wait": ms })).collect();
            let args = json!({ "window": 7, "steps": steps });
            parse(&Args::new(args.as_object().unwrap())).map(|_| ())
        };
        assert!(request(&[10_000, 10_000, 10_000]).is_ok());
        assert_eq!(
            request(&[10_000, 10_000, 10_000, 1]).unwrap_err(),
            "steps: the waits add up to 30001 ms; at most 30000 ms in one call (split it, or read in between)."
        );
    }

    #[test]
    fn the_desktop_programs_reason_is_told_in_perchs_words() {
        assert_eq!(
            perch_terms(
                "element_index 14 comes from the latest get_app_state snapshot of pid 235469, not the target pid 235473. Call get_app_state for the target app and use an index from that result."
            ),
            "e14 comes from the latest read_window snapshot of pid 235469, not the target pid 235473. If read_window was just called for this window, its elements belong to another process (often a Flatpak app): they can be read, not acted on. Use keys and typing, or a focus step and clicks at screenshot points."
        );
        // Another window was read since: reading this one again helps.
        assert_eq!(
            perch_terms(
                "element_index 2 comes from the latest get_app_state snapshot of window_id 7, not the target window_id 9. Call get_app_state for the target window and use an index from that result."
            ),
            "e2 comes from the latest read_window snapshot of window 7, not the target window 9. Read the window again (read_window) and use an e-ref from that."
        );
        assert_eq!(
            perch_terms("The contents may be unchanged; re-observe the element before retrying."),
            "The contents may be unchanged; read the window again before retrying."
        );
        // Words that only look alike stay.
        assert_eq!(perch_terms("boom"), "boom");
        assert_eq!(
            perch_terms("element_index is missing"),
            "element_index is missing"
        );
    }
}
