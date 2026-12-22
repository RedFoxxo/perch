//! macOS runs open-computer-use's macOS app (Accessibility, window capture, events posted to
//! one app's process). It is an MCP server of its own and runs as that app, so macOS asks the
//! user once for the app's permissions instead of perch's: perch is its client, as on Linux.
//! This file answers perch's tools in the shapes computer-use-linux uses, so the tools stay one.
//!
//! The app numbers a window's elements anew every time it looks at the window, and it looks
//! after every action. An `eN` is sent as the number the app gives its element now, found by
//! its line and its parents'; when that is not certain, the step is refused rather than reach
//! another element than the agent saw.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::OnceCell;

use crate::backend::{
    Backend, BackendResult, BoxFuture, done, failed, parse_result, screenshot_answer,
    screenshot_file,
};
use crate::client::{self, CLOSED, Client};
use crate::js;
use crate::png::png_size;
use crate::tools::key;

/// The app's own maximum: a tree this long was cut short.
const MAX_TREE_NODES: usize = 1200;
/// Pixels scrolled per page from a point; the app takes pixel deltas there.
const PIXELS_PER_PAGE: f64 = 200.0;
const BACKGROUND_NOTE: &str =
    "background: sent to the app, which some apps ignore; check the result";
/// What open-computer-use's macOS app is called, in window lists and System Settings.
const APP_NAME: &str = "Open Computer Use";
/// The accessibility action that presses an element without touching the pointer or the focus.
const PRESS: &str = "AXPress";
/// Words the app writes in parentheses after an element's role.
const TRAITS: [&str; 8] = [
    "selected", "expanded", "disabled", "settable", "string", "boolean", "float", "integer",
];
const CLOSED_NOTE: &str = "the window closed";
const GONE: &str = "is no longer there, or no longer the only one like it, since";

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Permissions {
    pub accessibility: bool,
    pub screen_recording: bool,
}

pub trait MacRuntime: Send + Sync {
    /// One tool call of the app; its MCP result.
    fn call<'a>(&'a self, tool: &'a str, args: Value) -> BoxFuture<'a, Result<Value, String>>;
    /// What macOS lets the app do, asking the user nothing and showing nothing.
    fn permissions(&self) -> BoxFuture<'_, Result<Permissions, String>>;
}

/// An element line of the app's tree: the part shown, its traits and its named actions.
#[derive(Debug, PartialEq)]
pub struct Line<'a> {
    pub shown: String,
    pub traits: Vec<&'a str>,
    pub actions: Vec<&'a str>,
}

/// `12 button (disabled) Save, Secondary Actions: Raise` without its index: the traits and
/// the named actions taken out, the rest kept as the app wrote it.
pub fn split_line(body: &str) -> Line<'_> {
    let (body, actions) = match body
        .rfind(", Secondary Actions: ")
        .map(|at| (at, ", Secondary Actions: ".len()))
        .or_else(|| {
            body.rfind(" Secondary Actions: ")
                .map(|at| (at, " Secondary Actions: ".len()))
        }) {
        Some((at, skip)) => (
            &body[..at],
            body[at + skip..]
                .split(", ")
                .filter(|a| !a.is_empty())
                .collect(),
        ),
        None => (body, Vec::new()),
    };
    let mut search = 0;
    while let Some(open) = body[search..].find(" (").map(|at| search + at) {
        let Some(close) = body[open..].find(')').map(|at| open + at) else {
            break;
        };
        let words: Vec<&str> = body[open + 2..close].split(", ").collect();
        if words.iter().all(|w| TRAITS.contains(w)) {
            let shown = format!("{}{}", &body[..open], &body[close + 1..]);
            return Line {
                shown,
                traits: words,
                actions,
            };
        }
        search = open + 2;
    }
    Line {
        shown: body.to_string(),
        traits: Vec::new(),
        actions,
    }
}

/// What can follow an element's `ID:` in the app's line, in the app's order.
const AFTER_ID: [&str; 3] = [", Value: ", ", Placeholder: ", " Frame: "];
/// Unnamed elements of these roles only group others: left out, their children move up.
const GROUPS: [&str; 5] = [
    "container",
    "group",
    "split group",
    "tab group",
    "layout area",
];

/// A line without its developer identifier (`ID: SidebarButton`), when that is one word and
/// the element has another name; the line as it was otherwise. The app writes some values
/// bare after the identifier, so an identifier is cut only where its end is certain.
fn without_id(shown: &str) -> (String, bool) {
    for (at, _) in shown.match_indices(" ID: ") {
        let rest = &shown[at + " ID: ".len()..];
        let end = AFTER_ID
            .iter()
            .filter_map(|after| rest.find(after))
            .min()
            .unwrap_or(rest.len());
        let id = &rest[..end];
        if id.is_empty() || id.contains(' ') {
            continue;
        }
        let before = &shown[..at];
        let after = &rest[end..];
        // The role text is lower case ("close button"); a title, Description or Help is not.
        let named = before.chars().any(char::is_uppercase) || !after.is_empty();
        return (format!("{before}{after}"), named);
    }
    (shown.to_string(), false)
}

/// The most of a link's path shown.
const MAX_PATH: usize = 60;

/// Links as the app writes them, `[Docs](https://example.com/a/b?session=…)`, and a web
/// page's `URL: https://…`, with the place they lead and without the rest:
/// `[Docs](example.com/a/b?…)`. The agent presses a link by
/// its e-ref; its query string is mostly a page's tracking and costs the most of a web page.
fn short_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let link = rest.find("](http").map(|at| (at + 2, true));
        let page = rest
            .find(", URL: http")
            .map(|at| (at + ", URL: ".len(), false));
        let Some((start, in_link)) = [link, page].into_iter().flatten().min() else {
            break;
        };
        // A link's address ends at a `)` that ends the line or a segment (an address can hold
        // `(…)`); a web page's at the next space.
        let end = if in_link {
            rest[start..]
                .match_indices(')')
                .map(|(i, _)| start + i)
                .find(|&i| matches!(rest.as_bytes().get(i + 1), None | Some(b',' | b' ' | b']')))
        } else {
            Some(rest[start..].find(' ').map_or(rest.len(), |i| start + i))
        };
        let Some(end) = end else { break };
        let url = &rest[start..end];
        let url = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))
            .unwrap_or(url);
        let url = url.strip_prefix("www.").unwrap_or(url);
        let cut = url.find(['?', '#']).unwrap_or(url.len());
        let mut place = js::slice_units(&url[..cut], MAX_PATH).to_string();
        if place.len() < cut {
            place.push('…');
        } else if cut < url.len() {
            place.push_str(&url[cut..cut + 1]);
            place.push('…');
        }
        out.push_str(&rest[..start]);
        out.push_str(&place);
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// The line as shown: without an identifier the element does not need, with links short,
/// and without a Help that repeats its title (`button new tab Help: New Tab`).
fn compact(shown: &str) -> String {
    let shown = &short_links(shown);
    let (without, named) = without_id(shown);
    let mut line = if named { without } else { shown.to_string() };
    if let Some(at) = line.find(" Help: ") {
        let help = &line[at + " Help: ".len()..];
        let end = [", URL: ", " ID: ", ", Value: ", ", Placeholder: "]
            .iter()
            .filter_map(|after| help.find(after))
            .min()
            .unwrap_or(help.len());
        let repeated = line[..at]
            .to_lowercase()
            .ends_with(&format!(" {}", help[..end].to_lowercase()));
        if repeated {
            line.replace_range(at..at + " Help: ".len() + end, "");
        }
    }
    line
}

