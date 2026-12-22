//! The parts of computer-use-linux's answers perch reads. Everything else is ignored,
//! so new upstream fields never break perch; a field of another type fails the parse loudly.

use serde::Deserialize;
use serde_json::Value;

/// Reads an answer as `T`, or says that the desktop program answered something else.
pub fn parse<T: for<'de> Deserialize<'de>>(data: &Value, what: &str) -> Result<T, String> {
    T::deserialize(data)
        .map_err(|e| format!("perch did not understand the desktop program's {what} answer: {e}"))
}

#[derive(Debug, Clone, Deserialize)]
pub struct Window {
    pub window_id: f64,
    pub app_id: Option<String>,
    pub title: Option<String>,
    pub pid: Option<f64>,
    pub focused: Option<bool>,
    pub hidden: Option<bool>,
    /// A name or a number.
    pub workspace: Option<Value>,
}

/// `list_windows`: when listing fails it still answers, with no windows and the reason in `error`.
#[derive(Debug, Deserialize)]
pub struct WindowList {
    pub windows: Vec<Window>,
    pub error: Option<String>,
    pub permissions_hint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Text {
    pub content: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct NodeValue {
    pub text: Option<String>,
    pub current: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct TreeNode {
    pub index: i64,
    pub parent_index: Option<i64>,
    pub role: String,
    pub name: Option<String>,
    pub states: Option<Vec<String>>,
    /// Action names, first is the primary one.
    pub actions: Option<Vec<String>>,
    pub text: Option<Text>,
    pub value: Option<NodeValue>,
    /// perch's own, from backends that get an element as a line of text (macOS): shown as it
    /// is, in place of the role and name.
    pub line: Option<String>,
    /// The accessibility object behind the element (Linux), the same in every read while it lives.
    pub object_ref: Option<String>,
    /// perch's own, from the macOS and Windows backends: what tells the element from others,
    /// its states and values aside.
    pub identity: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Spill {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct AppState {
    pub snapshot_id: Option<String>,
    pub accessibility_tree: Option<Vec<TreeNode>>,
    pub accessibility_tree_spill: Option<Spill>,
    pub accessibility_tree_truncated: Option<bool>,
    /// Set when the inline tree holds only its leading nodes; with no spill file, the rest is lost.
    pub accessibility_tree_partial: Option<bool>,
    pub accessibility_error: Option<String>,
    pub window_error: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ScreenshotMeta {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub file_path: Option<String>,
    /// Warnings computer-use-linux puts in the caption; the agent should hear them.
    pub clipboard_note: Option<String>,
    pub off_screen_note: Option<String>,
    pub window_off_screen: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct Readiness {
    pub can_build_accessibility_tree: bool,
    pub can_send_development_input: bool,
    pub can_query_windows: bool,
    pub blockers: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Doctor {
    pub readiness: Readiness,
    /// perch's own additions, from backends that translate (Windows): shown as they are.
    pub notes: Option<Vec<String>>,
    pub setup_hint: Option<String>,
}
