//! Saved dock layouts: `layouts.json`.
//!
//! The file holds each workspace's current dock tree and the user's named
//! layouts. It is versioned, written atomically (a sibling `.tmp` renamed
//! over the target), and read strictly: an unknown version, workspace or
//! panel, a ratio outside (0, 1), a panel placed twice in one tree, or any
//! other surprise is an error, and the app falls back to the default
//! layouts rather than guessing (T94). Only the dock tree is stored, never
//! project state.
//!
//! Format, version 1:
//!
//! ```json
//! { "version": 1,
//!   "workspaces": { "edit": <node>, "color": <node>, ... },
//!   "saved": [ { "name": "Wide bin", "workspace": "edit", "layout": <node> } ] }
//! ```
//!
//! A node is `{"panel": "timeline"}`, a tab group
//! `{"tabs": ["media-bin", "inspector"], "active": 1}` (T95), or
//! `{"split": "row" | "column", "ratio": 0.2, "a": <node>, "b": <node>}`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::app::Workspace;
use crate::dock::{Axis, Node};
use crate::panels::PanelId;

/// The only file version this build reads and writes.
pub const VERSION: u64 = 1;

/// The deepest tree the reader accepts; real layouts are a few levels deep.
const MAX_DEPTH: usize = 32;

/// A layout the user saved under a name, for one workspace.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedLayout {
    pub name: String,
    pub workspace: Workspace,
    pub root: Node,
}

/// Everything `layouts.json` holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutFile {
    pub workspaces: HashMap<Workspace, Node>,
    pub saved: Vec<SavedLayout>,
}

/// Why a layouts file could not be used.
#[derive(Clone, Debug, PartialEq)]
pub enum ReadError {
    /// The file exists but could not be read (permissions, a lock): leave it
    /// alone.
    Io(String),
    /// The file was read but is not a layouts file this build understands.
    Invalid(String),
}

/// `%APPDATA%\FrameForgePro\layouts.json`, beside the app's other per-user
/// data. `None` when the variable is unset; the app then keeps layouts for
/// the session only.
pub fn default_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("FrameForgePro").join("layouts.json"))
}

/// A workspace's stable name in the file. Never rename one.
pub fn workspace_key(workspace: Workspace) -> &'static str {
    match workspace {
        Workspace::Edit => "edit",
        Workspace::Effects => "effects",
        Workspace::Color => "color",
        Workspace::Audio => "audio",
        Workspace::Compositing => "compositing",
        Workspace::Text => "text",
        Workspace::Masking => "masking",
        Workspace::Export => "export",
    }
}

fn workspace_from_key(key: &str) -> Option<Workspace> {
    Workspace::ALL.into_iter().find(|workspace| workspace_key(*workspace) == key)
}

/// A dock tree as JSON.
pub fn node_to_json(node: &Node) -> Value {
    match node {
        Node::Leaf(panel) => json!({ "panel": panel.key() }),
        Node::Tabs { tabs, active } => json!({ "tabs": tabs.iter().map(|panel| panel.key()).collect::<Vec<_>>(), "active": active }),
        Node::Split { axis, ratio, a, b } => json!({
            "split": match axis {
                Axis::Row => "row",
                Axis::Column => "column",
            },
            "ratio": ratio,
            "a": node_to_json(a),
            "b": node_to_json(b),
        }),
    }
}

/// A dock tree from JSON, refusing anything the dock could not lay out.
pub fn tree_from_json(value: &Value) -> Result<Node, String> {
    node_from_json(value, &mut HashSet::new(), 0)
}

