//! (test) Replays tests/golden/transcripts.json: every tool call the TypeScript perch
//! answered, recorded by tests/record.test.ts (commit 4d53c62, removed with the TypeScript build) with
//! a fake computer-use-linux and a fake open-computer-use. The Rust perch must give the
//! same answer and send the desktop program the same requests.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Map, Value, json};

use crate::backend::{Backend, BackendResult, BoxFuture, parse_result};
use crate::png::{decode_png, encode_rgb, png_size};
use crate::tools::{self, Ctx, Session};
use crate::windows::{OpResponse, Windows, WindowsRuntime};

/// Answers perch gives in other words than the TypeScript build, with what it says instead.
const DEVIATIONS: [(&str, &str); 3] = [
    // perch is a program now, not an npm package.
    (
        "(GNOME: npx -y @redfoxxo/perch@1 setup-window-targeting)",
        "(GNOME: perch setup-window-targeting)",
    ),
    // Node's error text for a file that exists.
    (
        "EEXIST: file already exists, open '$DIR/notes.png'",
        "the file already exists",
    ),
    (
        "EEXIST: file already exists, open '$DIR/screen.png'",
        "the file already exists",
    ),
];

/// Arguments that do not fit are refused in perch's own words; only the start is the same.
const INVALID: &str = "MCP error -32602: Input validation error: Invalid arguments for tool ";

fn golden(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Every string of `value` with `from` replaced by `to`.
fn swap(value: &Value, from: &str, to: &str) -> Value {
    match value {
        Value::String(s) => Value::from(s.replace(from, to)),
        Value::Array(items) => items.iter().map(|v| swap(v, from, to)).collect(),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| (k.clone(), swap(v, from, to)))
            .collect::<Map<_, _>>()
            .into(),
        other => other.clone(),
    }
}

/// `{ "$fixture": name }` anywhere stands for that golden file's JSON.
fn with_fixtures(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(with_fixtures).collect(),
        Value::Object(map) => match map.get("$fixture").and_then(Value::as_str) {
            Some(name) => golden(name),
            None => map
                .iter()
                .map(|(k, v)| (k.clone(), with_fixtures(v)))
                .collect::<Map<_, _>>()
                .into(),
        },
        other => other.clone(),
    }
}

/// The picture every fake capture shows, as the recorder drew it.
fn gradient(width: u32, height: u32) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((width * height * 3) as usize);
    for y in 0..height {
        for x in 0..width {
            rgb.extend_from_slice(&[(x * 7) as u8, (y * 11) as u8, (x * y * 3) as u8]);
        }
    }
    encode_rgb(&rgb, width, height)
}

type Calls = Arc<Mutex<Vec<Value>>>;

/// computer-use-linux, faked per tool by the recorder's rules.
struct FakeLinux {
    answers: Arc<Mutex<Map<String, Value>>>,
    calls: Calls,
}

impl Backend for FakeLinux {
    fn call<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<BackendResult, String>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(json!({ "tool": tool, "args": args }));
            let answer = self
                .answers
                .lock()
                .unwrap()
                .get(tool)
                .cloned()
                .unwrap_or(Value::Null);
            let Some(answer) = answer.as_object() else {
                return Err(format!("unexpected call to {tool}"));
            };
            if let Some(thrown) = answer.get("$throw").and_then(Value::as_str) {
                return Err(thrown.into());
            }
            let mut content: Vec<Value> = answer
                .get("$images")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|i| {
                    let mut image = i.clone();
                    image["type"] = json!("image");
                    image
                })
                .collect();
            if let Some(text) = answer.get("$text") {
                content.push(json!({ "type": "text", "text": text }));
                return Ok(parse_result(
                    &json!({ "content": content, "isError": answer.get("$error") == Some(&json!(true)) }),
                ));
            }
            let mut data = answer.clone();
            data.remove("$images");
            content.push(json!({ "type": "text", "text": Value::Object(data).to_string() }));
            Ok(parse_result(&json!({ "content": content })))
        })
    }
}

/// open-computer-use's `op` command, faked over classic Notepad's records by the recorder's rules.
struct FakeRuntime {
    settings: Arc<Mutex<Map<String, Value>>>,
    notepad: Value,
    calls: Calls,
}