/// The index and the rest of an element line, or `None` for a line of extra text (a row's).
fn indexed(line: &str) -> Option<(i64, &str)> {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let index = line[..digits].parse().ok()?;
    match line.as_bytes().get(digits) {
        None => Some((index, "")),
        Some(b' ') => Some((index, &line[digits + 1..])),
        Some(_) => None,
    }
}

/// The app's tree lines in computer-use-linux's tree shape, each element with its line.
/// Nesting comes from the tabs; a line without an index is text of the element above it.
pub fn tree_of(lines: &[&str]) -> Vec<Value> {
    let mut nodes: Vec<Value> = Vec::new();
    let mut hide: Vec<Option<bool>> = Vec::new();
    let mut parents: Vec<i64> = Vec::new();
    let titles = look_by(lines, titled);
    for raw in lines {
        let depth = raw.bytes().take_while(|b| *b == b'\t').count();
        let line = &raw[depth..];
        let Some((index, body)) = indexed(line) else {
            if let Some(last) = nodes.last_mut() {
                let text = js::trim(line);
                let joined = match last["text"]["content"].as_str() {
                    Some(before) => format!("{before} | {text}"),
                    None => text.to_string(),
                };
                last["text"] = json!({ "content": joined });
            }
            continue;
        };
        parents.truncate(depth);
        let parent = depth
            .checked_sub(1)
            .and_then(|above| parents.get(above))
            .copied();
        parents.push(index);
        let Line {
            shown,
            traits,
            actions,
        } = split_line(body);
        let mut states = vec!["showing"];
        if !traits.contains(&"disabled") {
            states.push("enabled");
        }
        for (word, state) in [
            ("selected", "selected"),
            ("expanded", "expanded"),
            ("settable", "editable"),
        ] {
            if traits.contains(&word) {
                states.push(state);
            }
        }
        // An unnamed icon or grouping says nothing the elements around it don't.
        let bare = without_id(&shown).0;
        let unnamed = actions.is_empty() && traits.iter().all(|t| *t == "disabled");
        let hidden = if !unnamed {
            None
        } else if bare == "image" {
            Some(false)
        } else if GROUPS.contains(&bare.as_str()) {
            Some(true)
        } else {
            None
        };
        // Pressing comes first: a plain click on an element presses it in the background.
        let actions: Vec<&str> = std::iter::once("press").chain(actions).collect();
        let line = compact(&shown);
        nodes.push(json!({
            "index": index,
            "parent_index": parent,
            "role": "",
            "line": line,
            "identity": titles.identity.get(&index).map(|at| format!("{at:?}/{:?}", titles.count.get(&at.0))),
            "states": states,
            "actions": actions,
        }));
        hide.push(hidden);
    }
    // Left out: an unnamed icon without children, and an unnamed group.
    let parents: std::collections::HashSet<i64> = nodes
        .iter()
        .filter_map(|n| n["parent_index"].as_i64())
        .collect();
    for (node, hidden) in nodes.iter_mut().zip(hide) {
        let has_children = node["index"].as_i64().is_some_and(|i| parents.contains(&i));
        // An unnamed group is left out with or without children; an icon only without.
        let left_out = match hidden {
            Some(true) => true,
            Some(false) => !has_children,
            None => false,
        };
        if left_out && node.get("text").is_none() {
            node["line"] = Value::Null;
        }
    }
    nodes
}

/// What names an element across looks, as the app renumbers them: its line up to its value
/// (typing changes the value, not the element), and its parent's key.
fn kept(body: &str) -> String {
    let line = split_line(body);
    if line.traits.contains(&"settable") {
        // A settable element's value can follow its role without a label.
        return body[..body.find(" (").unwrap_or(body.len())].to_string();
    }
    titled(body)
}

/// An element line without its traits and its value. Unlike `kept`, a settable element keeps
/// its title, so two fields differ; an unlabelled value stays in and counts as part of it.
fn titled(body: &str) -> String {
    // A link's query string can change while the link stays (a page's tracking).
    let shown = short_links(&split_line(body).shown);
    match shown.find(" Value: ") {
        Some(at) => shown[..at].trim_end_matches(',').to_string(),
        None => shown,
    }
}

/// One look at a window: each element's identity (its key, and its place among the elements
/// with that key) and the app's index for it, and how many elements share each key.
#[derive(Default)]
struct Look {
    index: HashMap<(u64, usize), i64>,
    identity: HashMap<i64, (u64, usize)>,
    count: HashMap<u64, usize>,
}

fn look(lines: &[&str]) -> Look {
    look_by(lines, kept)
}

/// `look`, with each element named by `name`.
fn look_by(lines: &[&str], name: fn(&str) -> String) -> Look {
    use std::hash::{Hash, Hasher};
    let mut look = Look::default();
    let mut parents: Vec<u64> = Vec::new();
    for raw in lines {
        let depth = raw.bytes().take_while(|b| *b == b'\t').count();
        let Some((index, body)) = indexed(&raw[depth..]) else {
            continue;
        };
        parents.truncate(depth);
        let parent = depth
            .checked_sub(1)
            .and_then(|above| parents.get(above))
            .copied()
            .unwrap_or(0);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (parent, name(body)).hash(&mut hasher);
        let key = hasher.finish();
        let count = look.count.entry(key).or_default();
        let place = *count;
        *count += 1;
        look.index.insert((key, place), index);
        look.identity.insert(index, (key, place));
        parents.push(key);
    }
    look
}

/// The tree lines of an answer: `get_window_state` gives them in JSON, actions as text after
/// two header lines (`App=…`, `Window: …`) and before a blank line.
fn tree_lines(text: &str) -> Vec<&str> {
    if let Ok(Value::Object(_)) = serde_json::from_str::<Value>(text) {
        return Vec::new();
    }
    text.lines()
        .skip_while(|l| l.starts_with("App=") || l.starts_with("Window: "))
        .take_while(|l| !l.is_empty())
        .collect()
}

