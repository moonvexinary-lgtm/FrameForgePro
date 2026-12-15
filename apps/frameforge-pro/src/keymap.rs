//! The keyboard map: every shortcut the app answers, as data.
//!
//! Each [`Action`] has one or more [`Binding`]s (a key plus a modifier
//! pattern). The frame loop asks [`Keymap::fired`] which actions this frame's
//! input triggers, and [`crate::actions::dispatch`] runs them, so a key, a menu
//! item and (later) a toolbar button all take the same path.
//!
//! The default map is a one-for-one port of the hard-coded booleans the frame
//! loop used to read (T91). A modifier in a [`Mods`] pattern is either required
//! on, required off, or ignored, because the old checks ignored some modifiers
//! (Space fires with any modifier held; `,` fires with or without Shift). The
//! `matches_the_legacy_shortcut_logic_for_every_key` test compares the map with
//! a verbatim copy of those booleans over every key and modifier combination.
//!
//! T96 added the timeline tools (V, C) and the transport keys (Home, End and
//! the bare arrows) after the legacy actions; `the_t96_keys_fire_only_on_their_own_chords`
//! pins them, and the legacy test still covers the T91 actions unchanged.
//!
//! T97 made the map editable: [`Keymap::rebind`] gives an action one new
//! chord unless another action already answers it, and the map is kept in
//! `%APPDATA%\FrameForgePro\keymap.json` ([`to_json`], [`read`], [`write`]).

use std::path::{Path, PathBuf};

use egui::{Key, Modifiers};
use serde_json::{Value, json};

/// Something a shortcut (or a menu item, or a toolbar button) can do.
///
/// The declaration order is the dispatch order when several actions fire in
/// one frame; it is the order the old frame loop ran them in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    ApplyDissolve,
    ApplyCrossfade,
    Save,
    SaveAs,
    PlayPause,
    Undo,
    Redo,
    RippleDelete,
    Delete,
    SlipLeft,
    SlipRight,
    SlideLeft,
    SlideRight,
    RollLeft,
    RollRight,
    AddEdit,
    AddMarker,
    NextMarker,
    MarkIn,
    MarkOut,
    GoToIn,
    GoToOut,
    Insert,
    Overwrite,
    LiftRange,
    ExtractRange,
    /// The Selection tool: timeline clicks select, drags move and trim (V).
    SelectionTool,
    /// The Razor tool: a click on a clip cuts it at the pointer (C).
    RazorTool,
    /// The Program playhead to the sequence start (Home).
    GoToStart,
    /// The Program playhead to the sequence end (End).
    GoToEnd,
    /// The Program playhead one frame back (Left).
    StepBack,
    /// The Program playhead one frame forward (Right).
    StepForward,
}

/// Where an action's shortcut is live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Every workspace, even while a text field has focus (today's rule for
    /// the transport, undo/redo, delete, add-edit and save keys).
    Global,
    /// The Edit workspace only, and never while a text field has focus.
    Edit,
}

impl Action {
    /// Every action, in dispatch order.
    pub const ALL: [Action; 32] = [
        Action::ApplyDissolve,
        Action::ApplyCrossfade,
        Action::Save,
        Action::SaveAs,
        Action::PlayPause,
        Action::Undo,
        Action::Redo,
        Action::RippleDelete,
        Action::Delete,
        Action::SlipLeft,
        Action::SlipRight,
        Action::SlideLeft,
        Action::SlideRight,
        Action::RollLeft,
        Action::RollRight,
        Action::AddEdit,
        Action::AddMarker,
        Action::NextMarker,
        Action::MarkIn,
        Action::MarkOut,
        Action::GoToIn,
        Action::GoToOut,
        Action::Insert,
        Action::Overwrite,
        Action::LiftRange,
        Action::ExtractRange,
        Action::SelectionTool,
        Action::RazorTool,
        Action::GoToStart,
        Action::GoToEnd,
        Action::StepBack,
        Action::StepForward,
    ];

    /// Where the action's shortcut is live.
    pub fn scope(self) -> Scope {
        match self {
            Action::Save | Action::SaveAs | Action::PlayPause | Action::Undo | Action::Redo | Action::RippleDelete | Action::Delete | Action::AddEdit => {
                Scope::Global
            }
            _ => Scope::Edit,
        }
    }