impl FakeRuntime {
    fn setting(&self, name: &str) -> Value {
        self.settings
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or(Value::Null)
    }
}

impl WindowsRuntime for FakeRuntime {
    fn op<'a>(&'a self, request: &'a Value) -> BoxFuture<'a, Result<OpResponse, String>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(request.clone());
            let tool = request["tool"].as_str().unwrap();
            if let Some(thrown) = self.setting("throws")[tool].as_str() {
                return Err(thrown.into());
            }
            if let Some(error) = self.setting("errors").get(tool) {
                return Ok(OpResponse {
                    ok: false,
                    error: error.as_str().map(String::from),
                    ..Default::default()
                });
            }
            let answer = match tool {
                "list_windows" => json!({ "ok": true, "windows": self.setting("windows") }),
                "get_window_state" => {
                    let one = request["max_tree_nodes"] == json!(1);
                    let first = |list: &Value| if one { json!([list[0]]) } else { list.clone() };
                    let bounds = self.setting("bounds");
                    let mut snapshot = json!({
                        "windowBounds": bounds,
                        "elements": first(&self.notepad["records"]),
                        "treeLines": first(&self.notepad["lines"]),
                    });
                    if self.setting("focus") == json!(true) {
                        snapshot["focusedSummary"] = json!("edit Text Editor");
                    }
                    if request["include_screenshot"] == json!(true)
                        && self.setting("noScreenshot") != json!(true)
                    {
                        let side = |name: &str| bounds[name].as_u64().unwrap() as u32;
                        snapshot["screenshotPngBase64"] =
                            json!(STANDARD.encode(gradient(side("width"), side("height"))));
                    }
                    json!({ "ok": true, "snapshot": snapshot })
                }
                _ if self.setting("actionTakesFocus") == json!(true) => {
                    json!({ "ok": true, "snapshot": { "focusedSummary": "button Save" } })
                }
                _ => json!({ "ok": true, "snapshot": {} }),
            };
            Ok(serde_json::from_value(answer).unwrap())
        })
    }

    fn capture_screen(&self) -> BoxFuture<'_, Result<Vec<u8>, String>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(json!({ "tool": "screenshot" }));
            if let Some(thrown) = self.setting("throws")["screenshot"].as_str() {
                return Err(thrown.into());
            }
            let screen = self.setting("screen");
            Ok(gradient(
                screen[0].as_u64().unwrap() as u32,
                screen[1].as_u64().unwrap() as u32,
            ))
        })
    }
}

/// A picture as its size and the digest of its pixels: Node and Rust compress the same pixels differently.
fn digest(content: &mut Value) {
    for block in content.as_array_mut().unwrap() {
        if block["type"] == json!("image") {
            let png = STANDARD.decode(block["data"].as_str().unwrap()).unwrap();
            let (width, height) = png_size(&png).unwrap();
            let sha256 =
                aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, &decode_png(&png).unwrap());
            let hex: String = sha256.as_ref().iter().map(|b| format!("{b:02x}")).collect();
            *block = json!({ "type": "image", "mimeType": block["mimeType"], "size": [width, height], "sha256": hex });
        }
    }
}

fn temp_dir(index: usize) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("perch-replay-{}-{index}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Numbers compare by value: 7 and 7.0 are the same to the desktop program.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|other| same(v, other)))
        }
        _ => a == b,
    }
}

