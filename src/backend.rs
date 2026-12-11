//! What perch needs from the program that does the real work. Tools call it with
//! computer-use-linux's tool names and argument shapes; other platforms translate
//! (`windows.rs`).

use std::pin::Pin;

use serde_json::Value;

use crate::js;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub data: String,
    pub mime_type: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackendResult {
    /// False when the server flagged an error or its JSON answer says `ok: false`.
    pub ok: bool,
    /// The parsed JSON of the first text block, or its raw text when it is not JSON.
    pub data: Value,
    /// The server's whole `message` (or its text): failures need its recovery hint, which often comes last.
    pub message: String,
    pub images: Vec<Image>,
    /// Shown after a step that worked, e.g. that keys went in the background.
    pub note: Option<String>,
}

pub trait Backend: Send + Sync {
    /// `Err` when the desktop program could not be reached or answered nonsense: the
    /// call may or may not have run.
    fn call<'a>(
        &'a self,
        tool: &'a str,
        args: Value,
    ) -> BoxFuture<'a, Result<BackendResult, String>>;

    /// Focused keys go to `window_id` with `focused: true`, and the backend brings that
    /// window forward itself right before sending, instead of perch checking which
    /// window has the focus.
    fn focused_input_by_window(&self) -> bool {
        false
    }

    /// Drags take window-relative points from the window's screenshot, not whole-screen ones.
    fn drag_in_window(&self) -> bool {
        false
    }
}

/// Whether an answer worked, and why not. Some tools give the reason in `error` (and a
/// hint in `permissions_hint`) instead of `message`. `None` when the answer has another shape.
fn outcome(data: &Value) -> Option<(Option<bool>, [Option<&str>; 3])> {
    let object = data.as_object()?;
    let ok = match object.get("ok") {
        None => None,
        Some(Value::Bool(ok)) => Some(*ok),
        Some(_) => return None,
    };
    let mut said = [None; 3];
    for (slot, key) in said
        .iter_mut()
        .zip(["message", "error", "permissions_hint"])
    {
        *slot = match object.get(key) {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => return None,
        };
    }
    Some((ok, said))
}

/// Turns an MCP tool answer into a `BackendResult`.
pub fn parse_result(result: &Value) -> BackendResult {
    let content = result.get("content").and_then(Value::as_array);
    let blocks = || content.into_iter().flatten();
    let kind = |c: &Value, k: &str| c.get("type").and_then(Value::as_str) == Some(k);
    let text = blocks()
        .find(|c| kind(c, "text"))
        .and_then(|c| c.get("text")?.as_str())
        .unwrap_or("");
    let data = serde_json::from_str(text).unwrap_or_else(|_| Value::from(text));
    let flagged = result.get("isError").and_then(Value::as_bool) == Some(true);
    let outcome = outcome(&data);
    let failed = flagged || matches!(outcome, Some((Some(false), _)));
    let said = outcome.map(|(_, said)| said).unwrap_or_default();
    // A failure's reason may be in `error` and `permissions_hint` instead of `message`.
    let reason = if failed {
        let parts: Vec<&str> = said
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        parts.join(" ")
    } else {
        said[0].unwrap_or("").to_string()
    };
    let message = if reason.is_empty() {
        data.as_str().unwrap_or("")
    } else {
        &reason
    };
    let images = blocks()
        .filter(|c| kind(c, "image"))
        .filter_map(|c| {
            let data = c.get("data")?.as_str().filter(|d| !d.is_empty())?;
            let mime = c
                .get("mimeType")
                .and_then(Value::as_str)
                .unwrap_or("image/png");
            Some(Image {
                data: data.into(),
                mime_type: mime.into(),
            })
        })
        .collect();
    BackendResult {
        ok: !failed,
        message: js::trim(message).to_string(),
        data,
        images,
        note: None,
    }
}

/// A step that worked, with what it answers.
pub fn done(data: Value, note: Option<String>) -> BackendResult {
    BackendResult {
        ok: true,
        data,
        message: String::new(),
        images: Vec::new(),
        note,
    }
}

/// A step the desktop program, or the backend, refused.
pub fn failed(message: impl Into<String>) -> BackendResult {
    BackendResult {
        ok: false,
        data: Value::Null,
        message: message.into(),
        images: Vec::new(),
        note: None,
    }
}

/// The file a screenshot is to be saved in, if any, refused before anything is captured
/// unless it is an absolute path ending in .png.
pub fn screenshot_file(args: &Value) -> Result<Option<&str>, BackendResult> {
    let Some(file) = args["screenshot_file_path"].as_str() else {
        return Ok(None);
    };
    let path = std::path::Path::new(file);
    let png = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if !path.is_absolute() || !png {
        return Err(failed(format!(
            "file must be a new absolute path ending in .png, not {file}."
        )));
    }
    Ok(Some(file))
}

/// A captured PNG shrunk to `max_width`, as an image or saved in `file`. `unit_width` is the
/// width of what was captured in the units the backend's points use: act_window divides
/// image pixels by the scale to get them.
pub fn screenshot_answer(
    png: Vec<u8>,
    unit_width: f64,
    args: &Value,
    file: Option<&str>,
) -> Result<BackendResult, String> {
    let max_edge = args["max_width"].as_f64().unwrap_or(1024.0);
    let fit = crate::png::fit_png(png, max_edge)?;
    let mut meta = serde_json::json!({ "width": fit.width, "height": fit.height, "scale": f64::from(fit.width) / unit_width });
    let Some(file) = file else {
        use base64::Engine;
        let image = Image {
            data: base64::engine::general_purpose::STANDARD.encode(&fit.png),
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
            meta["file_path"] = serde_json::json!(file);
            Ok(done(meta, None))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(failed(format!(
            "could not save {file}: the file already exists"
        ))),
        Err(e) => Ok(failed(format!("could not save {file}: {e}"))),
    }
}

/// For platforms perch has no backend for yet.
pub struct Unsupported(pub &'static str);

impl Backend for Unsupported {
    fn call<'a>(
        &'a self,
        _tool: &'a str,
        _args: Value,
    ) -> BoxFuture<'a, Result<BackendResult, String>> {
        Box::pin(async move {
            Ok(BackendResult {
                ok: false,
                data: Value::Null,
                message: format!("perch: desktop control on {} is not available yet.", self.0),
                images: Vec::new(),
                note: None,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn treats_ok_false_as_a_failure_and_keeps_the_whole_message() {
        let text =
            json!({ "ok": false, "message": "click was not sent: stale. Call get_app_state." })
                .to_string();
        let r = parse_result(&json!({ "content": [{ "type": "text", "text": text }] }));
        assert!(!r.ok);
        assert_eq!(r.message, "click was not sent: stale. Call get_app_state.");
    }

    #[test]
    fn treats_is_error_as_a_failure_even_without_json_and_passes_images_on() {
        let r = parse_result(&json!({ "isError": true, "content": [
            { "type": "image", "data": "AAA", "mimeType": "image/png" },
            { "type": "text", "text": "boom" },
        ] }));
        assert!(!r.ok);
        assert_eq!(r.message, "boom");
        assert_eq!(
            r.images,
            [Image {
                data: "AAA".into(),
                mime_type: "image/png".into()
            }]
        );
    }
}
