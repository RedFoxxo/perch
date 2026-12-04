//! The `read_` tools: they look, and remember what the next `act_window` needs.

use serde_json::{Map, Value, json};

use super::{Ctx, Screenshot, Session, Snapshot, ToolResult, failure, key, text};
use crate::backend::Backend;
use crate::js;
use crate::tree::format_tree;
use crate::upstream::{self, AppState, Doctor, ScreenshotMeta, TreeNode, Window, WindowList};

/// The window list, or (inside) why it can't be had: the server answers a failed
/// listing with no windows and an `error`.
pub async fn list_windows(ctx: &Ctx) -> Result<Result<Vec<Window>, String>, String> {
    let res = ctx.backend.call("list_windows", json!({})).await?;
    if !res.ok {
        return Ok(Err(if res.message.is_empty() {
            "could not list windows.".into()
        } else {
            res.message
        }));
    }
    let list: WindowList = upstream::parse(&res.data, "list_windows")?;
    Ok(match list.error.filter(|e| !e.is_empty()) {
        Some(error) => Err(match list.permissions_hint.filter(|h| !h.is_empty()) {
            Some(hint) => format!("{error} {hint}"),
            None => error,
        }),
        None => Ok(list.windows),
    })
}

pub async fn windows(ctx: &Ctx, session: &mut Session) -> Result<ToolResult, String> {
    let windows = match list_windows(ctx).await? {
        Ok(windows) => windows,
        Err(error) => return Ok(failure(format!("Could not list windows: {error}"))),
    };
    if windows.is_empty() {
        session.windows.clear();
        return Ok(text("No windows.", Vec::new()));
    }
    let lines: Vec<String> = windows
        .iter()
        .map(|w| {
            let mut line = format!(
                "{} {} {}",
                js::num(w.window_id),
                w.app_id.as_deref().unwrap_or("?"),
                js::quote(w.title.as_deref().unwrap_or(""))
            );
            if w.focused == Some(true) {
                line.push_str(" focused");
            }
            if w.hidden == Some(true) {
                line.push_str(" hidden");
            }
            match &w.workspace {
                Some(Value::String(name)) => line.push_str(&format!(" workspace {name}")),
                Some(Value::Number(n)) => line.push_str(&format!(
                    " workspace {}",
                    js::num(n.as_f64().unwrap_or(0.0))
                )),
                _ => {}
            }
            line
        })
        .collect();
    session.windows = windows.into_iter().map(|w| (key(w.window_id), w)).collect();
    Ok(text(lines.join("\n"), Vec::new()))
}

/// Reads one window's tree, remembers its snapshot, and returns it as compact text.
pub async fn window(window: f64, ctx: &Ctx, session: &mut Session) -> Result<ToolResult, String> {
    let args = json!({ "window_id": js::number(window), "include_screenshot": false });
    let res = ctx.backend.call("get_app_state", args).await?;
    if !res.ok {
        return Ok(failure(if res.message.is_empty() {
            "Could not read the window."
        } else {
            &res.message
        }));
    }
    let state: AppState = upstream::parse(&res.data, "get_app_state")?;
    // Refs from an earlier read stay valid only until this one replaced the server's tree.
    session.snapshot = None;
    let window_name = js::num(window);
    if let Some(problem) = state
        .window_error
        .or(state.accessibility_error)
        .filter(|p| !p.is_empty())
    {
        return Ok(failure(format!(
            "Could not read window {window_name}: {problem}"
        )));
    }
    // Large trees come back in a file; read it now, the server replaces it on the next read.
    let nodes: Vec<TreeNode> = match state.accessibility_tree_spill {
        Some(spill) => {
            let file = std::fs::read_to_string(&spill.path).map_err(|e| {
                format!("could not read the window's tree from {}: {e}", spill.path)
            })?;
            serde_json::from_str(&file)
                .map_err(|e| format!("perch did not understand the tree in {}: {e}", spill.path))?
        }
        None => state.accessibility_tree.unwrap_or_default(),
    };
    if let Some(id) = state.snapshot_id.filter(|id| !id.is_empty()) {
        let actions = nodes
            .iter()
            .filter_map(|n| Some((n.index, n.actions.clone().filter(|a| !a.is_empty())?)))
            .collect();
        session.snapshot = Some(Snapshot {
            window,
            id,
            actions,
        });
    }
    let tree = format_tree(&nodes);
    if tree.is_empty() {
        return Ok(text(
            format!(
                "Window {window_name} shows no buttons or fields to accessibility (old toolkit, Wine, canvas, or accessibility off). \
                 Use read_screenshot, then act_window click [x, y]."
            ),
            Vec::new(),
        ));
    }
    Ok(text(
        if state.accessibility_tree_truncated == Some(true) {
            format!("{tree}\n(the tree was cut short: the window has more elements)")
        } else {
            tree
        },
        Vec::new(),
    ))
}

