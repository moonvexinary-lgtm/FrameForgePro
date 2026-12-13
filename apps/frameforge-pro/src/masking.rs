//! The Masking workspace: real FilmCraft masks on the selected video clip,
//! their feather/opacity/mode, and the engine's own mask tracker. Below that,
//! [`crate::roto`] hosts the real Roto AI (XMem) panel: consent, verification
//! and one propagation job per run. XMem is never downloaded or bundled, and
//! the panel claims nothing it did not measure.

use filmcraft_project::{ClipId, EffectKind};

use crate::app::App;
use crate::ui;

#[derive(Clone, Copy)]
enum MaskShape {
    Ellipse,
    Rectangle,
}

/// The clip the Masking workspace edits: the selection when it is on a video
/// track, otherwise the first video clip.
fn current_clip(app: &App) -> Option<ClipId> {
    app.selection.filter(|clip| on_video_track(app, *clip)).or_else(|| first_video_clip(app))
}

/// The mask tools, as a dock panel (T93).
pub(crate) fn tools_panel(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect) {
    let clip = current_clip(app);
    mask_tools(app, ui, rect, clip);
}

/// The program monitor with the on-canvas mask handles, as a dock panel.
pub(crate) fn canvas_panel(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect) {
    if let Some(picture) = crate::edit::monitor_panel(app, ui, rect) {
        let clip = current_clip(app);
        canvas_vertices(app, ui, picture, clip);
    }
}

/// The mask inspector, as a dock panel.
pub(crate) fn inspector_panel(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect) {
    let clip = current_clip(app);
    mask_inspector(app, ui, rect, clip);
}

fn on_video_track(app: &App, clip: ClipId) -> bool {
    app.sequence().is_some_and(|seq| seq.video_tracks.iter().any(|track| track.items.iter().any(|item| item.id == clip)))
}

fn first_video_clip(app: &App) -> Option<ClipId> {
    let seq = app.sequence()?;
    seq.video_tracks.iter().flat_map(|track| track.items.iter()).map(|item| item.id).next()
}

fn mask_effect(app: &App, clip: ClipId) -> Option<usize> {
    let seq = app.sequence()?;
    let (_, item) = seq.find_item(clip)?;
    item.effects.iter().position(|effect| effect.effect != "motion" && effect.def().is_some_and(|def| def.kind == EffectKind::Video))
}

