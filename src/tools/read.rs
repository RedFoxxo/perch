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
    session.trees.remove(&key(window));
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
    let spilled = state.accessibility_tree_spill.is_some();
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
        let elements = nodes
            .iter()
            .map(|n| {
                // Elements often share a role and a name (a "Delete" per row): the backend's
                // own identity tells them apart.
                let own = n.identity.clone().or_else(|| n.object_ref.clone());
                (n.index, (n.role.clone(), n.name.clone(), own))
            })
            .collect();
        session.snapshot = Some(Snapshot {
            window,
            id,
            actions,
            elements,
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
    let tree = if state.accessibility_tree_truncated == Some(true) {
        format!("{tree}\n(the tree was cut short: the window has more elements)")
    } else if state.accessibility_tree_partial == Some(true) && !spilled {
        // The desktop program could not write the rest to its file: what is here is all there is.
        format!(
            "{tree}\n(the tree was cut short: the rest could not be saved to a file, which usually means a full or unwritable XDG_RUNTIME_DIR or /tmp)"
        )
    } else {
        tree
    };
    session.trees.insert(key(window), tree.clone());
    Ok(text(tree, Vec::new()))
}

/// The window's tree after an action: only what changed since the tree perch last sent
/// for it, when that is all the agent needs, else the whole tree as `window` gives it.
pub async fn window_after(
    window: f64,
    ctx: &Ctx,
    session: &mut Session,
) -> Result<ToolResult, String> {
    let before = session.trees.remove(&key(window));
    let res = self::window(window, ctx, session).await?;
    let now = session.trees.get(&key(window));
    match (before, now) {
        (Some(before), Some(now)) if !res.is_error => Ok(match changes(&before, now) {
            Some(changed) => text(changed, Vec::new()),
            None => res,
        }),
        _ => Ok(res),
    }
}

/// A line without its e-ref: `  [e14 button "Save"]` is `  [button "Save"]`.
fn bare(line: &str) -> String {
    let Some(at) = line.find("[e") else {
        return line.to_string();
    };
    let rest = &line[at + 2..];
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 || !rest[digits..].starts_with(' ') {
        return line.to_string();
    }
    format!("{}[{}", &line[..at], &rest[digits + 1..])
}

/// What changed from one tree to the next as one block, after the line it follows, when
/// every line around it is the same with the same e-ref. `None` when the whole tree says
/// it better: an unchanged line's e-ref moved, or the change is no shorter than the tree.
fn changes(before: &str, now: &str) -> Option<String> {
    if before == now {
        return Some("The tree did not change.".into());
    }
    let (old, new): (Vec<&str>, Vec<&str>) = (before.lines().collect(), now.lines().collect());
    let same = |a: &str, b: &str| bare(a) == bare(b);
    let mut start = 0;
    while start < old.len() && start < new.len() && same(old[start], new[start]) {
        start += 1;
    }
    let mut end = 0;
    while end < old.len() - start
        && end < new.len() - start
        && same(old[old.len() - 1 - end], new[new.len() - 1 - end])
    {
        end += 1;
    }
    // An unchanged line with another e-ref: the agent's refs would point elsewhere.
    let moved = (0..start).any(|i| old[i] != new[i])
        || (1..=end).any(|i| old[old.len() - i] != new[new.len() - i]);
    let (gone, came) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    if moved {
        return None;
    }
    let mut out = vec![
        "Changed since the last read (other lines and their e-refs are as they were):".to_string(),
    ];
    let anchor = |at: usize| match at {
        0 => "at the top:".to_string(),
        _ => format!("after {}:", new[at - 1].trim_start()),
    };
    if gone.len() == came.len() {
        // Line for line, as a selection or a state moves: only the lines that differ.
        let mut last = None;
        for (i, (was, is)) in gone.iter().zip(came).enumerate() {
            if was == is {
                continue;
            }
            // The same element under another e-ref: the agent's ref would point elsewhere.
            if bare(was) == bare(is) {
                return None;
            }
            if last.is_none_or(|l| l + 1 != i) {
                out.push(anchor(start + i));
            }
            out.push(format!("- {was}"));
            out.push(format!("+ {is}"));
            last = Some(i);
        }
    } else {
        out.push(anchor(start));
        out.extend(gone.iter().map(|l| format!("- {l}")));
        out.extend(came.iter().map(|l| format!("+ {l}")));
    }
    let out = out.join("\n");
    // Most of the tree changed: the whole tree is no longer and reads better.
    (out.len() < now.len()).then_some(out)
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
    let off_screen = meta.off_screen_note.filter(|n| !n.is_empty()).or_else(|| {
        (meta.window_off_screen == Some(true)).then(|| "The window is partly off screen.".into())
    });
    let notes: Vec<String> = [off_screen, meta.clipboard_note]
        .into_iter()
        .flatten()
        .filter(|n| !n.is_empty())
        .collect();
    let notes: String = notes.iter().map(|n| format!(" {n}")).collect();
    Ok(match meta.file_path.filter(|p| !p.is_empty()) {
        Some(path) => text(format!("Saved {path} ({size}).{how}{notes}"), res.images),
        None => text(format!("{size}.{how}{notes}"), res.images),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BackendResult, BoxFuture, parse_result};
    use std::sync::Arc;

    /// Answers each tool with one JSON text, as computer-use-linux does.
    struct Answers(Vec<(&'static str, Value)>);

    impl Backend for Answers {
        fn call<'a>(
            &'a self,
            tool: &'a str,
            _args: Value,
        ) -> BoxFuture<'a, Result<BackendResult, String>> {
            let answer = self
                .0
                .iter()
                .find(|(name, _)| *name == tool)
                .map(|(_, a)| a);
            let result = json!({ "content": [{ "type": "text", "text": answer.expect("tool answered").to_string() }] });
            Box::pin(async move { Ok(parse_result(&result)) })
        }
    }

    fn ctx(tool: &'static str, answer: Value) -> Ctx {
        Ctx {
            backend: Arc::new(Answers(vec![(tool, answer)])),
        }
    }

    fn node(index: i64, name: &str) -> Value {
        json!({ "index": index, "role": "button", "name": name, "states": ["showing", "enabled"] })
    }

    fn text_of(result: &ToolResult) -> String {
        match &result.content[0] {
            super::super::Content::Text(t) => t.clone(),
            _ => panic!("not text"),
        }
    }

    #[tokio::test]
    async fn a_tree_cut_short_with_no_file_to_hold_the_rest_says_so() {
        let state = |partial: bool, spill: Option<&str>| {
            let mut state = json!({
                "snapshot_id": "s1",
                "accessibility_tree": [node(1, "Save")],
                "accessibility_tree_partial": partial,
            });
            if let Some(path) = spill {
                state["accessibility_tree_spill"] = json!({ "path": path });
            }
            state
        };
        let read = async |state: Value| {
            let mut session = Session::default();
            window(7.0, &ctx("get_app_state", state), &mut session).await
        };
        let cut = text_of(&read(state(true, None)).await.unwrap());
        assert!(cut.starts_with("[e1 button \"Save\"]"), "{cut}");
        assert!(
            cut.contains("(the tree was cut short: the rest could not be saved"),
            "{cut}"
        );
        let whole = text_of(&read(state(false, None)).await.unwrap());
        assert_eq!(whole, "[e1 button \"Save\"]");
        // A file that cannot be read is an error, not a silently short tree.
        let error = read(state(true, Some("/nonexistent/perch-tree.json")))
            .await
            .unwrap_err();
        assert!(
            error.contains("could not read the window's tree from /nonexistent/perch-tree.json"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_screenshot_passes_on_the_warnings_of_the_desktop_program() {
        let caption = |extra: Value| {
            let mut caption = json!({ "width": 800, "height": 600, "scale": 1 });
            caption
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            caption
        };
        let shot = async |extra: Value| {
            let mut session = Session::default();
            let result = screenshot(
                Some(7.0),
                1024.0,
                None,
                &ctx("screenshot", caption(extra)),
                &mut session,
            )
            .await
            .unwrap();
            text_of(&result)
        };
        assert_eq!(
            shot(json!({})).await,
            "800×600 px. act_window click [x, y] takes pixels of this image."
        );
        assert_eq!(
            shot(json!({ "clipboard_note": "The clipboard was replaced.", "window_off_screen": true, "off_screen_note": "Window is off screen." })).await,
            "800×600 px. act_window click [x, y] takes pixels of this image. Window is off screen. The clipboard was replaced."
        );
        assert_eq!(
            shot(json!({ "window_off_screen": true })).await,
            "800×600 px. act_window click [x, y] takes pixels of this image. The window is partly off screen."
        );
    }

    /// A folder of 20 files, the first one selected; `extra` adds a 21st after the last.
    fn files(selected: usize, extra: bool) -> String {
        let mut lines = vec![
            "[e1 window \"Files\"]".to_string(),
            "  [e2 list \"Files\"]".to_string(),
        ];
        for i in 0..20 {
            let on = if i == selected { " selected" } else { "" };
            lines.push(format!("    [e{} list item \"file-{i}.txt\"{on}]", i + 3));
        }
        let mut next = 23;
        if extra {
            lines.push(format!("    [e{next} list item \"new.txt\"]"));
            next += 1;
        }
        lines.push(format!("  [e{next} button \"Back\"]"));
        lines.join("\n")
    }

    #[test]
    fn after_an_action_only_the_lines_that_changed_come_back() {
        assert_eq!(
            changes(&files(0, false), &files(1, false)).unwrap(),
            "Changed since the last read (other lines and their e-refs are as they were):\nafter [e2 list \"Files\"]:\n-     [e3 list item \"file-0.txt\" selected]\n+     [e3 list item \"file-0.txt\"]\n-     [e4 list item \"file-1.txt\"]\n+     [e4 list item \"file-1.txt\" selected]"
        );
        // Far apart: each changed line after its own line, the ones between left out.
        assert_eq!(
            changes(&files(0, false), &files(10, false)).unwrap(),
            "Changed since the last read (other lines and their e-refs are as they were):\nafter [e2 list \"Files\"]:\n-     [e3 list item \"file-0.txt\" selected]\n+     [e3 list item \"file-0.txt\"]\nafter [e12 list item \"file-9.txt\"]:\n-     [e13 list item \"file-10.txt\"]\n+     [e13 list item \"file-10.txt\" selected]"
        );
        let same = files(0, false);
        assert_eq!(changes(&same, &same).unwrap(), "The tree did not change.");
    }

    #[test]
    fn the_whole_tree_comes_back_when_refs_moved_or_most_of_it_changed() {
        // A file appeared and the Back button's e-ref moved: old refs would point elsewhere.
        assert_eq!(changes(&files(0, false), &files(0, true)), None);
        // Another folder: nearly every line is new.
        let other = "[e1 window \"Files\"]\n  [e2 list \"Files\"]\n    [e3 list item \"x\"]";
        assert_eq!(changes(&files(0, false), other), None);
    }
}
