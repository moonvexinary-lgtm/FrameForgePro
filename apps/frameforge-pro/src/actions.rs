//! The one dispatcher from an [`Action`] to the app code that performs it.
//!
//! Keys reach here through [`crate::keymap::Keymap::fired_by`]; menus and the
//! toolbar are to dispatch through the same function, so a rebound key and a
//! clicked control run identical code. Each arm calls the code path the frame
//! loop called directly before T91; T96 added the timeline tools and the
//! transport moves the Program monitor's buttons used to make inline.

use crate::app::App;
use crate::keymap::Action;

/// Perform `action` against the app.
pub fn dispatch(app: &mut App, action: Action) {
    match action {
        Action::ApplyDissolve => crate::edit::apply_dissolve(app, true),
        Action::ApplyCrossfade => crate::edit::apply_dissolve(app, false),
        Action::Save => app.save(),
        Action::SaveAs => app.save_as(),
        Action::PlayPause => app.toggle_playback(),
        Action::Undo => app.undo(),
        Action::Redo => app.redo(),
        Action::RippleDelete => crate::edit::ripple_delete_selected(app),
        Action::Delete => app.delete_selected_clip(),
        Action::SlipLeft => crate::edit::slip_selected(app, -1),
        Action::SlipRight => crate::edit::slip_selected(app, 1),
        Action::SlideLeft => crate::edit::slide_selected(app, -1),
        Action::SlideRight => crate::edit::slide_selected(app, 1),
        Action::RollLeft => crate::edit::roll_selected(app, -1),
        Action::RollRight => crate::edit::roll_selected(app, 1),
        Action::AddEdit => app.add_edit_all_tracks(),
        // `M`/`Shift+M` follow the open monitor: Source markers while a
        // source is open in the Source monitor, otherwise the sequence's
        // Program markers.
        Action::AddMarker => {
            if app.session.state.source_item.is_some() {
                crate::edit::source_add_marker(app);
            } else {
                crate::edit::add_marker(app);
            }
        }
        Action::NextMarker => {
            if app.session.state.source_item.is_some() {
                crate::edit::source_go_marker(app, true);
            } else {
                crate::edit::go_marker(app, true);
            }
        }
        // `I`/`O` mark the open source clip when there is one; with no source
        // clip they mark the sequence's Program In/Out instead, so the keys
        // are never a no-op.
        Action::MarkIn => {
            if app.session.state.source_item.is_some() {
                crate::edit::source_mark(app, true);
            } else {
                crate::edit::program_mark(app, true);
            }
        }
        Action::MarkOut => {
            if app.session.state.source_item.is_some() {
                crate::edit::source_mark(app, false);
            } else {
                crate::edit::program_mark(app, false);
            }
        }
        Action::GoToIn => crate::edit::source_goto(app, false),
        Action::GoToOut => crate::edit::source_goto(app, true),
        Action::Insert => crate::edit::source_edit(app, true),
        Action::Overwrite => crate::edit::source_edit(app, false),
        Action::LiftRange => crate::edit::lift_in_out(app),
        Action::ExtractRange => crate::edit::extract_in_out(app),
        Action::SelectionTool => app.set_tool(crate::app::Tool::Selection),
        Action::RazorTool => app.set_tool(crate::app::Tool::Razor),
        Action::GoToStart => app.playhead = filmcraft_time::Tick::ZERO,
        Action::GoToEnd => app.playhead = app.sequence_end(),
        Action::StepBack => app.step_playhead(-1),
        Action::StepForward => app.step_playhead(1),
    }
}