fn node_from_json(value: &Value, seen: &mut HashSet<PanelId>, depth: usize) -> Result<Node, String> {
    if depth > MAX_DEPTH {
        return Err("the layout is nested too deeply".to_string());
    }
    let node = value.as_object().ok_or("a layout node is not an object")?;
    if let Some(panel) = node.get("panel") {
        let key = panel.as_str().ok_or("a panel name is not text")?;
        let panel = PanelId::from_key(key).ok_or_else(|| format!("unknown panel \"{key}\""))?;
        if !seen.insert(panel) {
            return Err(format!("panel \"{key}\" appears twice in one layout"));
        }
        return Ok(Node::Leaf(panel));
    }
    if let Some(tabs) = node.get("tabs") {
        let tabs = tabs.as_array().ok_or("a tab group's tabs are not a list")?;
        if tabs.len() < 2 || tabs.len() > MAX_DEPTH {
            return Err(format!("a tab group holds {} panels", tabs.len()));
        }
        let mut panels = Vec::with_capacity(tabs.len());
        for key in tabs {
            let key = key.as_str().ok_or("a panel name is not text")?;
            let panel = PanelId::from_key(key).ok_or_else(|| format!("unknown panel \"{key}\""))?;
            if !seen.insert(panel) {
                return Err(format!("panel \"{key}\" appears twice in one layout"));
            }
            panels.push(panel);
        }
        let active = node.get("active").and_then(Value::as_u64).and_then(|active| usize::try_from(active).ok()).filter(|active| *active < panels.len());
        let active = active.ok_or("a tab group's active tab is not one of its tabs")?;
        return Ok(Node::Tabs { tabs: panels, active });
    }
    let axis = match node.get("split").and_then(Value::as_str) {
        Some("row") => Axis::Row,
        Some("column") => Axis::Column,
        _ => return Err("a layout node is neither a panel nor a row/column split".to_string()),
    };
    let ratio = node
        .get("ratio")
        .and_then(Value::as_f64)
        .filter(|ratio| ratio.is_finite() && *ratio > 0.0 && *ratio < 1.0)
        .ok_or("a split ratio is not between 0 and 1")?;
    let a = node_from_json(node.get("a").ok_or("a split has no \"a\" side")?, seen, depth + 1)?;
    let b = node_from_json(node.get("b").ok_or("a split has no \"b\" side")?, seen, depth + 1)?;
    Ok(Node::Split { axis, ratio: ratio as f32, a: Box::new(a), b: Box::new(b) })
}

/// The whole file as JSON, workspaces in tab order.
pub fn to_json(file: &LayoutFile) -> Value {
    let mut workspaces = Map::new();
    for workspace in Workspace::ALL {
        if let Some(root) = file.workspaces.get(&workspace) {
            workspaces.insert(workspace_key(workspace).to_string(), node_to_json(root));
        }
    }
    let saved: Vec<Value> = file
        .saved
        .iter()
        .map(|saved| json!({ "name": saved.name, "workspace": workspace_key(saved.workspace), "layout": node_to_json(&saved.root) }))
        .collect();
    json!({ "version": VERSION, "workspaces": workspaces, "saved": saved })
}

/// The whole file from JSON.
pub fn from_json(value: &Value) -> Result<LayoutFile, String> {
    let version = value.get("version").and_then(Value::as_u64).ok_or("there is no version number")?;
    if version != VERSION {
        return Err(format!("it is version {version}; this build reads version {VERSION}"));
    }
    let mut file = LayoutFile::default();
    if let Some(workspaces) = value.get("workspaces") {
        let workspaces = workspaces.as_object().ok_or("\"workspaces\" is not an object")?;
        for (key, tree) in workspaces {
            let workspace = workspace_from_key(key).ok_or_else(|| format!("unknown workspace \"{key}\""))?;
            let root = tree_from_json(tree).map_err(|why| format!("{key}: {why}"))?;
            file.workspaces.insert(workspace, root);
        }
    }
    if let Some(saved) = value.get("saved") {
        for entry in saved.as_array().ok_or("\"saved\" is not a list")? {
            let name = entry.get("name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).ok_or("a saved layout has no name")?;
            let workspace = entry
                .get("workspace")
                .and_then(Value::as_str)
                .and_then(workspace_from_key)
                .ok_or_else(|| format!("saved layout \"{name}\" names no known workspace"))?;
            let tree = entry.get("layout").ok_or_else(|| format!("saved layout \"{name}\" has no layout"))?;
            let root = tree_from_json(tree).map_err(|why| format!("saved layout \"{name}\": {why}"))?;
            file.saved.push(SavedLayout { name: name.to_string(), workspace, root });
        }
    }
    Ok(file)
}

/// Read `path`. `Ok(None)` when there is no file yet.
pub fn read(path: &Path) -> Result<Option<LayoutFile>, ReadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => return Err(ReadError::Invalid("it is not UTF-8 text".to_string())),
        Err(error) => return Err(ReadError::Io(error.to_string())),
    };
    let value: Value = serde_json::from_str(&text).map_err(|error| ReadError::Invalid(format!("it is not JSON ({error})")))?;
    from_json(&value).map(Some).map_err(ReadError::Invalid)
}

