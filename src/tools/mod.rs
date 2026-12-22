//! The tools. The name prefix is the approval contract (`read_` looks, `act_` changes
//! something); clients build approval rules on it.

pub mod act;
pub mod args;
pub mod read;

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::backend::{Backend, Image};
use crate::upstream::Window;
use args::Args;

pub struct Ctx {
    pub backend: Arc<dyn Backend>,
}

/// A window id as a map key: ids are numbers, and 7 and 7.0 name the same window.
pub fn key(window: f64) -> u64 {
    (window + 0.0).to_bits()
}

/// The server keeps one tree at a time: element refs belong to this window's last `read_window`.
pub struct Snapshot {
    pub window: f64,
    pub id: String,
    /// Each element's action names, first is the primary one.
    pub actions: HashMap<i64, Vec<String>>,
    pub elements: Elements,
}

/// What each element index of a tree stands for: role, name and the backend's own identity. States and values are left out, so an element keeps its e-ref when they change.
pub type Elements = HashMap<i64, (String, Option<String>, Option<String>)>;

/// The elements of the last tree the model was shown: what its e-refs mean.
pub struct Seen {
    pub window: f64,
    pub elements: Elements,
}

/// A screenshot's image size, and its image pixels per capture pixel.
#[derive(Clone, Copy)]
pub struct Screenshot {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
}

/// What perch remembers between calls, so the agent passes short refs instead of ids and scales.
#[derive(Default)]
pub struct Session {
    pub snapshot: Option<Snapshot>,
    /// Set only when a tree goes into an answer: the reads of a wait replace `snapshot` alone.
    pub seen: Option<Seen>,
    /// Per window (`None`: the whole screen), the last screenshot.
    pub screenshots: HashMap<Option<u64>, Screenshot>,
    /// The windows perch last saw, to notice an id that was given to another app.
    pub windows: HashMap<u64, Window>,
    /// Per window, the tree text perch last sent, to send only what an action changed.
    pub trees: HashMap<u64, String>,
}

