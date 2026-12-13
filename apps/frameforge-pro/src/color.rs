//! The Color workspace: the program monitor beside the selected clip's
//! FilmCraft effect stack — apply, toggle, remove and set parameters of the
//! editing engine's own video effects (Lumetri Color, ASC CDL, Brightness &
//! Contrast…) through engine commands, all undoable. The compositing engine's
//! effects live in the Effects workspace; this is the classic color-grade
//! panel.

use filmcraft_project::keyframe::ParamValue;

use crate::app::App;
use crate::edit;

/// One text draft per parameter (effect index plus parameter id): the document
/// value it was loaded from and the text being typed. A shared draft would be
/// rewritten by every row on every frame - the bug T53's test caught - so each
/// row keeps its own. Hex rows and angle rows both use it.
#[derive(Default)]
pub struct Drafts {
    rows: std::collections::BTreeMap<(usize, String), Draft>,
}

#[derive(Default)]
pub struct Draft {
    pub loaded: String,
    pub text: String,
}

impl Drafts {
    /// The draft for one parameter, reloaded when the document value it was
    /// loaded from changes (an undo, a reset, another editor).
    pub fn row(&mut self, effect: usize, param: &str, current: &str) -> &mut Draft {
        let draft = self.rows.entry((effect, param.to_string())).or_default();
        if draft.loaded != current {
            draft.loaded = current.to_string();
            draft.text = current.to_string();
        }
        draft
    }

    /// The text of one parameter's draft. The panel reads the draft it holds
    /// directly; this accessor exists so a test can see what a row is showing.
    #[cfg(test)]
    pub fn text(&self, effect: usize, param: &str) -> Option<&str> {
        self.rows.get(&(effect, param.to_string())).map(|draft| draft.text.as_str())
    }
}

/// The one choice row whose option list is open: the clip, the effect index and
/// the parameter id. Keying on all three means the list stops showing (and later
/// reopening starts closed) as soon as the panel shows another clip or effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceOpen {
    clip: filmcraft_project::ClipId,
    effect: usize,
    param: String,
}

impl ChoiceOpen {
    pub fn new(clip: filmcraft_project::ClipId, effect: usize, param: &str) -> Self {
        Self { clip, effect, param: param.to_string() }
    }

    pub fn matches(&self, clip: filmcraft_project::ClipId, effect: usize, param: &str) -> bool {
        self.clip == clip && self.effect == effect && self.param == param
    }
}

/// The colour row whose eyedropper is armed: the clip, effect index and
/// parameter a click on the program monitor will write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickTarget {
    pub clip: filmcraft_project::ClipId,
    pub effect: usize,
    pub param: String,
}

impl PickTarget {
    pub fn new(clip: filmcraft_project::ClipId, effect: usize, param: &str) -> Self {
        Self { clip, effect, param: param.to_string() }
    }

    pub fn matches(&self, clip: filmcraft_project::ClipId, effect: usize, param: &str) -> bool {
        self.clip == clip && self.effect == effect && self.param == param
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui, body: egui::Rect) {
    if app.selected_clip().is_none() {
        ui.painter().rect_filled(body, 0.0, crate::ui::BG_APP);
        let mut area = crate::ui::panel(ui, body, "color");
        crate::ui::panel_header(&mut area, "Color");
        crate::ui::inset(&mut area);
        area.label(egui::RichText::new("No clip selected").size(14.0).strong().color(crate::ui::TEXT_HI));
        area.add_space(4.0);
        area.label(crate::ui::hint("Select a clip in the Edit timeline to grade it."));
        crate::ui::big_gap(&mut area);
        area.label(crate::ui::hint(
            "FilmCraft's own video effects (Lumetri Color, ASC CDL, curves…) apply to the clip here; EffectCraft's catalog is in the Effects workspace.",
        ));
        return;
    }

    // The monitor and the effect stack are dock panels (T93).
    crate::panels::show_layout(app, ui, crate::app::Workspace::Color, body);
}

/// The Color workspace's program monitor with the eyedropper, as a dock panel.
pub(crate) fn monitor_panel(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect) {
    if let Some(picture) = edit::monitor_panel(app, ui, rect) {
        pick_color(app, ui, picture);
    }
}

/// The selected clip's FilmCraft effect stack, as a dock panel.
pub(crate) fn stack(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect) {
    if let Some((clip, _)) = app.selected_clip() {
        stack_panel(app, ui, rect, clip);
    }
}

fn stack_panel(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect, clip: filmcraft_project::ClipId) {
    let mut panel = crate::ui::panel(ui, rect, "color-stack");
    panel.painter().line_segment([rect.left_top(), rect.left_bottom()], egui::Stroke::new(1.0, crate::ui::LINE_DARK));
    crate::ui::panel_header(&mut panel, "Color · effect stack");
    crate::ui::inset(&mut panel);
    panel.label(crate::ui::hint("The editing engine's video effects on this clip — every change is an undoable engine command."));
    crate::ui::section(&mut panel, "EFFECTS");

    // Read the clip's effect stack (read-only pass), then apply mutations.
    let stack: Vec<(usize, String, bool)> = app
        .sequence()
        .and_then(|s| {
            s.find_item(clip).map(|(_, item)| {
                item.effects
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.def().is_some_and(|d| d.kind == filmcraft_project::EffectKind::Video) || e.def().is_none())
                    .map(|(i, e)| (i, e.effect.clone(), e.enabled))
                    .collect()
            })
        })
        .unwrap_or_default();