#[derive(Debug, Deserialize)]
struct WindowRef {
    app: Option<String>,
    id: f64,
    title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Accessibility {
    tree: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
struct Shot {
    width: f64,
    height: f64,
}

#[derive(Debug, Default, Deserialize)]
struct WindowState {
    #[serde(default)]
    accessibility: Accessibility,
    #[serde(default)]
    screenshots: Vec<Shot>,
}

/// The last read_window: its window, what the app showed then, and its last look since.
struct Read {
    id: String,
    window: u64,
    read: Look,
    now: Option<Look>,
}

/// A window's last screenshot: its size in points and pixels, and whether the app still holds
/// it (it drops it after any action or read), which pointer input needs.
#[derive(Clone, Copy)]
struct Taken {
    points: Shot,
    pixels: (u32, u32),
    held: bool,
}

#[derive(Default)]
struct State {
    read: Option<Read>,
    reads: u64,
    shots: HashMap<u64, Taken>,
}

/// macOS desktop control over open-computer-use's app.
pub struct Mac {
    runtime: Arc<dyn MacRuntime>,
    state: Mutex<State>,
}

/// A result to hand back early, from a step that cannot go on.
type Early<T> = Result<T, BackendResult>;

fn window_arg(window: f64) -> Value {
    json!({ "id": js::number(window) })
}

/// The first text block of a result, and its image, if any.
fn parts(result: &Value) -> (String, Option<String>) {
    let blocks = result.get("content").and_then(Value::as_array);
    let of = |kind: &str| {
        blocks
            .into_iter()
            .flatten()
            .find(|c| c.get("type").and_then(Value::as_str) == Some(kind))
    };
    let text = of("text")
        .and_then(|c| c.get("text")?.as_str())
        .unwrap_or_default()
        .to_string();
    let image = of("image").and_then(|c| Some(c.get("data")?.as_str()?.to_string()));
    (text, image)
}

impl Mac {
    pub fn new(runtime: Arc<dyn MacRuntime>) -> Self {
        Mac {
            runtime,
            state: Mutex::default(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Calls the app; a failure it reported is `Err(result)` with its whole reason.
    async fn ask(&self, tool: &str, args: Value) -> Result<Early<Value>, String> {
        let result = self.runtime.call(tool, args).await?;
        let parsed = parse_result(&result);
        if !parsed.ok {
            let why = if parsed.message.is_empty() {
                format!("{tool} failed.")
            } else {
                parsed.message
            };
            return Ok(Err(failed(why)));
        }
        Ok(Ok(result))
    }

    /// The app looked at `window` again, and numbered its elements anew.
    fn looked(&self, window: f64, lines: &[&str]) {
        let mut state = self.state();
        if let Some(read) = state.read.as_mut().filter(|r| r.window == key(window)) {
            read.now = Some(look(lines));
        }
    }

    /// The app's index now for an e-ref of the last read: the same element in the app's last
    /// look, found by its line and its parents'. Refused when it is gone, or when elements
    /// like it came or went, so that it could be another one.
    fn element(&self, args: &Value) -> Early<String> {
        let state = self.state();
        let index = &args["element_index"];
        let name = js::num(args["window_id"].as_f64().unwrap_or(0.0));
        let read = state
            .read
            .as_ref()
            .filter(|r| args["snapshot_id"].as_str() == Some(&r.id))
            .filter(|r| Some(r.window) == args["window_id"].as_f64().map(key));
        let (Some(read), Some(index)) = (read, index.as_i64()) else {
            return Err(failed(format!(
                "e{index} is not in the last read of this window; read_window again."
            )));
        };
        let Some(now) = &read.now else {
            return Ok(index.to_string());
        };
        read.read
            .identity
            .get(&index)
            .filter(|(key, _)| read.read.count.get(key) == now.count.get(key))
            .and_then(|identity| now.index.get(identity))
            .map(i64::to_string)
            .ok_or_else(|| {
                failed(format!(
                    "e{index} {GONE} window {name} changed: read_window again."
                ))
            })
    }

    /// An action on a window, then what the app saw after it.
    async fn act(
        &self,
        window: f64,
        tool: &str,
        mut args: Value,
        note: Option<&str>,
    ) -> Result<BackendResult, String> {
        // The app looks at the window again after an action, and fails when the window is gone:
        // known open just before, a window gone after the step was closed by it, which worked.
        let open = match self.is_open(window).await? {
            Ok(open) => open,
            Err(refused) => return Ok(refused),
        };
        if !open {
            return Ok(failed(format!(
                "window {} is no longer open; read_windows again.",
                js::num(window)
            )));
        }
        args["window"] = window_arg(window);
        let result = match self.ask(tool, args).await? {
            Ok(result) => result,
            // The app looks at the window after acting and fails when it is gone, in more than
            // one wording: open just before and gone now means this step closed it, which worked.
            Err(refused) => {
                if matches!(self.is_open(window).await?, Ok(false)) {
                    self.state().shots.remove(&key(window));
                    let notes: Vec<&str> = note.into_iter().chain([CLOSED_NOTE]).collect();
                    return Ok(done(json!({}), Some(notes.join("; "))));
                }
                return Ok(refused);
            }
        };
        if let Some(taken) = self.state().shots.get_mut(&key(window)) {
            taken.held = false;
        }
        let (text, _) = parts(&result);
        self.looked(window, &tree_lines(&text));
        Ok(done(json!({}), note.map(String::from)))
    }

    /// Whether the app lists `window` as open now.
    async fn is_open(&self, window: f64) -> Result<Early<bool>, String> {
        let result = match self.ask("list_windows", json!({})).await? {
            Ok(result) => result,
            Err(refused) => return Ok(Err(refused)),
        };
        let listed: Vec<WindowRef> = serde_json::from_str(&parts(&result).0).map_err(|e| {
            format!("perch did not understand open-computer-use's window list: {e}")
        })?;
        Ok(Ok(listed.iter().any(|w| key(w.id) == key(window))))
    }

    /// Pointer input takes pixels of the window's last screenshot, which the app must still
    /// hold. When it dropped it (after an action or a read), it looks again: refused when the
    /// window changed size, since the points would land elsewhere in it.
    async fn hold_screenshot(&self, window: f64) -> Result<Early<()>, String> {
        let name = js::num(window);
        let Some(taken) = self.state().shots.get(&key(window)).copied() else {
            return Ok(Err(failed(format!("read_screenshot window {name} first."))));
        };
        if taken.held {
            return Ok(Ok(()));
        }
        let args = json!({ "window": window_arg(window), "include_screenshot": true });
        let result = match self.ask("get_window_state", args).await? {
            Ok(result) => result,
            Err(refused) => return Ok(Err(refused)),
        };
        let (text, image) = parts(&result);
        let now: WindowState = serde_json::from_str(&text).unwrap_or_default();
        let pixels = image
            .and_then(|data| STANDARD.decode(data).ok())
            .and_then(|png| png_size(&png).ok());
        let same = |a: f64, b: f64| (a - b).abs() <= 1.0;
        let unchanged = match (now.screenshots.first(), pixels) {
            (Some(points), Some(pixels)) => {
                same(points.width, taken.points.width)
                    && same(points.height, taken.points.height)
                    && pixels == taken.pixels
            }
            _ => false,
        };
        let tree = now.accessibility.tree.unwrap_or_default();
        self.looked(window, &tree.lines().collect::<Vec<_>>());
        if !unchanged {
            self.state().shots.remove(&key(window));
            return Ok(Err(failed(format!(
                "window {name} changed size since its screenshot: take a new read_screenshot."
            ))));
        }
        if let Some(taken) = self.state().shots.get_mut(&key(window)) {
            taken.held = true;
        }
        Ok(Ok(()))
    }

    async fn screenshot(&self, args: &Value) -> Result<BackendResult, String> {
        let file = match screenshot_file(args) {
            Ok(file) => file,
            Err(refused) => return Ok(refused),
        };
        let Some(window) = args["window_id"].as_f64() else {
            let result = match self.ask("capture_display", json!({})).await? {
                Ok(result) => result,
                Err(refused) => return Ok(refused),
            };
            let Some(data) = parts(&result).1 else {
                return Ok(failed("the screen could not be captured."));
            };
            let png = decode(&data)?;
            let width = f64::from(png_size(&png)?.0);
            return screenshot_answer(png, width, args, file);
        };
        let name = js::num(window);
        let request = json!({ "window": window_arg(window), "include_screenshot": true });
        let result = match self.ask("get_window_state", request).await? {
            Ok(result) => result,
            Err(refused) => return Ok(refused),
        };
        let (text, image) = parts(&result);
        let state: WindowState = serde_json::from_str(&text).unwrap_or_default();
        self.looked(
            window,
            &state
                .accessibility
                .tree
                .as_deref()
                .unwrap_or_default()
                .lines()
                .collect::<Vec<_>>(),
        );
        let (Some(points), Some(data)) = (state.screenshots.first().copied(), image) else {
            return Ok(failed(format!(
                "window {name} could not be captured (minimized, or Screen Recording is not allowed for Open Computer Use)."
            )));
        };
        let png = decode(&data)?;
        let pixels = png_size(&png)?;
        self.state().shots.insert(
            key(window),
            Taken {
                points,
                pixels,
                held: true,
            },
        );
        // Points in act_window are pixels of this image; the app takes pixels of its own capture.
        screenshot_answer(png, f64::from(pixels.0), args, file)
    }

    async fn doctor(&self) -> Result<BackendResult, String> {
        let permissions = self.runtime.permissions().await;
        let checked = permissions.is_ok();
        let mut blockers = Vec::new();
        let (accessibility, screen) = match permissions {
            Ok(p) => (p.accessibility, p.screen_recording),
            Err(why) => {
                blockers.push(format!(
                    "open-computer-use could not check its permissions: {why}"
                ));
                (false, false)
            }
        };
        if checked && !accessibility {
            blockers.push("Open Computer Use is not allowed to use Accessibility, so it can neither read nor act on windows".into());
        }
        if checked && !screen {
            blockers.push(
                "Open Computer Use is not allowed to record the screen, so screenshots fail".into(),
            );
        }
        let listed = match self.ask("list_windows", json!({})).await {
            Ok(Ok(_)) => true,
            Ok(Err(refused)) => {
                blockers.push(format!(
                    "open-computer-use could not list windows: {}",
                    refused.message
                ));
                false
            }
            Err(why) => {
                blockers.push(format!("open-computer-use could not list windows: {why}"));
                false
            }
        };
        Ok(done(
            json!({
                "readiness": {
                    "can_build_accessibility_tree": accessibility,
                    "can_send_development_input": accessibility,
                    "can_query_windows": listed,
                    "blockers": blockers,
                },
                "notes": [
                    "macOS: keys and typing go to the window's app in the background; password managers are left out by open-computer-use.",
                ],
                "setup_hint": "Run `perch fix --all` and allow Open Computer Use in the System Settings window it opens (Privacy & Security: Accessibility, and Screen & System Audio Recording).",
            }),
            None,
        ))
    }

    async fn run(&self, tool: &str, args: Value) -> Result<BackendResult, String> {
        let window = args["window_id"].as_f64().unwrap_or(0.0);
        let name = js::num(window);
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
                let result = early!(self.ask("list_windows", json!({})).await?);
                let listed: Vec<WindowRef> =
                    serde_json::from_str(&parts(&result).0).map_err(|e| {
                        format!("perch did not understand open-computer-use's window list: {e}")
                    })?;
                let windows: Vec<Value> = listed
                    .into_iter()
                    // The app's own windows (the cursor it shows while it acts) are not for the agent.
                    .filter(|w| w.app.as_deref() != Some(APP_NAME))
                    .map(|w| json!({ "window_id": js::number(w.id), "app_id": w.app.unwrap_or_default(), "title": w.title.unwrap_or_default() }))
                    .collect();
                Ok(done(json!({ "windows": windows }), None))
            }
            "get_app_state" => {
                // The app refuses a read without text or a screenshot; text is the cheaper one.
                let request = json!({ "window": window_arg(window), "include_screenshot": false, "include_text": true });
                let result = early!(self.ask("get_window_state", request).await?);
                let text = parts(&result).0;
                let state: WindowState = serde_json::from_str(&text).map_err(|e| {
                    format!("perch did not understand open-computer-use's window {name}: {e}")
                })?;
                let tree = state.accessibility.tree.unwrap_or_default();
                let lines: Vec<&str> = tree.lines().collect();
                let nodes = tree_of(&lines);
                let mut state = self.state();
                // The app drops the screenshot it held for this window when it reads it.
                if let Some(taken) = state.shots.get_mut(&key(window)) {
                    taken.held = false;
                }
                state.reads += 1;
                let snapshot_id = format!("m{}", state.reads);
                state.read = Some(Read {
                    id: snapshot_id.clone(),
                    window: key(window),
                    read: look(&lines),
                    now: None,
                });
                Ok(done(
                    json!({
                        "snapshot_id": snapshot_id,
                        "accessibility_tree": nodes,
                        "accessibility_tree_truncated": nodes.len() >= MAX_TREE_NODES,
                    }),
                    None,
                ))
            }
            "screenshot" => self.screenshot(&args).await,
            "doctor" => self.doctor().await,
            "activate_window" => {
                let request = json!({ "window": window_arg(window) });
                early!(self.ask("activate_window", request).await?);
                Ok(done(json!({}), None))
            }
            "perform_action" => {
                let index = early!(self.element(&args));
                let action = match args["action"].as_str() {
                    None => PRESS,
                    Some(action) if action.eq_ignore_ascii_case("press") => PRESS,
                    Some(action) => action,
                };
                let fields = json!({ "element_index": index, "action": action });
                self.act(window, "perform_secondary_action", fields, None)
                    .await
            }
            "set_value" => {
                let index = early!(self.element(&args));
                let fields = json!({ "element_index": index, "value": args["value"] });
                self.act(window, "set_value", fields, None).await
            }
            "type_text" | "press_key" => {
                let field = if tool == "type_text" { "text" } else { "key" };
                let mut fields = json!({});
                fields[field] = args[field].clone();
                if args["focused"] == json!(true) {
                    // Keys go to the app's process; bring the window forward first, as asked.
                    early!(
                        self.ask("activate_window", json!({ "window": window_arg(window) }))
                            .await?
                    );
                    return self.act(window, tool, fields, None).await;
                }
                self.act(window, tool, fields, Some(BACKGROUND_NOTE)).await
            }
            "click" => {
                let mut fields = json!({
                    "mouse_button": args["button"].as_str().unwrap_or("left"),
                    "click_count": if args["click_count"].is_number() { args["click_count"].clone() } else { json!(1) },
                });
                if args.get("element_index").is_some() {
                    fields["element_index"] = json!(early!(self.element(&args)));
                } else {
                    early!(self.hold_screenshot(window).await?);
                    fields["x"] = args["x"].clone();
                    fields["y"] = args["y"].clone();
                }
                self.act(window, "click", fields, None).await
            }
            "scroll" => {
                let pages = args["pages"].as_f64().unwrap_or(1.0);
                let direction = args["direction"].as_str().unwrap_or_default();
                if args.get("element_index").is_some() {
                    let index = early!(self.element(&args));
                    let fields = json!({ "element_index": index, "direction": direction, "pages": js::number(pages) });
                    return self.act(window, "scroll", fields, None).await;
                }
                early!(self.hold_screenshot(window).await?);
                let delta = pages * PIXELS_PER_PAGE;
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
                    "x": args["x"], "y": args["y"],
                    "scrollX": along("left", "right"), "scrollY": along("up", "down"),
                });
                self.act(window, "scroll", fields, None).await
            }
            "drag" => {
                early!(self.hold_screenshot(window).await?);
                let fields = json!({
                    "from_x": args["start_x"], "from_y": args["start_y"], "to_x": args["end_x"], "to_y": args["end_y"],
                });
                self.act(window, "drag", fields, None).await
            }
            other => Ok(failed(format!("perch: {other} is not available on macOS."))),
        }
    }
}

fn decode(data: &str) -> Result<Vec<u8>, String> {
    STANDARD
        .decode(data)
        .map_err(|e| format!("open-computer-use's screenshot is not base64: {e}"))
}

impl Backend for Mac {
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

/// The app's settings perch fixes for every request, so the user's environment can't widen a
/// gate: no input that moves the real pointer or keyboard, and the app's own permission scope.
fn gated(program: &PathBuf) -> Command {
    let mut command = Command::new(program);
    command
        .env("OPEN_COMPUTER_USE_ALLOW_GLOBAL_POINTER_FALLBACKS", "0")
        .env("OPEN_COMPUTER_USE_MACOS_ALLOW_FOREGROUND_INPUT", "0")
        .env_remove("OPEN_COMPUTER_USE_DISABLE_APP_AGENT_PROXY");
    command
}

/// Stops the app's background helper that `program` started, so the next call starts a new
/// one: macOS gives a newly allowed Screen Recording only to the app's next start. Only the
/// helper of this copy of the app is stopped; another copy's keeps running.
pub fn restart_helper(program: &std::path::Path) {
    let _ = std::process::Command::new("/usr/bin/pkill")
        .args(["-f", &helper_pattern(program)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// pkill's pattern for the helper of the app at `program`, its path taken literally.
fn helper_pattern(program: &std::path::Path) -> String {
    let literal: String = format!("{} __open-computer-use-app-agent", program.display())
        .chars()
        .flat_map(|c| {
            let special = "\\.^$*+?()[]{}|".contains(c);
            special.then_some('\\').into_iter().chain([c])
        })
        .collect();
    format!("^{literal} ")
}

/// The app as an MCP server, started on the first call and again after it exits.
pub struct OpenComputerUseApp {
    find: Box<dyn Fn() -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync>,
    program: OnceCell<PathBuf>,
    client: tokio::sync::Mutex<Option<Client>>,
}

impl OpenComputerUseApp {
    pub fn new(
        find: impl Fn() -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync + 'static,
    ) -> Self {
        OpenComputerUseApp {
            find: Box::new(find),
            program: OnceCell::new(),
            client: tokio::sync::Mutex::new(None),
        }
    }

    async fn program(&self) -> Result<&PathBuf, String> {
        self.program.get_or_try_init(|| (self.find)()).await
    }
}

impl MacRuntime for OpenComputerUseApp {
    fn call<'a>(&'a self, tool: &'a str, args: Value) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let mut slot = self.client.lock().await;
            let client = match slot.as_mut() {
                Some(client) => client,
                None => {
                    let command = gated(self.program().await?);
                    slot.insert(client::start(command, "open-computer-use").await?)
                }
            };
            let answer = client::call_tool(client, tool, args).await;
            if matches!(&answer, Err(why) if why == CLOSED) {
                // It exited: the next call starts it again.
                *slot = None;
            }
            answer
        })
    }

    fn permissions(&self) -> BoxFuture<'_, Result<Permissions, String>> {
        Box::pin(async move {
            let mut command = gated(self.program().await?);
            command
                .args(["doctor", "--no-ui"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let output = tokio::time::timeout(Duration::from_secs(30), command.output())
                .await
                .map_err(|_| "no answer in 30 s".to_string())?
                .map_err(|e| format!("could not start open-computer-use: {e}"))?;
            let out = String::from_utf8_lossy(&output.stdout);
            let report: Value = serde_json::from_str(js::trim(&out)).map_err(|_| {
                let err = String::from_utf8_lossy(&output.stderr);
                format!(
                    "open-computer-use doctor answered {}",
                    js::slice_units(js::trim(if err.is_empty() { &out } else { &err }), 300)
                )
            })?;
            Permissions::deserialize(&report["permissions"])
                .map_err(|e| format!("perch did not understand open-computer-use doctor: {e}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn stops_only_the_helper_of_this_copy_of_the_app() {
        let program = std::path::Path::new(
            "/Users/a/.local/share/perch/open-computer-use-1.3.0/Open Computer Use.app/Contents/MacOS/OpenComputerUse",
        );
        assert_eq!(
            helper_pattern(program),
            r"^/Users/a/\.local/share/perch/open-computer-use-1\.3\.0/Open Computer Use\.app/Contents/MacOS/OpenComputerUse __open-computer-use-app-agent "
        );
    }

    #[test]
    fn splits_traits_and_named_actions_off_a_line() {
        assert_eq!(
            split_line("button (disabled) Save, Secondary Actions: Raise, zoom the window"),
            Line {
                shown: "button Save".into(),
                traits: vec!["disabled"],
                actions: vec!["Raise", "zoom the window"],
            }
        );
        assert_eq!(
            split_line("text field (settable, string) Title, Value: Shopping (list)"),
            Line {
                shown: "text field Title, Value: Shopping (list)".into(),
                traits: vec!["settable", "string"],
                actions: vec![],
            }
        );
        // Parentheses that are not traits stay.
        assert_eq!(split_line("link Docs (beta)").shown, "link Docs (beta)");
    }

    #[test]
    fn builds_the_tree_from_the_apps_lines() {
        let lines = [
            "0 standard window Notes",
            "\t1 button (disabled) Save",
            "\t2 text entry area (settable, string) milk",
            "\t3 row Fruit",
            "Apples",
            "\t\t4 button Delete, Secondary Actions: Raise",
        ];
        let nodes: Vec<crate::upstream::TreeNode> =
            serde_json::from_value(Value::Array(tree_of(&lines))).unwrap();
        assert_eq!(
            crate::tree::format_tree(&nodes),
            "[e0 standard window Notes]\n [e1 button Save disabled]\n [e2 text entry area milk editable]\n [e3 row Fruit] \"Apples\"\n  [e4 button Delete]"
        );
        assert_eq!(nodes[4].parent_index, Some(3));
        assert_eq!(nodes[4].actions.as_deref().unwrap(), ["press", "Raise"]);
    }

    #[test]
    fn a_typed_value_or_a_new_neighbour_keeps_an_element_but_a_new_title_does_not() {
        let before = look(&[
            "0 window",
            "\t1 text field (settable, string) Name, Value: a",
            "\t2 slider Volume, Value: 3",
        ]);
        let after = look(&[
            "0 window",
            "\t1 button Back",
            "\t2 text field (settable, string) Name, Value: ab",
            "\t3 slider Volume, Value: 4",
        ]);
        for (then, now) in [(1, 2), (2, 3)] {
            assert_eq!(after.index.get(&before.identity[&then]), Some(&now));
        }
        let renamed = look(&[
            "0 window",
            "\t1 text field (settable, string) Name",
            "\t2 slider Pan, Value: 3",
        ]);
        assert_eq!(renamed.index.get(&before.identity[&2]), None);
    }

    #[test]
    fn shows_where_a_link_leads_without_its_query() {
        assert_eq!(
            short_links("link [AI Mode](https://www.google.com/search?q=rust&sxsrf=AKL5y) Help: x"),
            "link [AI Mode](google.com/search?…) Help: x"
        );
        assert_eq!(
            short_links(
                "link [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)), Value: 1"
            ),
            "link [Rust](en.wikipedia.org/wiki/Rust_(programming_language)), Value: 1"
        );
        assert_eq!(
            short_links(
                "link [a](http://x.org/#top) and [b](https://y.org/1234567890/1234567890/1234567890/1234567890/1234567890/1234567890/more)"
            ),
            "link [a](x.org/#…) and [b](y.org/1234567890/1234567890/1234567890/1234567890/1234567890…)"
        );
        assert_eq!(
            short_links("HTML content Results, URL: https://www.google.com/search?q=a ID: web"),
            "HTML content Results, URL: google.com/search?… ID: web"
        );
        // Text that only looks like a link stays.
        assert_eq!(
            short_links("text see [x](https://broken"),
            "text see [x](https://broken"
        );
    }

    #[test]
    fn leaves_out_identifiers_icons_and_groups_the_agent_needs_not() {
        let lines = [
            "0 standard window Start Page ID: SafariWindow?IsSecure=false",
            "\t1 container ID: BackForwardSegmentedControl",
            "\t\t2 button Go back Help: Show the previous page ID: BackButton",
            "\t\t3 button ID: ShareButton",
            "\t\t11 container (disabled)",
            "\t4 button (disabled) Apple ID: linkItem",
            "\t\t5 image ID: StartPageTouchIconViewItem._iconView",
            "\t6 button new tab Help: New Tab ID: NewTabButton",
            "\t7 text entry area ID: First Text View some text",
            "\t8 text field (settable) Description: smart search field ID: SEARCH_FIELD, Placeholder: Search",
            "\t9 image Logo",
            "\t10 close button",
        ];
        let nodes: Vec<crate::upstream::TreeNode> =
            serde_json::from_value(Value::Array(tree_of(&lines))).unwrap();
        assert_eq!(
            crate::tree::format_tree(&nodes),
            [
                "[e0 standard window Start Page]",
                // The group is left out and its buttons move up; an unnamed button keeps its identifier.
                " [e2 button Go back Help: Show the previous page]",
                " [e3 button ID: ShareButton]",
                " [e4 button Apple disabled]",
                " [e6 button new tab]",
                // An identifier of several words could run into a bare value: kept whole.
                " [e7 text entry area ID: First Text View some text]",
                " [e8 text field Description: smart search field, Placeholder: Search editable]",
                " [e9 image Logo]",
                " [e10 close button]",
            ]
            .join("\n")
        );
    }

    /// Answers each tool from a queue and records the calls.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<HashMap<String, VecDeque<Value>>>,
        calls: Mutex<Vec<(String, Value)>>,
        permissions: Option<Permissions>,
    }

    impl Fake {
        fn answer(&self, tool: &str, result: Value) {
            self.answers
                .lock()
                .unwrap()
                .entry(tool.into())
                .or_default()
                .push_back(result);
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .filter(|(tool, _)| tool != "list_windows")
                .map(|(tool, args)| format!("{tool} {args}"))
                .collect()
        }
    }

    impl MacRuntime for Fake {
        fn call<'a>(&'a self, tool: &'a str, args: Value) -> BoxFuture<'a, Result<Value, String>> {
            self.calls.lock().unwrap().push((tool.into(), args));
            let answer = self
                .answers
                .lock()
                .unwrap()
                .get_mut(tool)
                .and_then(VecDeque::pop_front)
                // Window 7 is open unless a test says otherwise.
                .or_else(|| {
                    (tool == "list_windows").then(|| text(r#"[{ "app": "Notes", "id": 7 }]"#))
                });
            Box::pin(async move { answer.ok_or_else(|| format!("no answer for {tool}")) })
        }

        fn permissions(&self) -> BoxFuture<'_, Result<Permissions, String>> {
            let p = self.permissions;
            Box::pin(async move { p.ok_or_else(|| "no doctor".to_string()) })
        }
    }

    fn text(text: &str) -> Value {
        json!({ "content": [{ "type": "text", "text": text }] })
    }

    fn state(tree: &str) -> Value {
        text(&json!({ "window": { "app": "Notes", "id": 7 }, "accessibility": { "tree": tree }, "screenshots": [] }).to_string())
    }

    fn shot(tree: &str, width: u32) -> Value {
        let png = crate::png::encode_rgb(&vec![0; (width * 10 * 3) as usize], width, 10);
        let meta = json!({ "window": { "id": 7 }, "accessibility": { "tree": tree }, "screenshots": [{ "width": f64::from(width) / 2.0, "height": 5.0 }] });
        json!({ "content": [{ "type": "text", "text": meta.to_string() }, { "type": "image", "data": STANDARD.encode(png), "mimeType": "image/png" }] })
    }

    fn mac(fake: &Arc<Fake>) -> Mac {
        Mac::new(fake.clone())
    }

    const TREE: &str =
        "0 standard window Notes\n\t1 button Save\n\t2 text field (settable, string) Title";

    #[tokio::test]
    async fn lists_windows_in_computer_use_linux_shape() {
        let fake = Arc::new(Fake::default());
        fake.answer(
            "list_windows",
            text(r#"[{ "app": "Notes", "id": 7, "title": "Groceries" }, { "app": "Open Computer Use", "id": 8 }, { "app": "Finder", "id": 9 }]"#),
        );
        let r = mac(&fake).call("list_windows", json!({})).await.unwrap();
        assert_eq!(
            r.data,
            json!({ "windows": [
                { "window_id": 7, "app_id": "Notes", "title": "Groceries" },
                { "window_id": 9, "app_id": "Finder", "title": "" },
            ] })
        );
    }

    #[tokio::test]
    async fn presses_in_the_background_and_follows_an_element_the_app_renumbered() {
        let fake = Arc::new(Fake::default());
        let mac = mac(&fake);
        fake.answer("get_window_state", state(TREE));
        let read = mac
            .call("get_app_state", json!({ "window_id": 7 }))
            .await
            .unwrap();
        let id = read.data["snapshot_id"].clone();
        // Typing opens a list of suggestions above the field: the app numbers the field 3 now.
        let typed = "App=com.apple.Notes (pid 1)\nWindow: \"Notes\", App: Notes.\n0 standard window Notes\n\t1 list Suggestions\n\t2 button Save\n\t3 text field (settable, string) Title, Value: x\n\nThe focused UI element is text field.";
        fake.answer("set_value", text(typed));
        fake.answer("perform_secondary_action", text(typed));
        for step in [
            json!({ "window_id": 7, "snapshot_id": id, "element_index": 2, "value": "x" }),
            json!({ "window_id": 7, "snapshot_id": id, "element_index": 2, "action": "AXConfirm" }),
        ] {
            let tool = if step.get("value").is_some() {
                "set_value"
            } else {
                "perform_action"
            };
            let r = mac.call(tool, step).await.unwrap();
            assert!(r.ok, "{}", r.message);
        }
        // Pressing Save opens a sheet: the field is gone, and its e-ref is refused before anything is sent.
        let sheet = "App=com.apple.Notes (pid 1)\nWindow: \"Notes\", App: Notes.\n0 standard window Notes\n\t1 sheet\n\t\t2 button Delete";
        fake.answer("perform_secondary_action", text(sheet));
        let press = mac
            .call(
                "perform_action",
                json!({ "window_id": 7, "snapshot_id": id, "element_index": 1, "action": "press" }),
            )
            .await
            .unwrap();
        assert!(press.ok, "{}", press.message);
        let again = mac
            .call(
                "set_value",
                json!({ "window_id": 7, "snapshot_id": id, "element_index": 2, "value": "y" }),
            )
            .await
            .unwrap();
        assert_eq!(
            again.message,
            "e2 is no longer there, or no longer the only one like it, since window 7 changed: read_window again."
        );
        assert_eq!(
            fake.calls(),
            [
                r#"get_window_state {"include_screenshot":false,"include_text":true,"window":{"id":7}}"#,
                r#"set_value {"element_index":"2","value":"x","window":{"id":7}}"#,
                r#"perform_secondary_action {"action":"AXConfirm","element_index":"3","window":{"id":7}}"#,
                r#"perform_secondary_action {"action":"AXPress","element_index":"2","window":{"id":7}}"#,
            ]
        );
    }

    #[tokio::test]
    async fn after_a_wait_an_e_ref_must_still_be_the_element_the_model_saw() {
        let fake = Arc::new(Fake::default());
        let ctx = crate::tools::Ctx {
            backend: Arc::new(mac(&fake)),
        };
        let mut session = crate::tools::Session::default();
        let form = "0 window\n\t1 button (disabled) Save\n\t2 text field (settable, string) Name\n\t3 text field (settable, string) Email";
        fake.answer("get_window_state", state(form));
        crate::tools::call(&ctx, &mut session, "read_window", &json!({ "window": 7 })).await;
        // Save is enabled by the time of the wait, and the two fields have changed places.
        let swapped = "0 window\n\t1 button Save\n\t2 text field (settable, string) Email\n\t3 text field (settable, string) Name";
        fake.answer("get_window_state", state(swapped));
        fake.answer("perform_secondary_action", text(swapped));
        let steps = json!([{ "expect": "button Save" }, { "action": "e1" }, { "action": "e2" }]);
        let args = json!({ "window": 7, "steps": steps, "then": "none" });
        let result = crate::tools::call(&ctx, &mut session, "act_window", &args).await;
        let crate::tools::Content::Text(report) = &result.content[0] else {
            panic!("text expected")
        };
        assert_eq!(
            report,
            "1 ok expect button Save\n2 ok action e1\n3 refused action e2: e2 is not the element you saw, since window 7 changed: read_window again."
        );
    }

    #[tokio::test]
    async fn refuses_an_element_once_another_like_it_came() {
        let fake = Arc::new(Fake::default());
        let mac = mac(&fake);
        let rows = "0 window\n\t1 row Milk\n\t\t2 button Delete\n\t3 row Milk\n\t\t4 button Delete";
        fake.answer("get_window_state", state(rows));
        let read = mac
            .call("get_app_state", json!({ "window_id": 7 }))
            .await
            .unwrap();
        let id = read.data["snapshot_id"].clone();
        let added = "App=x\nWindow: \"w\"\n0 window\n\t1 row Milk\n\t\t2 button Delete\n\t3 row Milk\n\t\t4 button Delete\n\t5 row Milk\n\t\t6 button Delete";
        fake.answer("perform_secondary_action", text(added));
        let press = mac
            .call(
                "perform_action",
                json!({ "window_id": 7, "snapshot_id": id, "element_index": 0 }),
            )
            .await
            .unwrap();
        assert!(press.ok);
        // Which "Delete" was the second one is no longer certain: refused.
        let delete = mac
            .call(
                "perform_action",
                json!({ "window_id": 7, "snapshot_id": id, "element_index": 4 }),
            )
            .await
            .unwrap();
        assert!(
            delete.message.starts_with("e4 is no longer there"),
            "{}",
            delete.message
        );
        assert_eq!(fake.calls().len(), 2);
    }

    #[tokio::test]
    async fn refuses_refs_of_another_read_or_window() {
        let fake = Arc::new(Fake::default());
        let mac = mac(&fake);
        fake.answer("get_window_state", state(TREE));
        let read = mac
            .call("get_app_state", json!({ "window_id": 7 }))
            .await
            .unwrap();
        let id = read.data["snapshot_id"].clone();
        for args in [
            json!({ "window_id": 7, "snapshot_id": "m99", "element_index": 1 }),
            json!({ "window_id": 8, "snapshot_id": id, "element_index": 1 }),
        ] {
            let r = mac.call("perform_action", args).await.unwrap();
            assert!(
                r.message.starts_with("e1 is not in the last read"),
                "{}",
                r.message
            );
        }
        assert_eq!(fake.calls().len(), 1);
    }

    #[tokio::test]
    async fn screenshot_points_are_pixels_of_the_apps_capture_and_survive_a_click() {
        let fake = Arc::new(Fake::default());
        let mac = mac(&fake);
        fake.answer("get_window_state", shot(TREE, 400));
        let taken = mac
            .call("screenshot", json!({ "window_id": 7, "max_width": 200 }))
            .await
            .unwrap();
        assert_eq!(taken.data["width"], json!(200));
        // perch divides image pixels by the scale: 200 px of the image are 400 of the app's capture.
        assert_eq!(taken.data["scale"], json!(0.5));
        fake.answer(
            "click",
            text("App=x\nWindow: \"Notes\", App: Notes.\n0 standard window Notes"),
        );
        let first = mac
            .call("click", json!({ "window_id": 7, "x": 10, "y": 4 }))
            .await
            .unwrap();
        assert!(first.ok, "{}", first.message);
        // The app dropped its screenshot after the click: perch looks again, same size, and goes on.
        fake.answer("get_window_state", shot(TREE, 400));
        fake.answer(
            "click",
            text("App=x\nWindow: \"Notes\", App: Notes.\n0 standard window Notes"),
        );
        let second = mac
            .call(
                "click",
                json!({ "window_id": 7, "x": 20, "y": 4, "button": "right" }),
            )
            .await
            .unwrap();
        assert!(second.ok, "{}", second.message);
        // A window that changed size is refused before the click.
        fake.answer("get_window_state", shot(TREE, 300));
        let resized = mac
            .call("click", json!({ "window_id": 7, "x": 1, "y": 1 }))
            .await
            .unwrap();
        assert!(
            resized.message.contains("changed size"),
            "{}",
            resized.message
        );
        let clicks: Vec<String> = fake
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("click"))
            .collect();
        assert_eq!(clicks.len(), 2);
        assert_eq!(
            clicks[1],
            r#"click {"click_count":1,"mouse_button":"right","window":{"id":7},"x":20,"y":4}"#
        );
    }

    #[tokio::test]
    async fn a_press_that_closes_the_window_worked_but_a_window_gone_before_is_refused() {
        let fake = Arc::new(Fake::default());
        let mac = mac(&fake);
        fake.answer("get_window_state", state(TREE));
        let read = mac
            .call("get_app_state", json!({ "window_id": 7 }))
            .await
            .unwrap();
        let id = read.data["snapshot_id"].clone();
        fake.answer("list_windows", text(r#"[{ "app": "Notes", "id": 7 }]"#));
        fake.answer(
            "perform_secondary_action",
            json!({ "isError": true, "content": [{ "type": "text", "text": "Apple event error -10005: cgWindowNotFound" }] }),
        );
        fake.answer("list_windows", text("[]"));
        let close = mac
            .call(
                "perform_action",
                json!({ "window_id": 7, "snapshot_id": id, "element_index": 1 }),
            )
            .await
            .unwrap();
        assert!(close.ok, "{}", close.message);
        assert_eq!(close.note.as_deref(), Some(CLOSED_NOTE));
        // Now it is gone: the next step is refused before anything is sent.
        fake.answer("list_windows", text("[]"));

        let after = mac
            .call("type_text", json!({ "window_id": 7, "text": "x" }))
            .await
            .unwrap();
        assert_eq!(
            after.message,
            "window 7 is no longer open; read_windows again."
        );
        assert!(!fake.calls().iter().any(|c| c.starts_with("type_text")));
    }

    #[tokio::test]
    async fn pointer_input_needs_a_screenshot_first() {
        let fake = Arc::new(Fake::default());
        let r = mac(&fake)
            .call(
                "drag",
                json!({ "window_id": 7, "start_x": 1, "start_y": 1, "end_x": 2, "end_y": 2 }),
            )
            .await
            .unwrap();
        assert_eq!(r.message, "read_screenshot window 7 first.");
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn passes_the_apps_whole_reason_on() {
        let fake = Arc::new(Fake::default());
        fake.answer(
            "get_window_state",
            json!({ "isError": true, "content": [{ "type": "text", "text": "Window 7 not found. Call list_windows." }] }),
        );
        let r = mac(&fake)
            .call("get_app_state", json!({ "window_id": 7 }))
            .await
            .unwrap();
        assert!(!r.ok);
        assert_eq!(r.message, "Window 7 not found. Call list_windows.");
    }

    #[tokio::test]
    async fn focused_keys_bring_the_window_forward_first() {
        let fake = Arc::new(Fake::default());
        fake.answer("activate_window", text("{}"));
        fake.answer("press_key", text("App=x\nWindow: \"Notes\", App: Notes."));
        fake.answer("type_text", text("App=x\nWindow: \"Notes\", App: Notes."));
        let mac = mac(&fake);
        let focused = mac
            .call(
                "press_key",
                json!({ "window_id": 7, "key": "Return", "focused": true }),
            )
            .await
            .unwrap();
        assert_eq!(focused.note, None);
        let background = mac
            .call("type_text", json!({ "window_id": 7, "text": "hi" }))
            .await
            .unwrap();
        assert_eq!(background.note.as_deref(), Some(BACKGROUND_NOTE));
        assert_eq!(
            fake.calls(),
            [
                r#"activate_window {"window":{"id":7}}"#,
                r#"press_key {"key":"Return","window":{"id":7}}"#,
                r#"type_text {"text":"hi","window":{"id":7}}"#,
            ]
        );
    }

    #[tokio::test]
    async fn doctor_says_which_permission_is_missing() {
        let fake = Arc::new(Fake {
            permissions: Some(Permissions {
                accessibility: true,
                screen_recording: false,
            }),
            ..Fake::default()
        });
        fake.answer("list_windows", text("[]"));
        let r = mac(&fake).call("doctor", json!({})).await.unwrap();
        let doctor: crate::upstream::Doctor = crate::upstream::parse(&r.data, "doctor").unwrap();
        assert!(doctor.readiness.can_build_accessibility_tree);
        assert!(doctor.readiness.can_query_windows);
        assert_eq!(
            doctor.readiness.blockers,
            ["Open Computer Use is not allowed to record the screen, so screenshots fail"]
        );
    }
}
