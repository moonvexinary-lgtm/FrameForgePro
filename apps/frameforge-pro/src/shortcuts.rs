//! Edit > Keyboard Shortcuts (T97): every action, its chords, and a Set
//! button that makes the next key press its only chord.
//!
//! The capture itself runs in the frame loop ([`crate::app::App::finish_shortcut_capture`]),
//! before any shortcut would be dispatched, so the chord being set never
//! also runs. Each Set button is named `ff-shortcut-set-{action key}` by a
//! hover overlay; Reset is `ff-shortcuts-reset`.

use crate::app::App;
use crate::keymap::{Action, Binding};
use crate::ui;

pub fn show(app: &mut App, ui: &egui::Ui) {
    if !app.shortcuts_open {
        return;
    }
    let mut open = true;
    egui::Window::new("Keyboard Shortcuts")
        .id(egui::Id::new("ff-shortcuts-window"))
        .default_pos([260.0, 64.0])
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.horizontal(|ui| {
                ui.label(ui::hint("Set, then press the new keys. Esc cancels."));
                let reset = ui.small_button("Reset All");
                ui.interact(reset.rect, egui::Id::new("ff-shortcuts-reset"), egui::Sense::hover());
                if reset.clicked() {
                    app.reset_shortcuts();
                }
            });
            ui.separator();
            egui::Grid::new("ff-shortcuts-grid").num_columns(3).spacing([12.0, 1.0]).show(ui, |ui| {
                for action in Action::ALL {
                    ui.label(egui::RichText::new(action.label()).size(11.0));
                    let chords: Vec<String> = app.keymap.bindings_for(action).map(Binding::label).collect();
                    let text = if chords.is_empty() { "-".to_string() } else { chords.join(" / ") };
                    ui.label(egui::RichText::new(text).size(11.0).monospace().color(ui::TEXT_MID));
                    let waiting = app.shortcut_capture == Some(action);
                    let set = ui.small_button(if waiting { "Press keys..." } else { "Set" });
                    ui.interact(set.rect, egui::Id::new(format!("ff-shortcut-set-{}", action.key())), egui::Sense::hover());
                    if set.clicked() {
                        app.shortcut_capture = if waiting { None } else { Some(action) };
                    }
                    ui.end_row();
                }
            });
        });
    if !open {
        app.shortcuts_open = false;
        app.shortcut_capture = None;
    }
}