    /// The action's stable name in `keymap.json` and in control ids. Never
    /// rename one.
    pub fn key(self) -> &'static str {
        match self {
            Action::ApplyDissolve => "apply-dissolve",
            Action::ApplyCrossfade => "apply-crossfade",
            Action::Save => "save",
            Action::SaveAs => "save-as",
            Action::PlayPause => "play-pause",
            Action::Undo => "undo",
            Action::Redo => "redo",
            Action::RippleDelete => "ripple-delete",
            Action::Delete => "delete",
            Action::SlipLeft => "slip-left",
            Action::SlipRight => "slip-right",
            Action::SlideLeft => "slide-left",
            Action::SlideRight => "slide-right",
            Action::RollLeft => "roll-left",
            Action::RollRight => "roll-right",
            Action::AddEdit => "add-edit",
            Action::AddMarker => "add-marker",
            Action::NextMarker => "next-marker",
            Action::MarkIn => "mark-in",
            Action::MarkOut => "mark-out",
            Action::GoToIn => "go-to-in",
            Action::GoToOut => "go-to-out",
            Action::Insert => "insert",
            Action::Overwrite => "overwrite",
            Action::LiftRange => "lift-range",
            Action::ExtractRange => "extract-range",
            Action::SelectionTool => "selection-tool",
            Action::RazorTool => "razor-tool",
            Action::GoToStart => "go-to-start",
            Action::GoToEnd => "go-to-end",
            Action::StepBack => "step-back",
            Action::StepForward => "step-forward",
        }
    }

    /// The action a `keymap.json` name stands for.
    pub fn from_key(key: &str) -> Option<Action> {
        Action::ALL.into_iter().find(|action| action.key() == key)
    }

    /// The action's name in the shortcuts window and in messages.
    pub fn label(self) -> &'static str {
        match self {
            Action::ApplyDissolve => "Apply Video Dissolve",
            Action::ApplyCrossfade => "Apply Audio Crossfade",
            Action::Save => "Save",
            Action::SaveAs => "Save As",
            Action::PlayPause => "Play / Pause",
            Action::Undo => "Undo",
            Action::Redo => "Redo",
            Action::RippleDelete => "Ripple Delete",
            Action::Delete => "Delete",
            Action::SlipLeft => "Slip Left",
            Action::SlipRight => "Slip Right",
            Action::SlideLeft => "Slide Left",
            Action::SlideRight => "Slide Right",
            Action::RollLeft => "Roll Left",
            Action::RollRight => "Roll Right",
            Action::AddEdit => "Add Edit",
            Action::AddMarker => "Add Marker",
            Action::NextMarker => "Next Marker",
            Action::MarkIn => "Mark In",
            Action::MarkOut => "Mark Out",
            Action::GoToIn => "Go to In",
            Action::GoToOut => "Go to Out",
            Action::Insert => "Insert",
            Action::Overwrite => "Overwrite",
            Action::LiftRange => "Lift",
            Action::ExtractRange => "Extract",
            Action::SelectionTool => "Selection Tool",
            Action::RazorTool => "Razor Tool",
            Action::GoToStart => "Go to Start",
            Action::GoToEnd => "Go to End",
            Action::StepBack => "Step Back One Frame",
            Action::StepForward => "Step Forward One Frame",
        }
    }

    /// The Alt+arrow nudges: at most one of them runs per frame.
    fn is_nudge(self) -> bool {
        matches!(self, Action::SlipLeft | Action::SlipRight | Action::SlideLeft | Action::SlideRight | Action::RollLeft | Action::RollRight)
    }
}

/// A modifier pattern: `Some(true)` requires the modifier, `Some(false)`
/// forbids it, `None` ignores it. `command` is egui's platform command
/// modifier (Ctrl on Windows).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Mods {
    pub command: Option<bool>,
    pub shift: Option<bool>,
    pub alt: Option<bool>,
}

impl Mods {
    const ANY: Mods = Mods { command: None, shift: None, alt: None };

    const fn new(command: Option<bool>, shift: Option<bool>, alt: Option<bool>) -> Mods {
        Mods { command, shift, alt }
    }

    /// Exactly the modifiers `held`: a chord pressed to rebind an action.
    pub const fn exact(held: Modifiers) -> Mods {
        Mods { command: Some(held.command), shift: Some(held.shift), alt: Some(held.alt) }
    }