    let mut to_toggle = None;
    let mut to_remove = None;
    let mut to_reset = None;
    if stack.is_empty() {
        panel.label(crate::ui::hint("No video effects on this clip yet — add one below."));
    }
    for (index, name, enabled) in &stack {
        let selected = app.color_effect == Some(*index);
        panel.horizontal(|ui| {
            let mut toggle = *enabled;
            if ui.checkbox(&mut toggle, "").changed() {
                to_toggle = Some(*index);
            }
            if ui.selectable_label(selected, name).clicked() {
                app.color_effect = Some(*index);
            }
            if reset_button(ui, &format!("ff-color-reset-effect-{index}"), "Reset every parameter of this effect").clicked() {
                to_reset = Some(*index);
            }
            if ui.small_button("✕").clicked() {
                to_remove = Some(*index);
            }
        });
    }
    if let Some(index) = to_toggle {
        match app.execute("effects.toggleEnabled", serde_json::json!({"clip": clip.0, "index": index})) {
            Ok(_) => app.status = "Effect toggled".to_string(),
            Err(e) => app.status = e,
        }
    }
    if let Some(index) = to_remove {
        match app.execute("effects.remove", serde_json::json!({"clip": clip.0, "index": index})) {
            Ok(_) => {
                app.color_effect = None;
                app.status = "Effect removed".to_string();
            }
            Err(e) => app.status = e,
        }
    }
    if let Some(index) = to_reset {
        match reset_effect(app, clip, index) {
            Ok(()) => app.status = "Effect reset".to_string(),
            Err(e) => app.status = e,
        }
    }

    // Add effect: the engine's video-effect catalog.
    crate::ui::section(&mut panel, "ADD EFFECT");
    {
        let mut pick = String::new();
        egui::ComboBox::from_id_salt("color-add").selected_text("Color Correction").show_ui(&mut panel, |ui| {
            for entry in frameforge_bridge::catalog() {
                if entry.engine != "filmcraft" || entry.kind != "video" {
                    continue;
                }
                if !entry.category.starts_with("Video Effects") {
                    continue;
                }
                if ui.selectable_label(false, &entry.name).clicked() {
                    pick = entry.name.clone();
                }
            }
        });
        if !pick.is_empty() {
            match app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": pick})) {
                Ok(_) => app.status = "Effect applied".to_string(),
                Err(e) => app.status = e,
            }
        }
    }

    crate::ui::spaced_rule(&mut panel);
    crate::ui::section(&mut panel, "PARAMETERS");
    parameters(app, &mut panel, clip);
}

/// A small, stable-id reset button for the effect rows (the shared glyph
/// button, so the id the test clicks cannot drift with layout).
fn reset_button(ui: &mut egui::Ui, id: &str, tip: &str) -> egui::Response {
    crate::ui::glyph_button(ui, id, "⟲", tip)
}

/// Reset one effect's parameters to their defaults through `effects.reset`.
fn reset_effect(app: &mut App, clip: filmcraft_project::ClipId, index: usize) -> Result<(), String> {
    app.execute("effects.reset", serde_json::json!({"clip": clip.0, "index": index}))?;
    Ok(())
}

/// Reset one parameter of an effect through `effects.resetParam`.
fn reset_parameter(app: &mut App, clip: filmcraft_project::ClipId, effect: usize, param: &str) -> Result<(), String> {
    app.execute("effects.resetParam", serde_json::json!({"clip": clip.0, "effect": effect, "param": param}))?;
    Ok(())
}

/// A coordinate of a point or wheel offset: a finite number, or `None` for
/// `auto` (a point's NaN spelling) and for anything that is not a number at
/// all. A two-coordinate write needs both as JSON numbers, and JSON has no
/// NaN, so `auto` cannot be sent to the engine.
pub(crate) fn parse_coordinate(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// A curve as the panel spells it: `x,y` pairs separated by spaces (for
/// example `0,0 0.5,0.25 1,1`). Both coordinates are the project's 0..1 curve
/// domain, x must rise from point to point, and an empty field is an empty
/// curve - the default state of the hue curves.
fn parse_curve(text: &str) -> Option<Vec<[f32; 2]>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some(Vec::new());
    }
    let mut points: Vec<[f32; 2]> = Vec::new();
    for token in trimmed.split_whitespace() {
        let (x, y) = token.split_once(',')?;
        let x: f32 = x.trim().parse().ok()?;
        let y: f32 = y.trim().parse().ok()?;
        if !x.is_finite() || !y.is_finite() || !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return None;
        }
        if points.last().is_some_and(|last| x <= last[0]) {
            return None;
        }
        points.push([x, y]);
    }
    Some(points)
}