impl Session {
    /// The last read's tree is in the answer: from now on the model's e-refs are its.
    pub fn show_snapshot(&mut self) {
        if let Some(snapshot) = &self.snapshot {
            self.seen = Some(Seen {
                window: snapshot.window,
                elements: snapshot.elements.clone(),
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    Text(String),
    Image(Image),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Content>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn to_json(&self) -> Value {
        let content: Vec<Value> = self
            .content
            .iter()
            .map(|c| match c {
                Content::Text(text) => json!({ "type": "text", "text": text }),
                Content::Image(image) => {
                    json!({ "type": "image", "data": image.data, "mimeType": image.mime_type })
                }
            })
            .collect();
        let mut result = json!({ "content": content });
        if self.is_error {
            result["isError"] = json!(true);
        }
        result
    }
}

/// Pictures first, then the text.
pub fn text(body: impl Into<String>, images: Vec<Image>) -> ToolResult {
    let mut content: Vec<Content> = images.into_iter().map(Content::Image).collect();
    content.push(Content::Text(body.into()));
    ToolResult {
        content,
        is_error: false,
    }
}

pub fn failure(message: impl Into<String>) -> ToolResult {
    ToolResult {
        is_error: true,
        ..text(message, Vec::new())
    }
}

pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    /// The tool may bring a window to the front, so it is not read-only to the client.
    pub raises: bool,
    /// The published input schema; `args.rs` and each tool's parser accept exactly this.
    pub schema: fn() -> Value,
}

fn no_arguments() -> Value {
    json!({ "type": "object", "properties": {} })
}

/// Not an integer: its JSON Schema would add bounds to every tool list; a fractional id just finds no window.
/// read_windows' description says the id is what the other tools take, so it isn't repeated here.
fn window_id() -> Value {
    json!({ "type": "number" })
}

/// Every tool, in order. Keep the list short: each tool costs prompt tokens on every request.
pub const TOOLS: [Tool; 5] = [
    Tool {
        name: "read_windows",
        description: "List the open windows, one per line: id, app, title, focused, workspace. \
            Call it first: read_window, read_screenshot and act_window take the id. \
            For what a window shows, use read_window.",
        raises: false,
        schema: no_arguments,
    },
    Tool {
        name: "read_window",
        description: "A window's buttons, fields and text as compact lines, e.g. [e34 button \"Save\" disabled]. \
            Act on them with act_window using the e-refs; a new read_window (of any window) replaces them.",
        raises: false,
        schema: || json!({ "type": "object", "properties": { "window": window_id() }, "required": ["window"] }),
    },
    Tool {
        name: "read_screenshot",
        description: "Picture of one window (or the whole screen without window), longest side max_edge px. \
            A window is captured in the background on Hyprland, Windows and macOS; elsewhere it comes to the front. \
            Costs image tokens: prefer read_window. With file, saves a PNG there instead.",
        raises: true,
        schema: || {
            json!({ "type": "object", "properties": {
                "window": window_id(),
                "max_edge": { "default": 1024, "type": "integer", "minimum": 200, "maximum": 1920 },
                "file": { "description": "New absolute path ending in .png", "type": "string" },
            } })
        },
    },
    Tool {
        name: "read_status",
        description: "Whether desktop control works here: accessibility, input, windows, and what blocks it.",
        raises: false,
        schema: no_arguments,
    },
    Tool {
        name: "act_window",
        description: act::DESCRIPTION,
        raises: false,
        schema: || {
            json!({ "type": "object", "properties": {
                "window": window_id(),
                "steps": { "minItems": 1, "maxItems": 20, "type": "array", "items": act::step_schema() },
                "then": { "type": "string", "enum": ["tree", "screenshot", "none"] },
            }, "required": ["window", "steps"] })
        },
    },
];

/// The `tools/list` answer. Only tools that never change the screen are read-only:
/// a window screenshot raises the window outside Hyprland's background mode.
pub fn list() -> Value {
    let listed: Vec<Value> = TOOLS
        .iter()
        .map(|t| {
            let reads = t.name.starts_with("read_");
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": (t.schema)(),
                "annotations": { "readOnlyHint": reads && !t.raises, "destructiveHint": !reads, "openWorldHint": true },
            })
        })
        .collect();
    json!({ "tools": listed })
}

/// A call with arguments that fit the tool's schema.
enum Call {
    Windows,
    Window(f64),
    Screenshot {
        window: Option<f64>,
        max_edge: f64,
        file: Option<String>,
    },
    Status,
    Act(act::Request),
}

fn parse(name: &str, args: &Args) -> Option<Result<Call, String>> {
    Some(match name {
        "read_windows" => args.only(&[]).map(|()| Call::Windows),
        "read_status" => args.only(&[]).map(|()| Call::Status),
        "read_window" => (|| {
            args.only(&["window"])?;
            Ok(Call::Window(args.required_number("window")?))
        })(),
        "read_screenshot" => (|| {
            args.only(&["window", "max_edge", "file"])?;
            Ok(Call::Screenshot {
                window: args.number("window")?,
                max_edge: args.integer("max_edge", 200.0, 1920.0)?.unwrap_or(1024.0),
                file: args.string("file")?.map(String::from),
            })
        })(),
        "act_window" => act::parse(args).map(Call::Act),
        _ => return None,
    })
}

/// Checks the arguments and runs the tool. Never fails: every outcome is an answer.
pub async fn call(ctx: &Ctx, session: &mut Session, name: &str, args: &Value) -> ToolResult {
    // No arguments at all is an empty object.
    let empty = serde_json::Map::new();
    let parsed = match args {
        Value::Null => parse(name, &Args::new(&empty)),
        Value::Object(map) => parse(name, &Args::new(map)),
        _ => TOOLS
            .iter()
            .any(|t| t.name == name)
            .then(|| Err("arguments: expected an object".into())),
    };
    let call = match parsed {
        None => return failure(format!("MCP error -32602: Tool {name} not found")),
        Some(Err(problem)) => {
            return failure(format!(
                "MCP error -32602: Input validation error: Invalid arguments for tool {name}: {problem}"
            ));
        }
        Some(Ok(call)) => call,
    };
    let answer = match call {
        Call::Windows => read::windows(ctx, session).await,
        Call::Window(window) => {
            let tree = read::window(window, ctx, session).await;
            if tree.as_ref().is_ok_and(|t| !t.is_error) {
                session.show_snapshot();
            }
            tree
        }
        Call::Screenshot {
            window,
            max_edge,
            file,
        } => read::screenshot(window, max_edge, file.as_deref(), ctx, session).await,
        Call::Status => read::status(ctx).await,
        Call::Act(request) => act::run(request, ctx, session).await,
    };
    // The desktop program could not be reached, or answered something perch cannot read.
    answer.unwrap_or_else(failure)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tools/list` is a contract with clients' approval rules and with every
    /// model prompt: a change is deliberate and updates the golden file.
    #[test]
    fn lists_the_released_tools() {
        let golden: Value =
            serde_json::from_str(include_str!("../../tests/golden/tools.json")).unwrap();
        let listed = list();
        let (want, got) = (
            golden.as_array().unwrap(),
            listed["tools"].as_array().unwrap(),
        );
        let names = |tools: &[Value]| -> Vec<String> {
            tools
                .iter()
                .map(|t| t["name"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(names(got), names(want));
        for (g, w) in got.iter().zip(want) {
            assert_eq!(g, w, "{} differs", w["name"]);
        }
    }

    // computer-use-linux lists 19 tools in 67.8 KB plus 7.6 KB of instructions; perch exists to cost a fraction of that.
    #[test]
    fn keeps_the_tool_list_small_and_free_of_schema_noise() {
        let listed = list()["tools"].to_string();
        assert!(listed.len() < 5_000, "{}", listed.len());
        for noise in ["$schema", "execution", "9007199254740991"] {
            assert!(!listed.contains(noise), "{noise}");
        }
    }
}