    /// Whether some modifier state satisfies both patterns.
    fn overlaps(self, other: Mods) -> bool {
        let meet = |a: Option<bool>, b: Option<bool>| a.is_none() || b.is_none() || a == b;
        meet(self.command, other.command) && meet(self.shift, other.shift) && meet(self.alt, other.alt)
    }

    fn accepts(self, held: Modifiers) -> bool {
        let ok = |want: Option<bool>, have: bool| want.is_none_or(|want| want == have);
        ok(self.command, held.command) && ok(self.shift, held.shift) && ok(self.alt, held.alt)
    }
}

/// One key chord bound to one action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub action: Action,
    pub key: Key,
    pub mods: Mods,
}

impl Binding {
    /// The chord as people write it: `Ctrl+Shift+Z`, `Alt+Left`, `Space`.
    /// A modifier the binding ignores is left out.
    pub fn label(&self) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.mods.command == Some(true) {
            parts.push("Ctrl");
        }
        if self.mods.shift == Some(true) {
            parts.push("Shift");
        }
        if self.mods.alt == Some(true) {
            parts.push("Alt");
        }
        parts.push(self.key.name());
        parts.join("+")
    }
}

/// The live keyboard map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keymap {
    pub bindings: Vec<Binding>,
}

impl Default for Keymap {
    fn default() -> Self {
        Keymap::defaults()
    }
}

impl Keymap {
    /// The shipped map: the shortcuts the frame loop hard-coded before T91,
    /// with the same modifier rules, then T96's tool and transport keys.
    pub fn defaults() -> Keymap {
        const Y: Option<bool> = Some(true);
        const N: Option<bool> = Some(false);
        const X: Option<bool> = None;
        let b = |action, key, mods| Binding { action, key, mods };
        Keymap {
            bindings: vec![
                b(Action::ApplyDissolve, Key::D, Mods::new(Y, N, X)),
                b(Action::ApplyCrossfade, Key::D, Mods::new(Y, Y, X)),
                b(Action::Save, Key::S, Mods::new(Y, N, X)),
                b(Action::SaveAs, Key::S, Mods::new(Y, Y, X)),
                b(Action::PlayPause, Key::Space, Mods::ANY),
                b(Action::Undo, Key::Z, Mods::new(Y, N, X)),
                b(Action::Redo, Key::Z, Mods::new(Y, Y, X)),
                b(Action::Redo, Key::Y, Mods::new(Y, X, X)),
                b(Action::RippleDelete, Key::Delete, Mods::new(X, Y, X)),
                b(Action::Delete, Key::Delete, Mods::new(X, N, X)),
                b(Action::SlipLeft, Key::ArrowLeft, Mods::new(N, N, Y)),
                b(Action::SlipRight, Key::ArrowRight, Mods::new(N, N, Y)),
                b(Action::SlideLeft, Key::ArrowLeft, Mods::new(N, Y, Y)),
                b(Action::SlideRight, Key::ArrowRight, Mods::new(N, Y, Y)),
                b(Action::RollLeft, Key::ArrowLeft, Mods::new(Y, X, Y)),
                b(Action::RollRight, Key::ArrowRight, Mods::new(Y, X, Y)),
                b(Action::AddEdit, Key::K, Mods::new(Y, X, X)),
                b(Action::AddMarker, Key::M, Mods::new(N, N, X)),
                b(Action::NextMarker, Key::M, Mods::new(N, Y, X)),
                b(Action::MarkIn, Key::I, Mods::new(N, N, X)),
                b(Action::MarkOut, Key::O, Mods::new(N, N, X)),
                b(Action::GoToIn, Key::I, Mods::new(N, Y, X)),
                b(Action::GoToOut, Key::O, Mods::new(N, Y, X)),
                b(Action::Insert, Key::Comma, Mods::new(N, X, X)),
                b(Action::Overwrite, Key::Period, Mods::new(N, X, X)),
                b(Action::LiftRange, Key::Semicolon, Mods::new(N, X, X)),
                b(Action::ExtractRange, Key::Quote, Mods::new(N, X, X)),
                b(Action::SelectionTool, Key::V, Mods::new(N, N, N)),
                b(Action::RazorTool, Key::C, Mods::new(N, N, N)),
                b(Action::GoToStart, Key::Home, Mods::new(N, N, N)),
                b(Action::GoToEnd, Key::End, Mods::new(N, N, N)),
                b(Action::StepBack, Key::ArrowLeft, Mods::new(N, N, N)),
                b(Action::StepForward, Key::ArrowRight, Mods::new(N, N, N)),
            ],
        }
    }