fn mask_tools(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect, clip: Option<ClipId>) {
    ui.painter().rect_filled(rect, 0.0, ui::BG_PANEL);
    ui.painter().line_segment([rect.right_top(), rect.right_bottom()], egui::Stroke::new(1.0, ui::LINE_DARK));
    let mut panel = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt("mask-tools"));
    ui::panel_header(&mut panel, "Masking");
    let Some(clip) = clip else {
        panel.add_space(6.0);
        panel.label(ui::hint("Select a video clip on the timeline to mask it."));
        return;
    };
    let name = app.sequence().and_then(|seq| seq.find_item(clip).map(|(_, item)| item.name.clone())).unwrap_or_else(|| "Video clip".to_string());
    panel.label(egui::RichText::new(name).size(11.0).color(ui::TEXT_MID));
    let has_maskable = mask_effect(app, clip).is_some();
    if !has_maskable {
        panel.add_space(3.0);
        panel.label(ui::hint("This clip has no maskable video effect yet."));
        if ui::accent_button(&mut panel, "Add Opacity Effect").clicked() {
            match app.execute("effects.apply", serde_json::json!({ "clips": [clip.0], "effect": "opacity" })) {
                Ok(_) => app.status = "Opacity effect added; masks can now be created".to_string(),
                Err(e) => app.status = e,
            }
        }
        return;
    }

    ui::section(&mut panel, "NEW MASK");
    panel.horizontal(|ui| {
        if ui.small_button("Ellipse").clicked() {
            create_mask(app, clip, MaskShape::Ellipse);
        }
        if ui.small_button("Rectangle").clicked() {
            create_mask(app, clip, MaskShape::Rectangle);
        }
    });
    panel.add(egui::Slider::new(&mut app.mask_feather, 0.0..=200.0).text("Feather"));
    panel.add(egui::Slider::new(&mut app.mask_opacity, 0.0..=100.0).text("Opacity"));
    panel.checkbox(&mut app.mask_inverted, "Invert");

    let masks = list_masks(app, clip);
    ui::spaced_rule(&mut panel);
    ui::section(&mut panel, "MASKS ON THIS CLIP");
    if masks.is_empty() {
        panel.label(ui::hint("No masks yet. Add an ellipse or rectangle above."));
    }
    let mut chosen = None;
    for mask in &masks {
        let layer = mask["mask"].as_u64().unwrap_or(0);
        let effect = mask["effect"].as_u64().unwrap_or(0) as usize;
        let name = mask["name"].as_str().unwrap_or("Mask").to_string();
        let selected = mask["selected"].as_bool().unwrap_or(false);
        let (row, response) = panel.allocate_exact_size(egui::vec2(panel.available_width(), 30.0), egui::Sense::click());
        if response.hovered() {
            panel.painter().rect_filled(row, 3.0, if selected { ui::ACCENT_SEL } else { ui::BG_HOVER });
        } else if selected {
            panel.painter().rect_filled(row, 3.0, ui::ACCENT_SEL);
        }
        if selected {
            ui::selected_bar(panel.painter(), row);
        }
        panel.painter().circle_stroke(row.left_center() + egui::vec2(11.0, 0.0), 5.0, egui::Stroke::new(1.0, ui::ACCENT));
        panel.painter().text(
            row.left_center() + egui::vec2(22.0, 0.0),
            egui::Align2::LEFT_CENTER,
            &name,
            egui::FontId::proportional(10.5),
            if selected { ui::TEXT_HI } else { ui::TEXT_MID },
        );
        panel.painter().text(
            row.right_center() - egui::vec2(6.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            format!("E{} M{}", effect + 1, layer + 1),
            egui::FontId::monospace(9.0),
            ui::TEXT_OFF,
        );
        if response.clicked() {
            chosen = Some((effect, layer as usize, name));
        }
    }
    if let Some((effect, mask, name)) = chosen {
        let _ = app.execute("masks.select", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": mask }));
        app.mask_name = name;
        app.status = "Mask selected".to_string();
    }

    ui::spaced_rule(&mut panel);
    panel.label(ui::hint(
        "Masks are applied by the renderer. The engine's mask tracker follows the selected mask on this clip; XMem is a separate, not-yet-wired R3 path.",
    ));
}

fn create_mask(app: &mut App, clip: ClipId, shape: MaskShape) {
    let Some(effect) = mask_effect(app, clip) else {
        app.status = "Add a video effect before creating a mask".to_string();
        return;
    };
    let (w, h) = app.sequence().map(|seq| (seq.settings.width as f64, seq.settings.height as f64)).unwrap_or((1280.0, 720.0));
    let params = serde_json::json!({
        "clip": clip.0,
        "effect": effect,
        "shape": match shape {
            MaskShape::Ellipse => "ellipse",
            MaskShape::Rectangle => "rectangle",
        },
        "center": [w / 2.0, h / 2.0],
        "size": [w * 0.36, h * 0.46],
    });
    let feather = app.mask_feather;
    let opacity = app.mask_opacity;
    let inverted = app.mask_inverted;
    match app.execute("masks.add", params) {
        Ok(value) => {
            let mask = value["mask"].as_u64().unwrap_or(0) as usize;
            let effect = value["effect"].as_u64().unwrap_or(0) as usize;
            let name = value["name"].as_str().unwrap_or("Mask").to_string();
            let _ = app.execute(
                "masks.set",
                serde_json::json!({
                    "clip": clip.0,
                    "effect": effect,
                    "mask": mask,
                    "feather": feather,
                    "opacity": opacity,
                    "inverted": inverted,
                }),
            );
            app.mask_name = name;
            app.status = "Mask created".to_string();
        }
        Err(e) => app.status = e,
    }
}

fn list_masks(app: &mut App, clip: ClipId) -> Vec<serde_json::Value> {
    app.session
        .execute("masks.list", serde_json::json!({ "clip": clip.0 }))
        .ok()
        .and_then(|value| value["masks"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter(|mask| mask["clip"].as_u64() == Some(clip.0))
        .collect()
}

/// The selected mask's outline and vertex handles over the program picture. A
/// handle drag sends the engine's `masks.moveVertex` with an absolute `to`
/// point, so it follows the pointer exactly. Each gesture gets its own merge
/// key: every frame of one drag folds into a single undo step, and the next
/// drag is a new step rather than joining the last one.
fn canvas_vertices(app: &mut App, ui: &mut egui::Ui, picture: egui::Rect, clip: Option<ClipId>) {
    let Some(clip) = clip else { return };
    let Some((width, height)) = app.sequence().map(|seq| (seq.settings.width.max(1), seq.settings.height.max(1))) else { return };
    let masks = list_masks(app, clip);
    let Some(mask) = masks.iter().find(|mask| mask["selected"].as_bool().unwrap_or(false)).or_else(|| masks.first()) else {
        return;
    };
    let effect = mask["effect"].as_u64().unwrap_or(0) as usize;
    let index = mask["mask"].as_u64().unwrap_or(0) as usize;
    let vertices: Vec<([f64; 2], [f64; 2], [f64; 2])> = mask["path"]["vertices"]
        .as_array()
        .map(|vertices| vertices.iter().filter_map(|v| Some((point_of(&v["p"])?, point_of(&v["in"])?, point_of(&v["out"])?))).collect())
        .unwrap_or_default();
    if vertices.len() < 3 {
        return;
    }
    // The monitor letterboxes the picture with this same fit, so mask pixels
    // and screen points share one uniform scale.
    let picture = ui::fit_rect(picture, (width, height));
    let scale = picture.width() / width as f32;
    if scale <= 0.0 {
        return;
    }
    let screen = |point: [f64; 2]| egui::pos2(picture.min.x + point[0] as f32 * scale, picture.min.y + point[1] as f32 * scale);
    let outline: Vec<egui::Pos2> = vertices.iter().map(|(point, _, _)| screen(*point)).collect();
    let painter = ui.painter();
    for pair in outline.windows(2) {
        painter.line_segment([pair[0], pair[1]], egui::Stroke::new(1.0, ui::ACCENT));
    }
    painter.line_segment([outline[outline.len() - 1], outline[0]], egui::Stroke::new(1.0, ui::ACCENT));

    // A `masks.moveVertex` gesture: the vertex, which of its three handles the
    // pointer grabbed, and the mask-space point under the pointer.
    let mut moved: Option<(usize, &'static str, [f64; 2])> = None;
    for (vertex, (point, t_in, t_out)) in vertices.iter().enumerate() {
        let centre = screen(*point);
        if let Some(to) = overlay_dot(ui, egui::Id::new(format!("ff-mask-handle-{vertex}")), centre, 4.5, picture, scale) {
            moved = Some((vertex, "point", to));
        }
        // Only a smooth vertex has tangents; a corner's are zero, so it shows
        // one dot and its curve has nothing to pull.
        for (handle, tangent) in [("in", t_in), ("out", t_out)] {
            if *tangent == [0.0, 0.0] {
                continue;
            }
            let tip = screen([point[0] + tangent[0], point[1] + tangent[1]]);
            ui.painter().line_segment([centre, tip], egui::Stroke::new(1.0, ui::TEXT_LO));
            if let Some(to) = overlay_dot(ui, egui::Id::new(format!("ff-mask-tangent-{vertex}-{handle}")), tip, 3.0, picture, scale) {
                moved = Some((vertex, handle, to));
            }
        }
    }
    if let Some((vertex, handle, to)) = moved {
        let key = ui.ctx().data(|data| data.get_temp::<String>(egui::Id::new("ff-mask-drag-key"))).unwrap_or_else(|| "mask-vertex".to_string());
        let params = serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "vertex": vertex, "handle": handle, "to": to, "merge": key });
        match app.execute("masks.moveVertex", params) {
            Ok(_) => app.status = if handle == "point" { "Vertex moved" } else { "Tangent moved" }.to_string(),
            Err(e) => app.status = e,
        }
    }
}

/// One draggable dot over the picture. Returns the pointer's mask-space point
/// while the dot is being dragged, and starts a fresh merge key at the gesture.
fn overlay_dot(ui: &egui::Ui, id: egui::Id, centre: egui::Pos2, radius: f32, picture: egui::Rect, scale: f32) -> Option<[f64; 2]> {
    let hit = egui::Rect::from_center_size(centre, egui::vec2(radius * 4.0, radius * 4.0));
    let response = ui.interact(hit, id, egui::Sense::drag());
    let hot = response.hovered() || response.dragged();
    let shown = if hot { radius * 1.35 } else { radius };
    ui.painter().circle_filled(centre, shown, if hot { ui::ACCENT_HI } else { ui::ACCENT });
    ui.painter().circle_stroke(centre, shown, egui::Stroke::new(1.0, egui::Color32::WHITE));
    if response.drag_started() {
        ui.ctx().data_mut(|data| {
            let serial = data.get_temp::<u64>(egui::Id::new("ff-mask-drag-serial")).unwrap_or(0) + 1;
            data.insert_temp(egui::Id::new("ff-mask-drag-serial"), serial);
            data.insert_temp(egui::Id::new("ff-mask-drag-key"), format!("mask-vertex-{serial}"));
        });
    }
    let pointer = response.interact_pointer_pos().filter(|_| response.dragged())?;
    Some([((pointer.x - picture.min.x) / scale) as f64, ((pointer.y - picture.min.y) / scale) as f64])
}

/// A two-number point from the engine's JSON, `[x, y]`.
fn point_of(value: &serde_json::Value) -> Option<[f64; 2]> {
    Some([value[0].as_f64()?, value[1].as_f64()?])
}

fn mask_inspector(app: &mut App, ui: &mut egui::Ui, rect: egui::Rect, clip: Option<ClipId>) {
    ui.painter().rect_filled(rect, 0.0, ui::BG_PANEL);
    ui.painter().line_segment([rect.left_top(), rect.left_bottom()], egui::Stroke::new(1.0, ui::LINE_DARK));
    let mut panel = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt("mask-inspector"));
    ui::panel_header(&mut panel, "Mask Properties");
    let Some(clip) = clip else {
        panel.add_space(6.0);
        panel.label(ui::hint("No video clip selected."));
        return;
    };
    let masks = list_masks(app, clip);
    let selected = masks.iter().find(|mask| mask["selected"].as_bool().unwrap_or(false)).or_else(|| masks.first()).cloned();
    if let Some(mask) = selected {
        let effect = mask["effect"].as_u64().unwrap_or(0) as usize;
        let index = mask["mask"].as_u64().unwrap_or(0) as usize;
        let name = mask["name"].as_str().unwrap_or("Mask").to_string();
        let mode = mask["mode"].as_str().unwrap_or("Add").to_string();
        let inverted = mask["inverted"].as_bool().unwrap_or(false);
        let mut feather = mask["feather"].as_f64().unwrap_or(0.0) as f32;
        let mut opacity = mask["opacity"].as_f64().unwrap_or(100.0) as f32;
        let mut expansion = mask["expansion"].as_f64().unwrap_or(0.0) as f32;
        let vertices = mask["path"]["vertices"].as_array().map(|a| a.len()).unwrap_or(0);
        let keyframes = mask["pathKeyframes"].as_array().map(|a| a.len()).unwrap_or(0);

        panel.label(egui::RichText::new(&name).size(13.0).strong().color(ui::TEXT_HI));
        panel.label(ui::hint(&format!("Effect {}  -  mask {}  -  {} vertices", effect + 1, index + 1, vertices)));
        ui::section(&mut panel, "NAME");
        let width = panel.available_width();
        panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut app.mask_name));
        panel.horizontal(|ui| {
            if ui.small_button("Rename").clicked() {
                let new_name = app.mask_name.clone();
                set_mask(app, clip, effect, index, serde_json::json!({ "name": new_name }));
            }
            if ui.small_button("Load Name").clicked() {
                app.mask_name = name.clone();
            }
        });
        ui::section(&mut panel, "MASK");
        let labels = ["Add", "Subtract", "Intersect", "Lighten", "Darken", "Difference", "None"];
        egui::ComboBox::from_id_salt("mask-mode").selected_text(&mode).show_ui(&mut panel, |ui| {
            for label in labels {
                if ui.selectable_label(mode == label, label).clicked() {
                    set_mask(app, clip, effect, index, serde_json::json!({ "mode": label }));
                }
            }
        });
        let mut any = false;
        any |= panel.add(egui::Slider::new(&mut feather, 0.0..=200.0).text("Feather")).changed();
        any |= panel.add(egui::Slider::new(&mut opacity, 0.0..=100.0).text("Opacity")).changed();
        any |= panel.add(egui::Slider::new(&mut expansion, -200.0..=200.0).text("Expansion")).changed();
        let mut inv = inverted;
        let inv_changed = panel.checkbox(&mut inv, "Inverted").changed();
        if any {
            set_mask(app, clip, effect, index, serde_json::json!({ "feather": feather, "opacity": opacity, "expansion": expansion }));
        }
        if inv_changed {
            set_mask(app, clip, effect, index, serde_json::json!({ "inverted": inv }));
        }
        ui::section(&mut panel, "PATH");
        // The path is spelled as the x,y pixel pairs the engine's own
        // `[[x, y], ...]` form takes. A draft keeps the typed text while the
        // document still holds the old path, and reloads after Set or an undo
        // changes it - the same rule as the Color panel's fields.
        let path_text = format_mask_path(&mask["path"]);
        let mut path_write: Option<serde_json::Value> = None;
        let mut path_invalid = false;
        {
            let width = panel.available_width();
            let draft = app.color_drafts.row(effect, &format!("mask{index}.path"), &path_text);
            panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new("ff-mask-path")));
            if crate::ui::chip_button(&mut panel, "ff-mask-path-set", "Set", "Set this mask's path from x,y points").clicked() {
                match parse_mask_path(&draft.text) {
                    Some(points) => {
                        let canonical = format_mask_points(&points);
                        draft.loaded = canonical.clone();
                        draft.text = canonical;
                        path_write = Some(serde_json::json!({ "path": mask_path_value(&mask["path"], &points) }));
                    }
                    None => path_invalid = true,
                }
            }
        }
        panel.label(ui::hint("Path points as x,y pairs in mask pixels, e.g. 100,100 400,100 400,300. The same number of points keeps a curve."));
        if let Some(path) = path_write {
            set_mask(app, clip, effect, index, path);
        }
        if path_invalid {
            app.status = "A mask path needs at least three x,y points, e.g. 100,100 400,100 400,300".to_string();
        }
        ui::section(&mut panel, "MOVE");
        // Moving the mask is the engine's `masks.translate`: a delta in mask
        // pixels shifted onto the path at the playhead, tangents included. The
        // field keeps the draft rule, but there is no document value to show -
        // the seed is neutral, and a successful Move puts it back.
        let mut move_write: Option<[f64; 2]> = None;
        let mut move_invalid = false;
        {
            let width = panel.available_width();
            let draft = app.color_drafts.row(effect, &format!("mask{index}.move"), "0.0,0.0");
            panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new("ff-mask-move")));
            if crate::ui::chip_button(&mut panel, "ff-mask-move-apply", "Move", "Move every vertex by dx,dy pixels").clicked() {
                match parse_pair(&draft.text) {
                    Some(delta) => {
                        draft.loaded = "0.0,0.0".to_string();
                        draft.text = "0.0,0.0".to_string();
                        move_write = Some(delta);
                    }
                    None => move_invalid = true,
                }
            }
        }
        panel.label(ui::hint("Move the whole mask by dx,dy pixels, e.g. 50,-20."));
        if let Some(delta) = move_write {
            // `masks.translate` is its own engine command: `masks.set` would
            // silently ignore a `delta` key.
            match app.execute("masks.translate", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "delta": delta })) {
                Ok(_) => app.status = "Mask moved".to_string(),
                Err(e) => app.status = e,
            }
        }
        if move_invalid {
            app.status = "A move needs two numbers, dx,dy, e.g. 50,-20".to_string();
        }
        ui::section(&mut panel, "VERTEX");
        // Vertex edits are the engine's own commands: `masks.removeVertex`
        // drops a point, `masks.addVertex` inserts one after a numbered point.
        // Both edit the path at the playhead and every path keyframe. The panel
        // checks the index against the listed count first: the engine silently
        // ignores an out-of-range index.
        let mut delete_vertex: Option<usize> = None;
        let mut add_vertex: Option<([f64; 2], usize)> = None;
        let mut convert_vertex: Option<usize> = None;
        let mut vertex_invalid = false;
        let mut add_invalid = false;
        let index_text: String;
        {
            let width = panel.available_width();
            let draft = app.color_drafts.row(effect, &format!("mask{index}.vertex"), "0");
            panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new("ff-mask-vertex")));
            index_text = draft.text.clone();
            if crate::ui::chip_button(&mut panel, "ff-mask-vertex-delete", "Delete", "Delete this vertex").clicked() {
                match index_text.trim().parse::<usize>() {
                    Ok(vertex) if vertex < vertices => {
                        draft.loaded = "0".to_string();
                        draft.text = "0".to_string();
                        delete_vertex = Some(vertex);
                    }
                    _ => vertex_invalid = true,
                }
            }
        }
        {
            let width = panel.available_width();
            let draft = app.color_drafts.row(effect, &format!("mask{index}.vertex_at"), "0,0");
            panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new("ff-mask-vertex-at")));
            if crate::ui::chip_button(&mut panel, "ff-mask-vertex-add", "Add", "Insert a vertex after this index at x,y").clicked() {
                match (parse_pair(&draft.text), index_text.trim().parse::<usize>()) {
                    (Some(point), Ok(vertex)) if vertex < vertices => add_vertex = Some((point, vertex)),
                    (None, _) => add_invalid = true,
                    _ => vertex_invalid = true,
                }
            }
        }
        panel.label(ui::hint(
            "Vertices are numbered from 0; a mask keeps at least three. Add inserts after the number at x,y. Convert toggles corner and smooth.",
        ));
        if crate::ui::chip_button(&mut panel, "ff-mask-vertex-convert", "Convert", "Convert this vertex between corner and smooth").clicked() {
            match index_text.trim().parse::<usize>() {
                Ok(vertex) if vertex < vertices => convert_vertex = Some(vertex),
                _ => vertex_invalid = true,
            }
        }
        if let Some(vertex) = delete_vertex {
            match app.execute("masks.removeVertex", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "vertex": vertex })) {
                Ok(_) => app.status = "Vertex deleted".to_string(),
                Err(e) => app.status = e,
            }
        }
        if let Some((point, vertex)) = add_vertex {
            match app.execute("masks.addVertex", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "after": vertex, "at": point })) {
                Ok(_) => app.status = "Vertex added".to_string(),
                Err(e) => app.status = e,
            }
        }
        if let Some(vertex) = convert_vertex {
            match app.execute("masks.toggleVertexSmooth", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "vertex": vertex })) {
                Ok(_) => app.status = "Vertex converted".to_string(),
                Err(e) => app.status = e,
            }
        }
        if vertex_invalid {
            app.status = if vertices == 0 { "This mask has no path vertices".to_string() } else { format!("A vertex number is 0 to {}", vertices - 1) };
        }
        if add_invalid {
            app.status = "An added vertex needs x,y, e.g. 700,360".to_string();
        }
        ui::section(&mut panel, "CORNERS");
        // Rounding is the engine's `masks.roundCorners`: a fillet of `radius`
        // pixels at every sharp corner between straight edges, in the static
        // path and every path keyframe. Zero or a word is refused here before
        // the engine sees it.
        let mut round_radius: Option<f64> = None;
        let mut round_invalid = false;
        {
            let width = panel.available_width();
            let draft = app.color_drafts.row(effect, &format!("mask{index}.corner"), "24");
            panel.add_sized([width, 22.0], egui::TextEdit::singleline(&mut draft.text).id(egui::Id::new("ff-mask-corner-radius")));
            if crate::ui::chip_button(&mut panel, "ff-mask-round", "Round", "Round every sharp corner by this radius").clicked() {
                match draft.text.trim().parse::<f64>() {
                    Ok(radius) if radius.is_finite() && radius > 0.0 => round_radius = Some(radius),
                    _ => round_invalid = true,
                }
            }
        }
        panel.label(ui::hint("A corner radius is pixels above zero; Round fillets every sharp corner between straight edges."));
        if let Some(radius) = round_radius {
            match app.execute("masks.roundCorners", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index, "radius": radius })) {
                Ok(value) => {
                    let corners = value["corners"].as_u64().unwrap_or(0);
                    app.status = format!("{corners} corners rounded");
                }
                Err(e) => app.status = e,
            }
        }
        if round_invalid {
            app.status = "A corner radius needs a number of pixels above zero".to_string();
        }
        ui::section(&mut panel, "TRACKING");
        panel.label(ui::hint(&format!("{keyframes} path keyframe(s)")));
        panel.horizontal(|ui| {
            if ui.small_button("Track Forward").clicked() {
                track_mask(app, clip, effect, index, false);
            }
            if ui.small_button("Track Backward").clicked() {
                track_mask(app, clip, effect, index, true);
            }
        });
        if ui::full_button(&mut panel, "Delete Mask").clicked() {
            match app.execute("masks.remove", serde_json::json!({ "clip": clip.0, "effect": effect, "mask": index })) {
                Ok(_) => app.status = "Mask removed".to_string(),
                Err(e) => app.status = e,
            }
        }
    } else {
        panel.add_space(6.0);
        panel.label(ui::hint("No mask selected. Create one in the Masking panel."));
    }

    ui::spaced_rule(&mut panel);
    // The engine panel first: which backend, which models are installed, and what
    // the machine can actually run. Then the XMem job path below it.
    crate::roto_engine::show(app, &mut panel);
    ui::spaced_rule(&mut panel);
    // The real Roto AI path: consent, verification and one job. It is a separate
    // engine from the FilmCraft mask tracker above and says so itself.
    crate::roto::show(app, &mut panel);
    ui::footer_hint(&mut panel, "The mask tracker above is FilmCraft's engine path, not XMem.");
}