/// Takes a screenshot of a window (or the whole screen) and remembers its scale for clicks.
pub async fn screenshot(
    window: Option<f64>,
    max_edge: f64,
    file: Option<&str>,
    ctx: &Ctx,
    session: &mut Session,
) -> Result<ToolResult, String> {
    let mut args = Map::new();
    match window {
        Some(window) => args.insert("window_id".into(), js::number(window)),
        None => args.insert("full_screen".into(), json!(true)),
    };
    args.insert("max_width".into(), js::number(max_edge));
    args.insert("max_height".into(), js::number(max_edge));
    if let Some(file) = file.filter(|f| !f.is_empty()) {
        args.insert("screenshot_file_path".into(), json!(file));
    }
    let res = ctx.backend.call("screenshot", Value::Object(args)).await?;
    if !res.ok {
        return Ok(failure(if res.message.is_empty() {
            "Could not take the screenshot."
        } else {
            &res.message
        }));
    }
    let meta: ScreenshotMeta = upstream::parse(&res.data, "screenshot")?;
    session.screenshots.insert(
        window.map(key),
        Screenshot {
            width: meta.width,
            height: meta.height,
            scale: meta.scale,
        },
    );
    let size = format!("{}×{} px", js::num(meta.width), js::num(meta.height));
    let how = if window.is_some() {
        " act_window click [x, y] takes pixels of this image."
    } else {
        ""
    };
    Ok(match meta.file_path.filter(|p| !p.is_empty()) {
        Some(path) => text(format!("Saved {path} ({size}).{how}"), res.images),
        None => text(format!("{size}.{how}"), res.images),
    })
}

/// What `read_status` advises when the desktop program gives no advice of its own.
pub const SETUP_HINT: &str = "https://github.com/agent-sh/computer-use-linux#quick-start (GNOME: perch setup-window-targeting).";

/// What the desktop program says works here, or (inside) why it could not check.
/// `read_status` and `perch doctor` both ask this.
pub async fn doctor(backend: &dyn Backend) -> Result<Result<Doctor, String>, String> {
    let res = backend.call("doctor", json!({})).await?;
    if !res.ok {
        return Ok(Err(if res.message.is_empty() {
            "Could not check the desktop.".into()
        } else {
            res.message
        }));
    }
    upstream::parse(&res.data, "doctor").map(Ok)
}

pub async fn status(ctx: &Ctx) -> Result<ToolResult, String> {
    let Doctor {
        readiness: r,
        notes,
        setup_hint,
    } = match doctor(ctx.backend.as_ref()).await? {
        Ok(doctor) => doctor,
        Err(why) => return Ok(failure(why)),
    };
    let mark = |ok: bool| if ok { '✔' } else { '✘' };
    let mut lines = vec![
        format!(
            "{} buttons and fields (accessibility)",
            mark(r.can_build_accessibility_tree)
        ),
        format!("{} mouse and keyboard", mark(r.can_send_development_input)),
        format!("{} window list", mark(r.can_query_windows)),
    ];
    lines.extend(r.blockers.iter().map(|b| format!("blocked: {b}")));
    lines.extend(notes.unwrap_or_default());
    if !r.blockers.is_empty() {
        lines.push(format!(
            "Setup: {}",
            setup_hint.as_deref().unwrap_or(SETUP_HINT)
        ));
    }
    Ok(text(lines.join("\n"), Vec::new()))
}