    /// The bindings for one action, in map order.
    pub fn bindings_for(&self, action: Action) -> impl Iterator<Item = &Binding> {
        self.bindings.iter().filter(move |binding| binding.action == action)
    }

    /// The actions this frame's input fires, in dispatch order.
    ///
    /// `pressed` says whether a key went down this frame; `held` is the
    /// modifier state; `edit_keys_live` is whether the Edit-scoped keys may
    /// fire (the Edit workspace is showing and no text field has focus).
    pub fn fired(&self, pressed: impl Fn(Key) -> bool, held: Modifiers, edit_keys_live: bool) -> Vec<Action> {
        let mut out = Vec::new();
        let mut nudged = false;
        for action in Action::ALL {
            if action.scope() == Scope::Edit && !edit_keys_live {
                continue;
            }
            if action.is_nudge() && nudged {
                continue;
            }
            if self.bindings_for(action).any(|binding| binding.mods.accepts(held) && pressed(binding.key)) {
                nudged |= action.is_nudge();
                out.push(action);
            }
        }
        out
    }

    /// The action, other than `action`, that already answers `key` with a
    /// modifier state `mods` also accepts.
    pub fn conflict(&self, action: Action, key: Key, mods: Mods) -> Option<Action> {
        self.bindings.iter().find(|binding| binding.action != action && binding.key == key && binding.mods.overlaps(mods)).map(|binding| binding.action)
    }

    /// Make `key` + `mods` the action's only chord, in place of all its old
    /// ones, unless another action already answers it; then nothing changes
    /// and that action is returned.
    pub fn rebind(&mut self, action: Action, key: Key, mods: Mods) -> Result<(), Action> {
        if let Some(other) = self.conflict(action, key, mods) {
            return Err(other);
        }
        let at = self.bindings.iter().position(|binding| binding.action == action).unwrap_or(self.bindings.len());
        self.bindings.retain(|binding| binding.action != action);
        self.bindings.insert(at.min(self.bindings.len()), Binding { action, key, mods });
        Ok(())
    }

    /// The actions an egui input state fires (see [`Keymap::fired`]).
    pub fn fired_by(&self, input: &egui::InputState, edit_keys_live: bool) -> Vec<Action> {
        self.fired(|key| input.key_pressed(key), input.modifiers, edit_keys_live)
    }
}

/// The keymap file's format version.
pub const VERSION: u64 = 1;

/// Why a keymap file was not used.
#[derive(Debug)]
pub enum ReadError {
    /// It could not be read; it is left alone.
    Io(String),
    /// It was read but is not a keymap this version understands.
    Invalid(String),
}

/// Where the keymap lives: `%APPDATA%\FrameForgePro\keymap.json`, beside
/// `layouts.json`.
pub fn default_path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|base| PathBuf::from(base).join("FrameForgePro").join("keymap.json"))
}

fn mod_json(want: Option<bool>) -> Value {
    want.map_or(Value::Null, Value::Bool)
}

/// The whole map as `keymap.json`. A modifier the binding ignores is `null`.
pub fn to_json(map: &Keymap) -> Value {
    let bindings: Vec<Value> = map
        .bindings
        .iter()
        .map(|b| {
            json!({
                "action": b.action.key(),
                "key": b.key.name(),
                "command": mod_json(b.mods.command),
                "shift": mod_json(b.mods.shift),
                "alt": mod_json(b.mods.alt),
            })
        })
        .collect();
    json!({ "version": VERSION, "bindings": bindings })
}

fn mod_from(binding: &Value, name: &str) -> Result<Option<bool>, String> {
    match binding.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(on)) => Ok(Some(*on)),
        Some(_) => Err(format!("modifier \"{name}\" is not true, false or null")),
    }
}