fn set_mask(app: &mut App, clip: ClipId, effect: usize, mask: usize, extra: serde_json::Value) {
    let mut params = serde_json::json!({ "clip": clip.0, "effect": effect, "mask": mask });
    if let (Some(dst), Some(src)) = (params.as_object_mut(), extra.as_object()) {
        for (key, value) in src {
            dst.insert(key.clone(), value.clone());
        }
    }
    match app.execute("masks.set", params) {
        Ok(_) => app.status = "Mask updated".to_string(),
        Err(e) => app.status = e,
    }
}

/// A mask path as the panel spells it: the listed vertices' points as `x,y`
/// pairs separated by spaces, one decimal, in the mask's pixel space.
fn format_mask_path(path: &serde_json::Value) -> String {
    let points: Vec<[f64; 2]> = path["vertices"]
        .as_array()
        .map(|vertices| vertices.iter().filter_map(|v| Some([v["p"][0].as_f64()?, v["p"][1].as_f64()?])).collect())
        .unwrap_or_default();
    format_mask_points(&points)
}

fn format_mask_points(points: &[[f64; 2]]) -> String {
    points.iter().map(|[x, y]| format!("{x:.1},{y:.1}")).collect::<Vec<_>>().join(" ")
}

/// A path from the field: `x,y` pairs separated by spaces, each coordinate
/// finite. A mask needs at least three points, and unlike a curve its x need
/// not rise - an outline may go back and forth.
fn parse_mask_path(text: &str) -> Option<Vec<[f64; 2]>> {
    let mut points = Vec::new();
    for token in text.split_whitespace() {
        let (x, y) = token.split_once(',')?;
        let x: f64 = x.trim().parse().ok()?;
        let y: f64 = y.trim().parse().ok()?;
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        points.push([x, y]);
    }
    (points.len() >= 3).then_some(points)
}