/// The same spelling back from the document, so the field round-trips.
fn format_curve(points: &[[f32; 2]]) -> String {
    points.iter().map(|point| format!("{},{}", point[0], point[1])).collect::<Vec<_>>().join(" ")
}

/// The key chip's spelling of one key's value: a colour as the engine's hex,
/// a point or wheel offset as an `x,y` pair (two decimals, like the wheel
/// fields), and any other scalar to one decimal.
fn key_chip_text(value: &ParamValue, tick: i64) -> String {
    let seconds = filmcraft_time::Tick(tick).seconds();
    match value.as_color() {
        Some(colour) => format!("×{}@{seconds:.2}s", filmcraft_color::to_hex(colour)),
        None => match value.as_vec2() {
            Some(v) => format!("×{:.2},{:.2}@{seconds:.2}s", v.x, v.y),
            None => format!("×{:.1}@{seconds:.2}s", value.as_f64().unwrap_or_default()),
        },
    }
}

/// The selected effect's parameter rows, written through `effects.setParam`.
fn parameters(app: &mut App, panel: &mut egui::Ui, clip: filmcraft_project::ClipId) {
    let Some(effect_index) = app.color_effect else {
        panel.label(crate::ui::hint("Select an effect above to edit its parameters."));
        return;
    };
    // Read-only pass: the def's parameter list and the instance's values.
    let Some(instance) = app.sequence().and_then(|s| s.find_item(clip).map(|(_, i)| i.effects.get(effect_index).cloned())).flatten() else {
        panel.label(crate::ui::hint("The effect is gone."));
        return;
    };
    let Some(def) = instance.def() else {
        panel.label(crate::ui::hint(&format!("Unknown effect {}", instance.effect)));
        return;
    };
    panel.label(egui::RichText::new(def.name).size(12.0).strong().color(crate::ui::ACCENT_HI));

    // Keys live in media time — the playhead's offset into the clip, through
    // the same conversion the engine uses, so the stopwatch and the key chips
    // agree even when the clip is trimmed, retimed or on a nonzero start.
    let key_time = app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .map(|(_, item)| item.source_time_at(app.playhead.clamp(item.start, (item.end() - filmcraft_time::Tick(1)).max(item.start))))
        .unwrap_or(app.playhead);

    let mut writes: Vec<(String, serde_json::Value, Option<i64>, bool, bool)> = Vec::new();
    let mut resets: Vec<String> = Vec::new();
    let mut key_toggles: Vec<String> = Vec::new();
    let mut deletions: Vec<(String, i64)> = Vec::new();
    let mut clears: Vec<String> = Vec::new();
    let mut picks: Vec<String> = Vec::new();
    let mut invalid: Option<String> = None;
    egui::ScrollArea::vertical().show(panel, |ui| {
        for p in &def.params {
            // The row shows the value at the playhead: an animated parameter is
            // evaluated there, so a keyed row does not keep displaying the
            // static value it had before the first key.
            let current =
                instance.params.get(p.id).map(|v| if v.is_animated() { v.value_at(key_time) } else { v.value.clone() }).unwrap_or_else(|| p.default.clone());
            let animated = instance.params.get(p.id).is_some_and(|v| v.is_animated());
            ui.horizontal(|ui| {
                if reset_button(ui, &format!("ff-color-reset-param-{}", p.id), "Reset this parameter to its default").clicked() {
                    resets.push(p.id.to_string());
                }
                match &p.kind {
                    filmcraft_project::ParamKind::Float { min, max, soft_min, soft_max, decimals, .. } => {
                        let mut value = current.as_f64().unwrap_or_default();
                        let lo = if soft_min < soft_max { *soft_min } else { *min };
                        let hi = if soft_min < soft_max { *soft_max } else { *max };
                        let mut slider = egui::Slider::new(&mut value, lo..=hi).text(format!("{}{}", p.label, if animated { " ◆" } else { "" }));
                        if *decimals <= 1 {
                            slider = slider.integer();
                        }
                        // A drag of the slider is one undo step: `merge` gives
                        // every frame of the drag the same history key and
                        // `begin` starts a new step on the press frame (and on
                        // each keyboard change, which is not a drag). The press
                        // frame already writes - the slider jumps to the press
                        // position - so every later frame of the drag is
                        // `dragged()` and merges into that step. A Set chip is
                        // one command, so it needs neither.
                        let response = ui.add(slider);
                        if response.changed() {
                            let begin = !response.dragged();
                            writes.push((p.id.to_string(), serde_json::json!(value), animated.then_some(app.playhead.0), true, begin));
                        }
                        // A slider cannot name an exact value a person already
                        // has in mind, so the row also carries a number field
                        // and a Set chip. It follows the same draft rule as the
                        // colour and angle rows: reload when the document value
                        // changes, otherwise keep the edit in progress.
                        let places = *decimals as usize;
                        let document_value = current.as_f64().unwrap_or_default();
                        let draft = app.color_drafts.row(effect_index, p.id, &format!("{document_value:.places$}"));
                        ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-number-{}", p.id))).desired_width(64.0));
                        if crate::ui::chip_button(ui, &format!("ff-color-number-set-{}", p.id), "Set", "Set this value precisely").clicked() {
                            match draft.text.trim().parse::<f64>() {
                                Ok(v) if v.is_finite() => {
                                    let canonical = format!("{v:.places$}");
                                    draft.loaded = canonical.clone();
                                    draft.text = canonical;
                                    writes.push((p.id.to_string(), serde_json::json!(v), animated.then_some(app.playhead.0), false, false));
                                }
                                _ => invalid = Some("A number is required, e.g. 12.5".to_string()),
                            }
                        }
                    }
                    filmcraft_project::ParamKind::Bool => {
                        let value = current.as_bool().unwrap_or_default();
                        if crate::ui::check_button(ui, &format!("ff-color-toggle-{}", p.id), value, p.label, "Toggle this parameter").clicked() {
                            writes.push((p.id.to_string(), serde_json::json!(!value), None, false, false));
                        }
                    }
                    filmcraft_project::ParamKind::Choice(options) => {
                        // The chip opens the option list in place, just under
                        // this row. The list is drawn on the same layer and in
                        // the same scroll area as the chip, so picking is an
                        // ordinary click rather than a click inside a floating
                        // popup (whose first frame is a non-interactive sizing
                        // pass and whose layer hit-testing lags a frame).
                        let current_index = match &current {
                            ParamValue::Choice(c) => *c as usize,
                            _ => 0,
                        };
                        let is_open = app.color_choice_open.as_ref().is_some_and(|open| open.matches(clip, effect_index, p.id));
                        let glyph = if is_open { "▴" } else { "▾" };
                        let text = format!("{} {glyph}", options.get(current_index).copied().unwrap_or("?"));
                        if crate::ui::chip_button(ui, &format!("ff-color-choice-{}", p.id), &text, "Choose this option").clicked() {
                            app.color_choice_open = if is_open { None } else { Some(ChoiceOpen::new(clip, effect_index, p.id)) };
                        }
                    }
                    filmcraft_project::ParamKind::Color => {
                        // The engine accepts `#rrggbb`/`#rrggbbaa` strings for
                        // colour parameters, so the row edits that spelling and
                        // writes it back canonically. The draft is per parameter
                        // and reloads when the document value it was loaded from
                        // changes (an undo, a reset, a keyframe).
                        let current_hex = filmcraft_color::to_hex(current.as_color().unwrap_or([0.0, 0.0, 0.0, 1.0]));
                        let draft = app.color_drafts.row(effect_index, p.id, &current_hex);
                        ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-hex-{}", p.id))).desired_width(80.0));
                        if crate::ui::chip_button(ui, &format!("ff-color-hex-set-{}", p.id), "Set", "Set this colour from #rrggbb or #rrggbbaa").clicked() {
                            match filmcraft_color::parse_hex(&draft.text) {
                                Some(color) => {
                                    let hex = filmcraft_color::to_hex(color);
                                    draft.loaded = hex.clone();
                                    draft.text = hex.clone();
                                    writes.push((p.id.to_string(), serde_json::json!(hex), animated.then_some(app.playhead.0), false, false));
                                }
                                None => invalid = Some("A colour is #rrggbb or #rrggbbaa".to_string()),
                            }
                        }
                        // The eyedropper arms this row and lets one click on the
                        // program picture supply the colour, which is how a key
                        // colour is normally chosen.
                        let armed = app.color_pick.as_ref().is_some_and(|target| target.matches(clip, effect_index, p.id));
                        let pick = if armed { "picking…" } else { "pick" };
                        if crate::ui::chip_button(ui, &format!("ff-color-pick-{}", p.id), pick, "Pick this colour from the program monitor").clicked() {
                            picks.push(p.id.to_string());
                        }
                    }
                    filmcraft_project::ParamKind::Angle => {
                        // An angle is a plain Float in degrees. There is no range
                        // in the definition, so text entry is honest where a
                        // slider would invent bounds; the draft reloads like the
                        // colour row's.
                        let current_angle = format!("{:.1}", current.as_f64().unwrap_or_default());
                        let draft = app.color_drafts.row(effect_index, p.id, &current_angle);
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.text)
                                .id(egui::Id::new(format!("ff-color-angle-{}", p.id)))
                                .desired_width(56.0)
                                .hint_text("°"),
                        );
                        if crate::ui::chip_button(ui, &format!("ff-color-angle-set-{}", p.id), "Set", "Set this angle in degrees").clicked() {
                            let text = draft.text.trim().trim_end_matches('°').trim();
                            match text.parse::<f64>() {
                                Ok(deg) if deg.is_finite() => {
                                    let canonical = format!("{deg:.1}");
                                    draft.loaded = canonical.clone();
                                    draft.text = canonical;
                                    writes.push((p.id.to_string(), serde_json::json!(deg), animated.then_some(app.playhead.0), false, false));
                                }
                                _ => invalid = Some("An angle is a number of degrees, e.g. 45 or -60".to_string()),
                            }
                        }
                    }
                    filmcraft_project::ParamKind::Point => {
                        // A point is two coordinates, and the engine takes the
                        // pair as `[x, y]`. A NaN coordinate is the project's
                        // "auto" spelling, but JSON cannot carry NaN, so a
                        // write needs both coordinates spelled as numbers.
                        let (x, y) = match &current {
                            ParamValue::Vec2(v) => (v.x, v.y),
                            _ => (f64::NAN, f64::NAN),
                        };
                        let point_text = |v: f64| if v.is_nan() { "auto".to_string() } else { format!("{v:.1}") };
                        // The two fields need two drafts at once, and a draft
                        // borrow is exclusive, so each field's text is read
                        // before the next draft is asked for.
                        let x_text = {
                            let draft = app.color_drafts.row(effect_index, &format!("{}.x", p.id), &point_text(x));
                            ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-point-x-{}", p.id))).desired_width(52.0));
                            draft.text.clone()
                        };
                        let y_text = {
                            let draft = app.color_drafts.row(effect_index, &format!("{}.y", p.id), &point_text(y));
                            ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-point-y-{}", p.id))).desired_width(52.0));
                            draft.text.clone()
                        };
                        if crate::ui::chip_button(ui, &format!("ff-color-point-set-{}", p.id), "Set", "Set this point from two numbers").clicked() {
                            match (parse_coordinate(&x_text), parse_coordinate(&y_text)) {
                                (Some(x), Some(y)) => {
                                    let canonical_x = format!("{x:.1}");
                                    let canonical_y = format!("{y:.1}");
                                    let draft = app.color_drafts.row(effect_index, &format!("{}.x", p.id), &canonical_x);
                                    draft.loaded = canonical_x.clone();
                                    draft.text = canonical_x;
                                    let draft = app.color_drafts.row(effect_index, &format!("{}.y", p.id), &canonical_y);
                                    draft.loaded = canonical_y.clone();
                                    draft.text = canonical_y;
                                    writes.push((p.id.to_string(), serde_json::json!([x, y]), animated.then_some(app.playhead.0), false, false));
                                }
                                _ => invalid = Some("A point needs two numbers, e.g. 12 and -4".to_string()),
                            }
                        }
                    }
                    filmcraft_project::ParamKind::Text => {
                        // Text is a plain string in the document and the
                        // engine takes a JSON string; Set writes exactly what
                        // the field holds, so an empty field clears it.
                        let current_text = match &current {
                            ParamValue::Text(text) => text.clone(),
                            _ => String::new(),
                        };
                        let draft = app.color_drafts.row(effect_index, p.id, &current_text);
                        ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-text-{}", p.id))).desired_width(140.0));
                        if crate::ui::chip_button(ui, &format!("ff-color-text-set-{}", p.id), "Set", "Set this text").clicked() {
                            let text = draft.text.clone();
                            draft.loaded = text.clone();
                            writes.push((p.id.to_string(), serde_json::json!(text), None, false, false));
                        }
                    }
                    filmcraft_project::ParamKind::Wheel => {
                        // A wheel offset is an x/y pair in -1..1, stored as a
                        // Vec2 exactly like a point. The row names both
                        // numbers and Set writes them as `[x, y]`.
                        let (x, y) = match &current {
                            ParamValue::Vec2(v) => (v.x, v.y),
                            _ => (0.0, 0.0),
                        };
                        let wheel_text = |v: f64| format!("{v:.2}");
                        let x_text = {
                            let draft = app.color_drafts.row(effect_index, &format!("{}.x", p.id), &wheel_text(x));
                            ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-wheel-x-{}", p.id))).desired_width(52.0));
                            draft.text.clone()
                        };
                        let y_text = {
                            let draft = app.color_drafts.row(effect_index, &format!("{}.y", p.id), &wheel_text(y));
                            ui.add(egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new(format!("ff-color-wheel-y-{}", p.id))).desired_width(52.0));
                            draft.text.clone()
                        };
                        if crate::ui::chip_button(ui, &format!("ff-color-wheel-set-{}", p.id), "Set", "Set this wheel offset from two numbers").clicked() {
                            match (parse_coordinate(&x_text), parse_coordinate(&y_text)) {
                                (Some(x), Some(y)) => {
                                    let canonical_x = format!("{x:.2}");
                                    let canonical_y = format!("{y:.2}");
                                    let draft = app.color_drafts.row(effect_index, &format!("{}.x", p.id), &canonical_x);
                                    draft.loaded = canonical_x.clone();
                                    draft.text = canonical_x;
                                    let draft = app.color_drafts.row(effect_index, &format!("{}.y", p.id), &canonical_y);
                                    draft.loaded = canonical_y.clone();
                                    draft.text = canonical_y;
                                    writes.push((p.id.to_string(), serde_json::json!([x, y]), animated.then_some(app.playhead.0), false, false));
                                }
                                _ => invalid = Some("A wheel offset needs two numbers, e.g. 0.5 and -0.25".to_string()),
                            }
                        }
                    }
                    filmcraft_project::ParamKind::Curve { .. } => {
                        // A curve is control points in the project's 0..1
                        // domain, stored as `[[x, y], ...]`. The field spells
                        // the points as `x,y` pairs so the whole curve is one
                        // line of text; x must rise, because a point set with
                        // two values at one x has no single reading.
                        let points = match &current {
                            ParamValue::Curve(points) => points.clone(),
                            _ => Vec::new(),
                        };
                        let text = format_curve(&points);
                        let draft = app.color_drafts.row(effect_index, p.id, &text);
                        ui.add(
                            egui::TextEdit::singleline(&mut draft.text)
                                .id(egui::Id::new(format!("ff-color-curve-{}", p.id)))
                                .desired_width(180.0)
                                .hint_text("0,0 0.5,0.25 1,1"),
                        );
                        if crate::ui::chip_button(ui, &format!("ff-color-curve-set-{}", p.id), "Set", "Set this curve from x,y points").clicked() {
                            match parse_curve(&draft.text) {
                                Some(points) => {
                                    let text = format_curve(&points);
                                    draft.loaded = text.clone();
                                    draft.text = text;
                                    writes.push((p.id.to_string(), serde_json::json!(points), None, false, false));
                                }
                                None => invalid = Some("A curve is points like 0,0 0.5,0.25 1,1, each in 0..1 with x rising".to_string()),
                            }
                        }
                    }
                    _ => {
                        ui.label(format!("{} — not editable in this workspace yet", p.label));
                    }
                }
            });
            // The open choice list sits directly under its row, in the same
            // column and on the same layer, so every option chip is laid out
            // and clicked exactly like the row's own controls.
            if app.color_choice_open.as_ref().is_some_and(|open| open.matches(clip, effect_index, p.id))
                && let filmcraft_project::ParamKind::Choice(options) = &p.kind
            {
                let current_index = match &current {
                    ParamValue::Choice(c) => *c as usize,
                    _ => 0,
                };
                let mut picked = None;
                ui.horizontal_wrapped(|ui| {
                    for (index, option) in options.iter().enumerate() {
                        if crate::ui::chip_button(ui, &format!("ff-color-choice-{}-option-{}", p.id, index), option, "Choose this option").clicked() {
                            picked = Some(index);
                        }
                    }
                });
                if let Some(index) = picked {
                    app.color_choice_open = None;
                    if index != current_index {
                        writes.push((p.id.to_string(), serde_json::json!(index), None, false, false));
                    }
                }
            }
            // Animatable parameters whose value the panel can render carry the
            // keyframe row: a Float or Angle reads as a number, a Color as hex,
            // a Point or Wheel as an x,y pair. The stopwatch keys the value at
            // the playhead and a chip per key deletes exactly that key (the
            // engine toggles and restores the removed value when the track
            // empties). Bool, Choice, Curve and Text are not animatable in the
            // project crate.
            if p.animatable
                && matches!(
                    &p.kind,
                    filmcraft_project::ParamKind::Float { .. }
                        | filmcraft_project::ParamKind::Color
                        | filmcraft_project::ParamKind::Angle
                        | filmcraft_project::ParamKind::Point
                        | filmcraft_project::ParamKind::Wheel
                )
            {
                ui.horizontal(|ui| {
                    if crate::ui::glyph_button(
                        ui,
                        &format!("ff-color-key-{}", p.id),
                        "◆+",
                        &format!("Keyframe at the playhead (media time {:.2}s)", key_time.seconds()),
                    )
                    .clicked()
                    {
                        key_toggles.push(p.id.to_string());
                    }
                    if animated {
                        let keys: Vec<(i64, ParamValue)> = instance
                            .params
                            .get(p.id)
                            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.clone())).collect())
                            .unwrap_or_default();
                        if crate::ui::chip_button(ui, &format!("ff-color-key-clear-{}", p.id), "clear", "Remove all keys of this parameter").clicked() {
                            clears.push(p.id.to_string());
                        }
                        ui.label(format!("{} key{}: ", keys.len(), if keys.len() == 1 { "" } else { "s" }));
                        for (t, value) in keys {
                            // A colour key reads as hex, a Vec2 key as x,y, and
                            // a scalar key as its one-decimal number.
                            let text = key_chip_text(&value, t);
                            if crate::ui::chip_button(ui, &format!("ff-color-key-del-{}-{}", p.id, t), &text, "Delete this keyframe").clicked() {
                                deletions.push((p.id.to_string(), t));
                            }
                        }
                    }
                });
            }
        }
    });
    if let Some(message) = invalid {
        app.status = message;
    }
    for param in picks {
        let armed = app.color_pick.as_ref().is_some_and(|target| target.matches(clip, effect_index, &param));
        if armed {
            app.color_pick = None;
            app.status = "Colour picking cancelled".to_string();
        } else {
            app.color_pick = Some(PickTarget::new(clip, effect_index, &param));
            app.status = "Click the picture to pick the colour".to_string();
        }
    }
    for (param, value, time, merge, begin) in writes {
        let mut params = serde_json::json!({"clip": clip.0, "effect": effect_index, "param": param, "value": value});
        // An animated parameter's write is a keyframe write: name the
        // playhead the row displays, rather than letting the engine fall back
        // to the session playhead. They agree while the app keeps them in
        // step, and the stopwatch already keys at `app.playhead`, so the row
        // must not write somewhere else.
        if let Some(t) = time {
            params["time"] = serde_json::json!(t);
        }
        // A slider drag shares one history key; `begin` opens a new step on
        // the press frame.
        if merge {
            params["merge"] = serde_json::json!(true);
        }
        if begin {
            params["begin"] = serde_json::json!(true);
        }
        if let Err(e) = app.execute("effects.setParam", params) {
            app.status = e;
        }
    }
    for param in resets {
        match reset_parameter(app, clip, effect_index, &param) {
            Ok(()) => app.status = "Parameter reset".to_string(),
            Err(e) => app.status = e,
        }
    }
    for param in key_toggles {
        // The engine's `effects.addKeyframe` toggles at the playhead, so read
        // the track after the edit to name what actually happened.
        let params = serde_json::json!({"clip": clip.0, "effect": effect_index, "param": param, "time": app.playhead.0});
        match app.execute("effects.addKeyframe", params) {
            Ok(_) => {
                let present = app
                    .sequence()
                    .and_then(|sequence| sequence.find_item(clip))
                    .and_then(|(_, item)| item.effects.get(effect_index))
                    .and_then(|effect| effect.params.get(&param))
                    .is_some_and(|param| param.keyframes.binary_search_by_key(&key_time, |key| key.time).is_ok());
                app.status = if present { "Keyframe added" } else { "Keyframe removed" }.to_string();
            }
            Err(e) => app.status = e,
        }
    }
    for param in clears {
        // The engine has no clear-all command, but its stopwatch toggle removes
        // the track when one exists and holds the value at the playhead - the
        // result Clear needs. It is only offered on an animated row, so the
        // toggle can never add a key by accident.
        let params = serde_json::json!({"clip": clip.0, "effect": effect_index, "param": param});
        match app.execute("effects.toggleAnimation", params) {
            Ok(_) => app.status = "Keys cleared".to_string(),
            Err(e) => app.status = e,
        }
    }
    for (param, tick) in deletions {
        let params = serde_json::json!({"clip": clip.0, "effect": effect_index, "param": param, "mediaTime": tick});
        match app.execute("effects.deleteKeyframe", params) {
            Ok(_) => app.status = "Keyframe removed".to_string(),
            Err(e) => app.status = e,
        }
    }
}