/// Write `file` to `path` atomically, creating the folder if needed.
pub fn write(path: &Path, file: &LayoutFile) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let text = serde_json::to_string_pretty(&to_json(file)).map_err(std::io::Error::other)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text.as_bytes())?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_layout_round_trips_through_json() {
        let mut file = LayoutFile::default();
        for workspace in Workspace::ALL {
            file.workspaces.insert(workspace, Node::default_for(workspace));
        }
        file.saved.push(SavedLayout { name: "Wide bin".to_string(), workspace: Workspace::Edit, root: Node::editing() });
        let stacked = crate::dock::move_panel(&Node::editing(), PanelId::Inspector, PanelId::MediaBin, crate::dock::Zone::Center).expect("a tab group");
        file.saved.push(SavedLayout { name: "Stacked".to_string(), workspace: Workspace::Edit, root: stacked });
        let text = serde_json::to_string(&to_json(&file)).expect("serialise");
        let back = from_json(&serde_json::from_str(&text).expect("parse")).expect("read back");
        assert_eq!(back, file);
    }

    #[test]
    fn every_panel_and_workspace_key_reads_back() {
        for panel in PanelId::ALL {
            assert_eq!(PanelId::from_key(panel.key()), Some(panel));
        }
        for workspace in Workspace::ALL {
            assert_eq!(workspace_from_key(workspace_key(workspace)), Some(workspace));
        }
    }

    #[test]
    fn a_tree_the_dock_could_not_lay_out_is_refused() {
        let refuse = |value: Value| tree_from_json(&value).expect_err("refused");
        assert!(refuse(json!({"panel": "nope"})).contains("unknown panel"));
        assert!(refuse(json!({"split": "row", "ratio": 0.5, "a": {"panel": "timeline"}, "b": {"panel": "timeline"}})).contains("twice"));
        assert!(refuse(json!({"split": "row", "ratio": 0.0, "a": {"panel": "timeline"}, "b": {"panel": "inspector"}})).contains("ratio"));
        assert!(refuse(json!({"split": "diagonal", "ratio": 0.5, "a": {"panel": "timeline"}, "b": {"panel": "inspector"}})).contains("neither"));
        assert!(refuse(json!({"split": "row", "ratio": 0.5, "a": {"panel": "timeline"}})).contains("\"b\""));
        assert!(refuse(json!({"tabs": ["timeline"], "active": 0})).contains("holds 1"));
        assert!(refuse(json!({"tabs": ["timeline", "inspector"], "active": 2})).contains("active"));
        assert!(refuse(json!({"tabs": ["timeline", "timeline"], "active": 0})).contains("twice"));
        assert!(
            refuse(json!({"split": "row", "ratio": 0.5, "a": {"tabs": ["timeline", "inspector"], "active": 0}, "b": {"panel": "inspector"}})).contains("twice")
        );
        let mut deep = json!({"panel": "timeline"});
        for _ in 0..40 {
            deep = json!({"split": "row", "ratio": 0.5, "a": deep, "b": {"panel": "inspector"}});
        }
        assert!(refuse(deep).contains("deeply"));
    }

    #[test]
    fn a_file_from_another_version_or_with_a_bad_entry_is_refused() {
        assert!(from_json(&json!({"version": 2})).expect_err("refused").contains("version 2"));
        assert!(from_json(&json!({"workspaces": {}})).expect_err("refused").contains("version"));
        assert!(from_json(&json!({"version": 1, "workspaces": {"nope": {"panel": "timeline"}}})).expect_err("refused").contains("unknown workspace"));
        assert!(
            from_json(&json!({"version": 1, "saved": [{"name": "  ", "workspace": "edit", "layout": {"panel": "timeline"}}]}))
                .expect_err("refused")
                .contains("no name")
        );
        assert_eq!(from_json(&json!({"version": 1})), Ok(LayoutFile::default()), "an empty file is valid");
    }
}