/// Two finite numbers from a field: `dx,dy` for a move or `x,y` for an added
/// vertex, in mask pixels. The move keeps each vertex's tangents.
fn parse_pair(text: &str) -> Option<[f64; 2]> {
    let (x, y) = text.split_once(',')?;
    let dx: f64 = x.trim().parse().ok()?;
    let dy: f64 = y.trim().parse().ok()?;
    (dx.is_finite() && dy.is_finite()).then_some([dx, dy])
}

/// The `masks.set` path for typed points. When the typed count equals the
/// listed vertex count, each new point keeps its vertex's tangents, so
/// retyping an ellipse moves it instead of flattening it to a polygon; a
/// different count builds corners, because no existing vertex carries a curve
/// for the new point.
fn mask_path_value(current: &serde_json::Value, points: &[[f64; 2]]) -> serde_json::Value {
    let vertices = current["vertices"].as_array().filter(|vertices| vertices.len() == points.len());
    if let Some(vertices) = vertices {
        let kept: Vec<serde_json::Value> = points
            .iter()
            .zip(vertices)
            .map(|(point, old)| {
                let [x, y] = *point;
                serde_json::json!({ "p": [x, y], "in": old["in"], "out": old["out"] })
            })
            .collect();
        return serde_json::json!({
            "closed": current["closed"].as_bool().unwrap_or(true),
            "vertices": kept,
        });
    }
    serde_json::json!(points)
}

fn track_mask(app: &mut App, clip: ClipId, effect: usize, mask: usize, backward: bool) {
    match app.execute(
        "masks.track",
        serde_json::json!({
            "clip": clip.0,
            "effect": effect,
            "mask": mask,
            "direction": if backward { "backward" } else { "forward" },
        }),
    ) {
        Ok(_) => app.status = "Mask tracking started".to_string(),
        Err(e) => app.status = e,
    }
}
