//! A window's accessibility tree as compact text, one element per line, indented by
//! nesting (one space a level for macOS, two elsewhere): `[e34 button "Open Parent"]`. Elements that are off screen, and unnamed
//! containers, are left out; their children move up a level.

use std::collections::HashMap;

use crate::js;
use crate::upstream::TreeNode;

/// Roles worth listing even without a name: you can act on them.
const INTERACTIVE: [&str; 23] = [
    "button",
    "toggle button",
    "radio button",
    "check box",
    "menu item",
    "check menu item",
    "radio menu item",
    "combo box",
    "entry",
    "text",
    "password text",
    "spin button",
    "slider",
    "link",
    "page tab",
    "tree item",
    // UI Automation's control types, as windows.rs names them.
    "edit",
    "document",
    "hyperlink",
    "list item",
    "tab item",
    "split button",
    "spinner",
];
/// States shown in a line; the common ones (enabled, visible, focusable…) are implied.
const SHOWN_STATES: [&str; 6] = [
    "checked", "selected", "focused", "expanded", "editable", "pressed",
];
/// Characters of an element's text or value shown; an editor's whole document would flood the context.
const MAX_TEXT: usize = 1000;

fn quoted(s: &str) -> String {
    let length = js::units(s);
    if length <= MAX_TEXT {
        return js::quote(s);
    }
    let mut cut = js::quote_start(s, MAX_TEXT);
    cut.insert(cut.len() - 1, '…');
    format!("{cut} ({} more characters)", length - MAX_TEXT)
}

struct Walk<'a> {
    children: HashMap<Option<i64>, Vec<&'a TreeNode>>,
    /// One level of nesting: two spaces, one for macOS's trees, which nest deeper.
    indent: &'static str,
    lines: Vec<String>,
    hidden: usize,
}

impl Walk<'_> {
    /// The element and everything under it.
    fn subtree_size(&self, node: &TreeNode) -> usize {
        1 + self
            .children
            .get(&Some(node.index))
            .into_iter()
            .flatten()
            .map(|child| self.subtree_size(child))
            .sum::<usize>()
    }

    fn visit(&mut self, node: &TreeNode, depth: usize) {
        let has = |state: &str| node.states.iter().flatten().any(|s| s == state);
        if node.role != "application" && node.role != "frame" && !has("showing") {
            self.hidden += self.subtree_size(node);
            return;
        }
        let name = node.name.as_deref().filter(|n| !n.is_empty());
        let text = node
            .text
            .as_ref()
            .and_then(|t| t.content.as_deref())
            .filter(|t| !t.is_empty() && Some(*t) != name);
        let shown = node.role != "application"
            && (node.line.is_some()
                || name.is_some()
                || text.is_some()
                || has("editable")
                || INTERACTIVE.contains(&node.role.as_str()));
        let mut next = depth;
        if shown {
            let mut line = format!("{}[e{} ", self.indent.repeat(depth), node.index);
            match (&node.line, name) {
                (Some(described), _) => line.push_str(described),
                (None, Some(name)) => {
                    line.push_str(&node.role);
                    line.push(' ');
                    line.push_str(&js::quote(name));
                }
                (None, None) => line.push_str(&node.role),
            }
            // Toolkits drop both for a disabled control; a page tab can be enabled without being sensitive.
            if !has("enabled") && !has("sensitive") {
                line.push_str(" disabled");
            }
            for state in SHOWN_STATES {
                if has(state) {
                    line.push(' ');
                    line.push_str(state);
                }
            }
            line.push(']');
            if let Some(text) = text {
                line.push(' ');
                line.push_str(&quoted(text));
            }
            match &node.value {
                Some(v) if v.text.as_deref().is_some_and(|t| !t.is_empty()) => {
                    line.push_str(" = ");
                    line.push_str(&quoted(v.text.as_deref().unwrap_or_default()));
                }
                Some(v) => {
                    if let Some(current) = v.current {
                        line.push_str(" = ");
                        line.push_str(&js::num(current));
                    }
                }
                None => {}
            }
            self.lines.push(line);
            next = depth + 1;
        }
        for child in self
            .children
            .get(&Some(node.index))
            .cloned()
            .unwrap_or_default()
        {
            self.visit(child, next);
        }
    }
}

