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

use egui::{Key, Modifiers};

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

    /// The actions an egui input state fires (see [`Keymap::fired`]).
    pub fn fired_by(&self, input: &egui::InputState, edit_keys_live: bool) -> Vec<Action> {
        self.fired(|key| input.key_pressed(key), input.modifiers, edit_keys_live)
    }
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