/// Read a keymap. Every binding must name a known action and key and two
/// actions may not answer the same chord; an action the file does not
/// mention keeps its default chords, so a keymap written before an action
/// existed still gives that action its key.
pub fn from_json(value: &Value) -> Result<Keymap, String> {
    let version = value.get("version").and_then(Value::as_u64).ok_or("no version")?;
    if version != VERSION {
        return Err(format!("version {version} is not supported"));
    }
    let list = value.get("bindings").and_then(Value::as_array).ok_or("no binding list")?;
    let mut map = Keymap { bindings: Vec::with_capacity(list.len()) };
    for binding in list {
        let action = binding.get("action").and_then(Value::as_str).ok_or("a binding has no action")?;
        let action = Action::from_key(action).ok_or_else(|| format!("unknown action \"{action}\""))?;
        let key = binding.get("key").and_then(Value::as_str).ok_or("a binding has no key")?;
        let key = Key::from_name(key).ok_or_else(|| format!("unknown key \"{key}\""))?;
        let mods = Mods { command: mod_from(binding, "command")?, shift: mod_from(binding, "shift")?, alt: mod_from(binding, "alt")? };
        if let Some(other) = map.conflict(action, key, mods) {
            return Err(format!("{} and {} share {}", other.label(), action.label(), Binding { action, key, mods }.label()));
        }
        map.bindings.push(Binding { action, key, mods });
    }
    for default in Keymap::defaults().bindings {
        let mentioned = map.bindings.iter().any(|binding| binding.action == default.action);
        if !mentioned && map.conflict(default.action, default.key, default.mods).is_none() {
            map.bindings.push(default);
        }
    }
    Ok(map)
}

/// Read the keymap file: `Ok(None)` when there is none yet.
pub fn read(path: &Path) -> Result<Option<Keymap>, ReadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(ReadError::Io(error.to_string())),
    };
    let value: Value = serde_json::from_str(&text).map_err(|error| ReadError::Invalid(error.to_string()))?;
    from_json(&value).map(Some).map_err(ReadError::Invalid)
}