pub fn format_tree(nodes: &[TreeNode]) -> String {
    let known: std::collections::HashSet<i64> = nodes.iter().map(|n| n.index).collect();
    let mut children: HashMap<Option<i64>, Vec<&TreeNode>> = HashMap::new();
    for node in nodes {
        // A parent the server left out of the list counts as the root.
        let parent = node.parent_index.filter(|p| known.contains(p));
        children.entry(parent).or_default().push(node);
    }
    let roots = children.get(&None).cloned().unwrap_or_default();
    let indent = if nodes.iter().any(|n| n.line.is_some()) {
        " "
    } else {
        "  "
    };
    let mut walk = Walk {
        children,
        indent,
        lines: Vec::new(),
        hidden: 0,
    };
    for root in roots {
        walk.visit(root, 0);
    }
    if walk.hidden > 0 {
        walk.lines
            .push(format!("({} off-screen elements left out)", walk.hidden));
    }
    walk.lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thunar's full tree as computer-use-linux returned it (145 nodes, 42.8 KB of JSON).
    const THUNAR: &str = include_str!("../tests/golden/thunar-tree-full.json");

    #[test]
    fn lists_what_the_agent_can_act_on_nested_and_without_the_rest() {
        let nodes: Vec<TreeNode> = serde_json::from_str(THUNAR).unwrap();
        let out = format_tree(&nodes);
        for line in [
            "[e34 button \"Open Parent\"]",
            "[e32 button \"Back\" disabled]",
            "[e61 text editable] \"/tmp/test-folder/\"",
            "[e24 menu \"Edit\"]",
        ] {
            assert!(out.contains(line), "{line}");
        }
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines[0], "[e1 frame \"test-folder - Thunar\"]");
        assert!(lines.contains(&"  [e34 button \"Open Parent\"]"));
        // Unnamed containers and what is not showing are left out, and counted.
        assert!(!out.contains("[e63 "));
        assert!(!out.contains("Empty Trash"));
        assert!(
            lines
                .last()
                .unwrap()
                .ends_with(" off-screen elements left out)")
        );
        // A small fraction of the JSON tree.
        assert!(out.len() < THUNAR.len() / 10);
    }

    #[test]
    fn shows_an_element_described_as_a_line_as_it_is_with_its_states() {
        let nodes: Vec<TreeNode> = serde_json::from_str(
            r#"[
                { "index": 0, "role": "", "line": "standard window Notes", "states": ["enabled", "showing"] },
                { "index": 1, "parent_index": 0, "role": "", "line": "button Save", "states": ["showing"] },
                { "index": 2, "parent_index": 0, "role": "", "line": "text field Title, Value: Shopping", "states": ["enabled", "showing", "editable"], "text": { "content": "milk" } }
            ]"#,
        )
        .unwrap();
        assert_eq!(
            format_tree(&nodes),
            "[e0 standard window Notes]\n [e1 button Save disabled]\n [e2 text field Title, Value: Shopping editable] \"milk\""
        );
    }

    #[test]
    fn counts_every_element_under_a_hidden_one() {
        let nodes: Vec<TreeNode> = serde_json::from_str(
            r#"[
                { "index": 0, "role": "frame", "name": "Files", "states": ["showing"] },
                { "index": 1, "parent_index": 0, "role": "panel", "name": "Sidebar", "states": [] },
                { "index": 2, "parent_index": 1, "role": "button", "name": "Home", "states": ["showing"] },
                { "index": 3, "parent_index": 1, "role": "button", "name": "Trash", "states": ["showing"] }
            ]"#,
        )
        .unwrap();
        assert_eq!(
            format_tree(&nodes),
            "[e0 frame \"Files\" disabled]\n(3 off-screen elements left out)"
        );
    }

    #[test]
    fn returns_nothing_for_a_window_without_a_tree() {
        let nodes: Vec<TreeNode> =
            serde_json::from_str(r#"[{ "index": 0, "role": "application", "name": "xcalc" }]"#)
                .unwrap();
        assert_eq!(format_tree(&nodes), "");
    }
}