async fn replay(index: usize, scenario: &Value) -> Vec<String> {
    let name = scenario["name"].as_str().unwrap();
    let dir = temp_dir(index);
    let dir_text = dir.to_str().unwrap().to_string();
    for (file, content) in scenario["files"].as_object().into_iter().flatten() {
        let content = content.as_str().unwrap();
        let bytes = match content.strip_prefix("text:") {
            Some(text) => text.as_bytes().to_vec(),
            None => std::fs::read(
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/golden")
                    .join(content),
            )
            .unwrap(),
        };
        std::fs::write(dir.join(file), bytes).unwrap();
    }
    let prepare = |changes: &Value| swap(&with_fixtures(changes), "$DIR", &dir_text);
    let merge = |into: &Mutex<Map<String, Value>>, changes: &Value| {
        let mut into = into.lock().unwrap();
        for (k, v) in changes.as_object().into_iter().flatten() {
            into.insert(k.clone(), v.clone());
        }
    };

    let windows = scenario["backend"] == json!("windows");
    let calls: Calls = Arc::default();
    let answers = Arc::new(Mutex::new(Map::new()));
    merge(
        &answers,
        &json!({ "list_windows": { "windows": [{ "window_id": 7, "app_id": "app", "pid": 1 }] } }),
    );
    merge(&answers, &prepare(&scenario["answers"]));
    let settings = Arc::new(Mutex::new(Map::new()));
    merge(
        &settings,
        &json!({
            "bounds": { "x": 100, "y": 50, "width": 800, "height": 600 },
            "screen": [640, 360],
            "windows": [{ "app": "Notepad", "id": 4242, "title": "Untitled - Notepad" }],
            "errors": {},
            "throws": {},
        }),
    );
    merge(&settings, &scenario["runtime"]);
    let backend: Arc<dyn Backend> = if windows {
        let runtime = FakeRuntime {
            settings: settings.clone(),
            notepad: golden("notepad.json"),
            calls: calls.clone(),
        };
        Arc::new(Windows::new(Arc::new(runtime)))
    } else {
        Arc::new(FakeLinux {
            answers: answers.clone(),
            calls: calls.clone(),
        })
    };
    let ctx = Ctx { backend };
    let mut session = Session::default();

    let mut problems = Vec::new();
    for (i, step) in scenario["steps"].as_array().unwrap().iter().enumerate() {
        merge(&answers, &prepare(&step["answers"]));
        merge(&settings, &step["runtime"]);
        let Some(call) = step["call"].as_str() else {
            continue;
        };
        calls.lock().unwrap().clear();
        let args = swap(&step["args"], "$DIR", &dir_text);
        let mut result = tools::call(&ctx, &mut session, call, &args).await.to_json();
        if windows {
            digest(&mut result["content"]);
        }
        let got = swap(&result, &dir_text, "$DIR");
        let sent = swap(
            &Value::from(calls.lock().unwrap().clone()),
            &dir_text,
            "$DIR",
        );

        let mut want = step["result"].clone();
        for block in want["content"].as_array_mut().unwrap() {
            if let Some(text) = block["text"].as_str() {
                let mut text = text.to_string();
                for (theirs, ours) in DEVIATIONS {
                    text = text.replace(theirs, ours);
                }
                block["text"] = json!(text);
            }
        }
        let label = format!("{name} · step {i} · {call} {}", step["args"]);
        let invalid = want["content"][0]["text"]
            .as_str()
            .is_some_and(|t| t.starts_with(INVALID));
        if invalid {
            let prefix = format!("{INVALID}{call}: ");
            let refused = got["isError"] == json!(true)
                && got["content"][0]["text"]
                    .as_str()
                    .is_some_and(|t| t.starts_with(&prefix));
            if !refused {
                problems.push(format!(
                    "{label}\n  want a refusal starting: {prefix}\n  got:  {got}"
                ));
            }
        } else if got != want {
            problems.push(format!("{label}\n  want: {want}\n  got:  {got}"));
        }
        if !same(&sent, &step["backend"]) {
            problems.push(format!(
                "{label}\n  want sent: {}\n  sent:      {sent}",
                step["backend"]
            ));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    problems
}

#[tokio::test]
async fn every_recorded_answer_replays() {
    let transcripts = golden("transcripts.json");
    let mut problems = Vec::new();
    let mut calls = 0;
    for (index, scenario) in transcripts.as_array().unwrap().iter().enumerate() {
        calls += scenario["steps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s["call"].is_string())
            .count();
        problems.extend(replay(index, scenario).await);
    }
    assert!(calls > 200, "only {calls} recorded calls");
    assert!(
        problems.is_empty(),
        "{} of {calls} calls differ:\n\n{}",
        problems.len(),
        problems.join("\n\n")
    );
}