/// Write the keymap file atomically (a temporary file, then a rename).
pub fn write(path: &Path, map: &Keymap) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let text = serde_json::to_string_pretty(&to_json(map)).map_err(std::io::Error::other)?;
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    std::fs::write(&temporary, text.as_bytes())?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A verbatim port of the booleans `App::ui_frame` read before T91, kept
    /// here as the oracle the keymap must agree with.
    fn legacy_fired(pressed: &dyn Fn(Key) -> bool, m: Modifiers, in_edit: bool, typing: bool) -> Vec<Action> {
        let cmd = m.command;
        let edit = in_edit && !typing;
        let space = pressed(Key::Space);
        let undo_key = cmd && pressed(Key::Z) && !m.shift;
        let redo_key = (cmd && pressed(Key::Z) && m.shift) || (cmd && pressed(Key::Y));
        let delete = pressed(Key::Delete) && !m.shift;
        let ripple_delete = pressed(Key::Delete) && m.shift;
        let add_edit = cmd && pressed(Key::K);
        let save_key = cmd && pressed(Key::S) && !m.shift;
        let save_as_key = cmd && pressed(Key::S) && m.shift;
        let add_marker_key = edit && !cmd && !m.shift && pressed(Key::M);
        let next_marker_key = edit && !cmd && m.shift && pressed(Key::M);
        let source_in = edit && !cmd && !m.shift && pressed(Key::I);
        let source_out = edit && !cmd && !m.shift && pressed(Key::O);
        let source_go_in = edit && !cmd && m.shift && pressed(Key::I);
        let source_go_out = edit && !cmd && m.shift && pressed(Key::O);
        let source_insert = edit && !cmd && pressed(Key::Comma);
        let source_overwrite = edit && !cmd && pressed(Key::Period);
        let lift_io = edit && !cmd && pressed(Key::Semicolon);
        let extract_io = edit && !cmd && pressed(Key::Quote);
        let nudge = legacy_nudge(pressed, m, in_edit, typing);
        let d = in_edit && !typing && m.command && pressed(Key::D);
        let (dissolve, crossfade) = (d && !m.shift, d && m.shift);

        let mut out = Vec::new();
        let mut push = |on: bool, action: Action| {
            if on {
                out.push(action);
            }
        };
        push(dissolve, Action::ApplyDissolve);
        push(crossfade, Action::ApplyCrossfade);
        push(save_key, Action::Save);
        push(save_as_key, Action::SaveAs);
        push(space, Action::PlayPause);
        push(undo_key, Action::Undo);
        push(redo_key, Action::Redo);
        push(ripple_delete, Action::RippleDelete);
        push(delete && !ripple_delete, Action::Delete);
        if let Some(action) = nudge {
            push(true, action);
        }
        push(add_edit, Action::AddEdit);
        push(add_marker_key, Action::AddMarker);
        push(next_marker_key, Action::NextMarker);
        push(source_in, Action::MarkIn);
        push(source_out, Action::MarkOut);
        push(source_go_in, Action::GoToIn);
        push(source_go_out, Action::GoToOut);
        push(source_insert, Action::Insert);
        push(source_overwrite, Action::Overwrite);
        push(lift_io, Action::LiftRange);
        push(extract_io, Action::ExtractRange);
        out
    }

    /// The old Alt+arrow closure: slip by default, slide with Shift, roll with
    /// Ctrl; Left wins when both arrows go down in one frame.
    fn legacy_nudge(pressed: &dyn Fn(Key) -> bool, m: Modifiers, in_edit: bool, typing: bool) -> Option<Action> {
        if !(in_edit && !typing) || !m.alt {
            return None;
        }
        let left = if pressed(Key::ArrowLeft) {
            true
        } else if pressed(Key::ArrowRight) {
            false
        } else {
            return None;
        };
        Some(match (m.command, m.shift, left) {
            (true, _, true) => Action::RollLeft,
            (true, _, false) => Action::RollRight,
            (false, true, true) => Action::SlideLeft,
            (false, true, false) => Action::SlideRight,
            (false, false, true) => Action::SlipLeft,
            (false, false, false) => Action::SlipRight,
        })
    }

    /// The actions T96 added after the legacy ones.
    const T96: [Action; 6] = [Action::SelectionTool, Action::RazorTool, Action::GoToStart, Action::GoToEnd, Action::StepBack, Action::StepForward];

    fn legacy_only(actions: Vec<Action>) -> Vec<Action> {
        actions.into_iter().filter(|action| !T96.contains(action)).collect()
    }

    fn all_modifiers() -> Vec<Modifiers> {
        let mut out = Vec::new();
        for command in [false, true] {
            for shift in [false, true] {
                for alt in [false, true] {
                    out.push(Modifiers { alt, ctrl: command, shift, mac_cmd: false, command });
                }
            }
        }
        out
    }

    #[test]
    fn matches_the_legacy_shortcut_logic_for_every_key() {
        let map = Keymap::defaults();
        for &key in Key::ALL {
            let pressed = |k: Key| k == key;
            for held in all_modifiers() {
                for in_edit in [false, true] {
                    for typing in [false, true] {
                        let expected = legacy_fired(&pressed, held, in_edit, typing);
                        let actual = legacy_only(map.fired(pressed, held, in_edit && !typing));
                        assert_eq!(actual, expected, "{key:?} with {held:?}, in_edit={in_edit}, typing={typing}");
                    }
                }
            }
        }
    }

    #[test]
    fn both_arrows_in_one_frame_nudge_left_only_as_before() {
        let map = Keymap::defaults();
        let pressed = |k: Key| k == Key::ArrowLeft || k == Key::ArrowRight;
        for held in all_modifiers() {
            let expected = legacy_fired(&pressed, held, true, false);
            assert_eq!(legacy_only(map.fired(pressed, held, true)), expected, "{held:?}");
        }
        let alt = Modifiers { alt: true, ..Modifiers::NONE };
        assert_eq!(map.fired(pressed, alt, true), vec![Action::SlipLeft]);
    }

    #[test]
    fn the_t96_keys_fire_only_on_their_own_chords() {
        let map = Keymap::defaults();
        let chord = |action: Action| match action {
            Action::SelectionTool => Key::V,
            Action::RazorTool => Key::C,
            Action::GoToStart => Key::Home,
            Action::GoToEnd => Key::End,
            Action::StepBack => Key::ArrowLeft,
            _ => Key::ArrowRight,
        };
        for &key in Key::ALL {
            let pressed = |k: Key| k == key;
            for held in all_modifiers() {
                for in_edit in [false, true] {
                    for typing in [false, true] {
                        let bare = !held.command && !held.shift && !held.alt;
                        let expected: Vec<Action> = T96.into_iter().filter(|action| in_edit && !typing && bare && chord(*action) == key).collect();
                        let actual: Vec<Action> = map.fired(pressed, held, in_edit && !typing).into_iter().filter(|action| T96.contains(action)).collect();
                        assert_eq!(actual, expected, "{key:?} with {held:?}, in_edit={in_edit}, typing={typing}");
                        if !expected.is_empty() {
                            assert_eq!(legacy_fired(&pressed, held, in_edit, typing), Vec::<Action>::new(), "{key:?} was already a legacy shortcut");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_default_map_round_trips_through_keymap_json() {
        let map = Keymap::defaults();
        assert_eq!(from_json(&to_json(&map)).expect("the defaults read back"), map);
        let mut rebound = map.clone();
        rebound.rebind(Action::RazorTool, Key::R, Mods::exact(Modifiers::NONE)).expect("R is free");
        assert_eq!(from_json(&to_json(&rebound)).expect("a rebound map reads back"), rebound);
    }

    #[test]
    fn a_rebind_replaces_every_old_chord_and_refuses_a_taken_one() {
        let mut map = Keymap::defaults();
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        assert_eq!(map.rebind(Action::RazorTool, Key::K, Mods::exact(ctrl)), Err(Action::AddEdit));
        assert_eq!(map, Keymap::defaults(), "a refused rebind changes nothing");
        assert_eq!(map.rebind(Action::RazorTool, Key::Space, Mods::exact(ctrl)), Err(Action::PlayPause), "Space answers any modifiers");
        map.rebind(Action::Redo, Key::R, Mods::exact(ctrl)).expect("Ctrl+R is free");
        let redo: Vec<String> = map.bindings_for(Action::Redo).map(Binding::label).collect();
        assert_eq!(redo, vec!["Ctrl+R".to_string()], "both old Redo chords are gone");
        assert_eq!(map.fired(|k| k == Key::Y, ctrl, true), Vec::<Action>::new(), "Ctrl+Y no longer redoes");
    }

    #[test]
    fn a_keymap_file_is_read_strictly_and_keeps_new_actions_defaults() {
        let refuse = |value: Value| from_json(&value).expect_err("refused");
        assert!(refuse(json!({"version": 2, "bindings": []})).contains("version 2"));
        assert!(refuse(json!({"version": 1, "bindings": [{"action": "fly", "key": "F"}]})).contains("fly"));
        assert!(refuse(json!({"version": 1, "bindings": [{"action": "undo", "key": "NoSuchKey"}]})).contains("NoSuchKey"));
        assert!(refuse(json!({"version": 1, "bindings": [{"action": "undo", "key": "Z", "command": "yes"}]})).contains("command"));
        let both = json!({"version": 1, "bindings": [{"action": "undo", "key": "Z"}, {"action": "redo", "key": "Z", "command": true}]});
        assert!(refuse(both).contains("share"), "Z with any modifiers overlaps Ctrl+Z");
        // A file that names only Undo: every other action keeps its defaults.
        let only = from_json(&json!({"version": 1, "bindings": [{"action": "undo", "key": "U", "command": true, "shift": false, "alt": false}]}))
            .expect("a partial file reads");
        assert_eq!(only.bindings_for(Action::Undo).map(Binding::label).collect::<Vec<_>>(), vec!["Ctrl+U".to_string()]);
        assert!(only.bindings_for(Action::RazorTool).any(|b| b.key == Key::C), "an action the file omits keeps its default");
    }

    #[test]
    fn every_action_has_a_default_binding() {
        let map = Keymap::defaults();
        for action in Action::ALL {
            assert!(map.bindings_for(action).next().is_some(), "{action:?} has no default binding");
        }
    }

    #[test]
    fn edit_keys_stand_down_while_typing_but_global_keys_do_not() {
        let map = Keymap::defaults();
        let none = Modifiers::NONE;
        assert_eq!(map.fired(|k| k == Key::M, none, false), Vec::<Action>::new());
        assert_eq!(map.fired(|k| k == Key::M, none, true), vec![Action::AddMarker]);
        assert_eq!(map.fired(|k| k == Key::Space, none, false), vec![Action::PlayPause]);
        let ctrl = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        assert_eq!(map.fired(|k| k == Key::Y, ctrl, false), vec![Action::Redo]);
    }
}