/// The eyedropper: while a colour row's Pick chip is armed, the program
/// picture is clickable and a click writes the pixel under the pointer back to
/// that parameter as `#rrggbb` (or `#rrggbbaa` when it is not opaque), one
/// undoable `effects.setParam`. Clicking again, or Escape, disarms it.
fn pick_color(app: &mut App, ui: &mut egui::Ui, picture: egui::Rect) {
    let Some(target) = app.color_pick.clone() else { return };
    let Some(size) = app.monitor.as_ref().map(|m| m.size) else { return };
    if size.0 == 0 || size.1 == 0 {
        return;
    }
    // The monitor letterboxes the picture with this same fit, so screen points
    // map to image pixels through one uniform scale.
    let fitted = crate::ui::fit_rect(picture, size);
    let response = ui.interact(fitted, egui::Id::new("ff-color-pick-monitor"), egui::Sense::click());
    ui.painter().rect_stroke(fitted, 0.0, egui::Stroke::new(2.0, crate::ui::ACCENT_HI), egui::StrokeKind::Inside);
    if response.clicked()
        && let Some(pointer) = response.interact_pointer_pos()
    {
        // Clamp just inside the edge so a click on the border still names a
        // pixel rather than the row after the image.
        let fx = ((pointer.x - fitted.min.x) / fitted.width()).clamp(0.0, 0.999_999);
        let fy = ((pointer.y - fitted.min.y) / fitted.height()).clamp(0.0, 0.999_999);
        let x = (fx * size.0 as f32) as usize;
        let y = (fy * size.1 as f32) as usize;
        let pixel = app.monitor.as_ref().and_then(|m| m.image.pixels.get(y * m.image.size[0] + x)).copied();
        if let Some(pixel) = pixel {
            let [r, g, b, a] = pixel.to_srgba_unmultiplied();
            let hex = filmcraft_color::to_hex([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0]);
            let params = serde_json::json!({"clip": target.clip.0, "effect": target.effect, "param": target.param.clone(), "value": hex});
            match app.execute("effects.setParam", params) {
                Ok(_) => {
                    app.status = format!("Picked {hex}");
                    // The row must show the colour the document now holds, not
                    // the one it was loaded from before the click.
                    if let Some(draft) = app.color_drafts.rows.get_mut(&(target.effect, target.param)) {
                        draft.loaded = hex.clone();
                        draft.text = hex;
                    }
                }
                Err(e) => app.status = e,
            }
        }
    }
    if response.clicked() || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
        app.color_pick = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use filmcraft_project::ClipId;
    use serde_json::json;

    /// A 24 fps sequence with one 10 s Bars & Tone pair placed at zero.
    fn color_app() -> (App, ClipId) {
        let mut app = App::new();
        app.execute("file.newSequence", json!({"name": "Color", "fps": 24, "video": 1, "audio": 1})).expect("create the sequence");
        let item = app.execute("file.newBarsAndTone", json!({"seconds": 10.0})).expect("add bars")["item"].as_u64().expect("the item id");
        let placed = app.execute("timeline.place", json!({"item": item, "track": "V1", "audioTrack": "A1", "seconds": 0.0})).expect("place the clip");
        (app, ClipId(placed["clips"][0].as_u64().expect("the video clip id")))
    }

    fn effect_index(app: &App, clip: ClipId) -> usize {
        app.sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
            .expect("the clip carries the intrinsic motion effect")
    }

    fn value(app: &App, clip: ClipId, effect: &str, param: &str) -> f64 {
        app.sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effect(effect))
            .and_then(|effect| effect.param(param))
            .and_then(|param| param.value.as_f64())
            .unwrap_or_else(|| panic!("{effect}/{param} is set"))
    }

    fn set(app: &mut App, clip: ClipId, effect: &str, param: &str, value: f64) {
        app.execute("effects.setParam", json!({"clip": clip.0, "effect": effect, "param": param, "value": value})).expect("set the parameter");
    }

    #[test]
    fn resetting_an_effect_restores_every_parameter_in_one_undo_step() {
        let (mut app, clip) = color_app();
        let index = effect_index(&app, clip);
        set(&mut app, clip, "motion", "scale", 150.0);
        set(&mut app, clip, "motion", "rotation", 30.0);

        reset_effect(&mut app, clip, index).expect("the effect resets");

        assert_eq!(value(&app, clip, "motion", "scale"), 100.0, "scale returns to its default");
        assert_eq!(value(&app, clip, "motion", "rotation"), 0.0, "rotation returns to its default");
        app.session.execute("edit.undo", json!({})).expect("one undo");
        assert_eq!(value(&app, clip, "motion", "scale"), 150.0, "one Ctrl+Z restores the whole effect");
        assert_eq!(value(&app, clip, "motion", "rotation"), 30.0, "both parameters come back together");
    }

    #[test]
    fn resetting_one_parameter_leaves_the_others_alone() {
        let (mut app, clip) = color_app();
        let index = effect_index(&app, clip);
        set(&mut app, clip, "motion", "scale", 150.0);
        set(&mut app, clip, "motion", "rotation", 30.0);

        reset_parameter(&mut app, clip, index, "rotation").expect("the parameter resets");

        assert_eq!(value(&app, clip, "motion", "rotation"), 0.0, "rotation returns to its default");
        assert_eq!(value(&app, clip, "motion", "scale"), 150.0, "the other parameter is untouched");
        app.session.execute("edit.undo", json!({})).expect("one undo");
        assert_eq!(value(&app, clip, "motion", "rotation"), 30.0, "one Ctrl+Z restores just that parameter");
    }

    #[test]
    fn resetting_an_unknown_parameter_reports_the_engine_error() {
        let (mut app, clip) = color_app();
        let index = effect_index(&app, clip);
        set(&mut app, clip, "motion", "rotation", 30.0);

        let error = reset_parameter(&mut app, clip, index, "nope").expect_err("there is no such parameter");

        assert!(error.contains("no param `nope`"), "the engine's own message reaches the panel: {error}");
        assert_eq!(value(&app, clip, "motion", "rotation"), 30.0, "a refused reset changes nothing");
    }

    #[test]
    fn a_key_chip_spells_each_kind_in_its_own_units() {
        let at = filmcraft_time::Tick(2 * filmcraft_time::TICKS_PER_SECOND).0;
        let read = |json: serde_json::Value| -> ParamValue { serde_json::from_value(json).expect("a parameter value") };

        assert_eq!(key_chip_text(&read(json!({"Float": 1.5})), at), "×1.5@2.00s", "a scalar keeps one decimal");
        assert_eq!(key_chip_text(&read(json!({"Vec2": {"x": 12.0, "y": -4.0}})), at), "×12.00,-4.00@2.00s", "a point or wheel reads as x,y");
        assert_eq!(key_chip_text(&read(json!({"Color": [1.0, 0.0, 0.0, 1.0]})), at), "×#ff0000@2.00s", "a colour keeps its hex");
    }
}
