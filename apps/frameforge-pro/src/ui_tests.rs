//! Headless UI interaction tests.
//!
//! These drive the application the way a person does: real `RawInput` events
//! (key presses, pointer clicks and drags) into the same [`App::ui_frame`] a
//! window calls, run by an `egui::Context` at a fixed size. Every assertion is
//! made against the engine document or the editor state, never against pixels,
//! so a restyled control does not break a test that is really about what the
//! command did.
//!
//! The harness is deliberately small: the UI is almost entirely custom-painted
//! rectangles, so an accessibility-tree driver would be testing a tree that the
//! timeline and transport barely populate. What matters is that the real frame
//! loop, the real key map and the real engine commands agree.

use std::path::{Path, PathBuf};

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

use filmcraft_media::generators::GeneratorSource;
use filmcraft_media::{Generator, MediaSource};
use filmcraft_project::{ItemId, ItemKind, Label, MediaClip, MediaRef};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick};

use crate::app::App;
use crate::edit;
use crate::relink::RelinkDialog;

/// A desktop-sized frame, so the panels lay out as they do in use rather than
/// collapsing into a degenerate rect.
const SCREEN: Vec2 = Vec2::new(1600.0, 900.0);

struct Harness {
    context: egui::Context,
    app: App,
    time: f64,
    /// The modifier state egui currently believes, updated with
    /// `Event::ModifiersChanged` the way a real backend reports it.
    held: Modifiers,
}

impl Harness {
    /// A harness over `app`, positioned so the first asserted frame is not the
    /// layout-only first pass.
    fn new(app: App) -> Self {
        let mut harness = Self { context: egui::Context::default(), app, time: 0.0, held: Modifiers::NONE };
        harness.frame(Vec::new());
        harness
    }

    /// Deliver one frame, exactly as a backend would: a screen rect, a focused
    /// window and this frame's events.
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut viewports = egui::ViewportIdMap::default();
        viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo::default());
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
            time: Some(self.time),
            events,
            focused: true,
            viewports,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut output = self.context.run_ui(input, |ui| app.ui_frame(ui));
        // There is no painter here. `TexturesDelta` asserts on drop that a
        // backend consumed its deltas, so discard them explicitly instead of
        // letting the headless output trip the assertion.
        output.textures_delta.clear();
    }

    /// A whole key press: modifiers change first (as a real backend reports
    /// them), the down event in one frame, the release in the next, and the
    /// modifiers released afterwards. One frame per event keeps egui's repeat
    /// detection honest.
    fn press(&mut self, key: Key, modifiers: Modifiers) {
        let mut events = Vec::new();
        if modifiers != self.held {
            events.push(Event::ModifiersChanged(modifiers));
            self.held = modifiers;
        }
        events.push(key_event(key, true, modifiers));
        self.frame(events);
        self.frame(vec![key_event(key, false, modifiers)]);
        if self.held != Modifiers::NONE {
            self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
            self.held = Modifiers::NONE;
        }
    }

    /// The rect egui registered for a control on the last frame. Custom-painted
    /// controls still register an id through `Ui::interact`, so their rect is
    /// available without a second geometry helper.
    fn rect_of(&self, id: egui::Id) -> Option<Rect> {
        self.context.read_response(id).map(|response| response.rect)
    }

    /// A whole click at an arbitrary point: hover, press, release. egui
    /// reports the click on the release frame.
    fn click_at(&mut self, pos: Pos2) {
        self.frame(vec![Event::PointerMoved(pos)]);
        self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: self.held }]);
        self.frame(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: self.held }]);
    }

    /// A whole click at the centre of a registered control: hover, press,
    /// release.
    fn click(&mut self, id: egui::Id) {
        let pos = self.rect_of(id).unwrap_or_else(|| panic!("no widget registered for {id:?}")).center();
        self.click_at(pos);
    }

    /// The rect a click can actually reach. egui clips interaction to the
    /// visible part of a scroll viewport, so a row below the fold still has a
    /// `rect` but an empty interaction rect.
    fn interact_rect_of(&self, id: egui::Id) -> Option<Rect> {
        self.context.read_response(id).map(|response| response.interact_rect)
    }

    /// Wheel the panel until `id` is clickable, the way a person scrolls to a
    /// row below the fold: the pointer stays over the list at `anchor` (a
    /// control near the top) and each frame carries a small wheel step, small
    /// enough that egui applies it at once instead of smoothing it over the
    /// next frames.
    fn scroll_into_view(&mut self, id: egui::Id, anchor: egui::Id) {
        let pos = self.rect_of(anchor).unwrap_or_else(|| panic!("no widget registered for {anchor:?}")).center();
        self.frame(vec![Event::PointerMoved(pos)]);
        for _ in 0..400 {
            let reachable = self.rect_of(id).zip(self.interact_rect_of(id)).is_some_and(|(rect, interact)| interact.contains(rect.center()));
            if reachable {
                return;
            }
            self.frame(vec![Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -6.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            }]);
        }
        panic!("could not scroll {id:?} into view");
    }

    /// Move keyboard focus to a widget egui has already laid out, then run a
    /// frame so the widget sees the focus and its text cursor is live.
    fn focus(&mut self, id: egui::Id) {
        self.context.memory_mut(|memory| memory.request_focus(id));
        self.frame(Vec::new());
    }

    /// Replace a focused text field's contents: select all, then type over the
    /// selection, the way a person does.
    fn retype(&mut self, text: &str) {
        self.press(Key::A, command(false));
        self.frame(vec![Event::Text(text.to_string())]);
    }

    /// A drag: hover, press at `from`, move through each waypoint, release at
    /// the last one. The timeline decides the gesture on the frame egui first
    /// calls it a drag, which is the first waypoint past egui's 6 px click
    /// tolerance — so a trim test keeps that waypoint inside the 8 px edge
    /// band, exactly as a careful person would.
    fn drag(&mut self, from: Pos2, path: &[Pos2]) {
        let end = *path.last().expect("a drag needs at least one waypoint");
        self.frame(vec![Event::PointerMoved(from)]);
        self.frame(vec![Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: self.held }]);
        for point in path {
            self.frame(vec![Event::PointerMoved(*point)]);
        }
        self.frame(vec![Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: self.held }]);
    }
}

fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
}

/// The desktop command modifier (Ctrl on Windows/Linux, Command on macOS).
fn command(shift: bool) -> Modifiers {
    Modifiers { command: true, ctrl: true, shift, ..Modifiers::NONE }
}

fn video_clips(app: &App) -> usize {
    app.sequence().map(|s| s.video_tracks.iter().map(|t| t.items.len()).sum()).unwrap_or(0)
}

fn audio_clips(app: &App) -> usize {
    app.sequence().map(|s| s.audio_tracks.iter().map(|t| t.items.len()).sum()).unwrap_or(0)
}

/// A fresh app with one sequence and one Bars & Tone clip (picture and sound)
/// placed on the patched tracks. The placement is a real engine command, so the
/// history has a step for the undo test to reach; the item id comes back so a
/// test can check that undo reached the placement and not the edit that created
/// the media.
fn seeded() -> (Harness, ItemId) {
    let mut app = App::new();
    app.execute("file.newSequence", serde_json::json!({"name": "Main", "width": 1280, "height": 720, "fps": 24, "video": 2, "audio": 2}))
        .expect("create the sequence");

    // Both streams: `Tone` is audio-only, and the undo/split tests need a clip
    // on a video track as well as its linked sound.
    let generator = Generator::BarsAndTone;
    let source = GeneratorSource::new(generator.clone(), 1280, 720, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let info = source.info().clone();
    let name = info.name.clone();
    let item: ItemId = app
        .edit_project("Bars & Tone", |project, _| {
            Ok(project.add_item(
                name.as_str(),
                Label::Iris,
                ItemKind::Media(MediaClip {
                    media: MediaRef::Generator(generator),
                    info,
                    interpret: Default::default(),
                    mark_in: None,
                    mark_out: None,
                    markers: Vec::new(),
                    offline: false,
                    proxy: None,
                    identity: None,
                }),
                None,
            ))
        })
        .expect("add the tone item");
    edit::place_at_playhead(&mut app, item, false);

    assert_eq!(video_clips(&app), 1, "the fixture placed one video clip");
    assert_eq!(audio_clips(&app), 1, "the fixture placed the matching audio clip");
    (Harness::new(app), item)
}

/// Give `item` a real, bare EffectCraft composition: a project with one comp
/// item, the same shape the bridge's `.ecproj` import produces, with no layers.
/// The UI tests build it here rather than importing a file, so the Compositing
/// workspace can be driven over layers without a downloaded fixture.
fn seed_comp(h: &mut Harness, item: ItemId) {
    let comp = effectcraft_project::Comp::new(1280, 720, effectcraft_time::FrameRate { num: 24, den: 1 }, effectcraft_time::Tick(10 * TICKS_PER_SECOND));
    let mut project = effectcraft_project::Project::default();
    let comp_id = project.add_item("Comp", effectcraft_color::Label::default(), None, effectcraft_project::ItemKind::Comp(std::sync::Arc::new(comp)));
    let composition = h.app.compositions.entry(item).or_default();
    composition.ec_project = Some(project);
    composition.comp = Some(comp_id);
}

#[test]
fn ctrl_z_and_ctrl_shift_z_undo_and_redo_an_engine_edit() {
    let (mut h, item) = seeded();

    h.press(Key::Z, command(false));
    assert_eq!(video_clips(&h.app), 0, "Ctrl+Z undoes the placement through the engine history");
    assert!(h.app.session.project.items.contains_key(&item), "the undo reached the placement, not the media edit");
    assert!(h.app.status.starts_with("Undo "), "the frame ran the undo path, not a stray edit: {}", h.app.status);

    h.press(Key::Z, command(true));
    assert_eq!(video_clips(&h.app), 1, "Ctrl+Shift+Z redoes it");
    assert_eq!(audio_clips(&h.app), 1, "the audio half comes back with the video half");
    assert!(h.app.status.starts_with("Redo "), "the frame ran the redo path: {}", h.app.status);
}

#[test]
fn ctrl_k_splits_the_clips_under_the_playhead_through_the_real_key_map() {
    let (mut h, _) = seeded();
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);

    h.press(Key::K, command(false));

    assert_eq!(video_clips(&h.app), 2, "Add Edit cut V1 at the playhead");
    assert_eq!(audio_clips(&h.app), 2, "Add Edit cut A1 at the playhead");
    assert_eq!(h.app.status, "Add Edit (all tracks)");
}

#[test]
fn m_adds_a_marker_and_shift_m_jumps_to_the_next_one() {
    let (mut h, _) = seeded();
    h.app.playhead = Tick(3 * TICKS_PER_SECOND);

    h.press(Key::M, Modifiers::NONE);
    let marker = h.app.sequence().and_then(|s| s.markers.first().map(|m| m.start)).expect("M added a marker");
    assert_eq!(h.app.sequence().map_or(0, |s| s.markers.len()), 1, "one marker, not a marker per frame");
    assert_eq!(marker, h.app.playhead, "the marker sits on the snapped playhead");

    h.app.playhead = Tick::ZERO;
    h.press(Key::M, Modifiers::SHIFT);
    assert_eq!(h.app.sequence().map_or(0, |s| s.markers.len()), 1, "Shift+M jumps, it does not add");
    assert_eq!(h.app.playhead, marker, "Shift+M moved the playhead to the marker");
}

#[test]
fn clicking_the_a1_mute_button_is_one_undoable_track_edit() {
    let (mut h, _) = seeded();
    let a1 = h.app.sequence().expect("the fixture has a sequence").audio_tracks[0].id;
    assert!(!h.app.sequence().expect("sequence").audio_tracks[0].muted, "A1 starts unmuted");

    // The track header paints its own squares but registers each one with
    // `Ui::interact`, so egui knows the rect and the click goes through the
    // same `ff-track-mute` id the editor uses.
    h.click(egui::Id::new(("ff-track-mute", a1.0)));

    assert!(h.app.sequence().expect("sequence").audio_tracks[0].muted, "the click ran timeline.setTrack");
    assert_eq!(h.app.status, "Mute updated");

    h.press(Key::Z, command(false));
    assert!(!h.app.sequence().expect("sequence").audio_tracks[0].muted, "the header click is one undo step");
}

/// The fixture's one video clip: its row on the timeline (video tracks are
/// drawn first) and the start and duration the engine document has for it.
fn v1_clip(app: &App) -> (usize, Tick, Tick) {
    let sequence = app.sequence().expect("the fixture has a sequence");
    let (row, item) = sequence
        .video_tracks
        .iter()
        .enumerate()
        .find_map(|(row, track)| track.items.first().map(|item| (row, item)))
        .expect("the fixture placed one video clip");
    (row, item.start, item.duration)
}

/// The fixture's V1 clip as the engine document has it: start and duration.
fn v1_span(app: &App) -> (Tick, Tick) {
    let (_, start, duration) = v1_clip(app);
    (start, duration)
}

/// The fixture's A1 clip start: the sound half of the linked pair.
fn a1_start(app: &App) -> Tick {
    app.sequence()
        .expect("the fixture has a sequence")
        .audio_tracks
        .iter()
        .find_map(|track| track.items.first().map(|item| item.start))
        .expect("the fixture placed the linked sound")
}

/// The engine's id for the fixture's video clip, which is what a selection holds.
fn v1_id(app: &App) -> filmcraft_project::ClipId {
    let (row, _, _) = v1_clip(app);
    app.sequence().expect("the fixture has a sequence").video_tracks[row].items[0].id
}

/// A mask's vertices as the engine lists them (`p`, `in`, `out`), so a vertex
/// edit is checked against the document rather than the panel's text.
fn mask_vertices(h: &mut Harness, clip: filmcraft_project::ClipId, effect: usize, mask: usize) -> Vec<serde_json::Value> {
    h.app
        .execute("masks.list", serde_json::json!({ "clip": clip.0 }))
        .ok()
        .and_then(|listed| listed["masks"].as_array().cloned())
        .and_then(|masks| masks.into_iter().find(|m| m["effect"].as_u64() == Some(effect as u64) && m["mask"].as_u64() == Some(mask as u64)))
        .and_then(|m| m["path"]["vertices"].as_array().cloned())
        .unwrap_or_default()
}

/// The same vertices' points, for tests that only care where they are.
fn mask_points(h: &mut Harness, clip: filmcraft_project::ClipId, effect: usize, mask: usize) -> Vec<(f64, f64)> {
    mask_vertices(h, clip, effect, mask).iter().map(|v| (v["p"][0].as_f64().unwrap_or_default(), v["p"][1].as_f64().unwrap_or_default())).collect()
}

/// One vertex field as the engine lists it, `[x, y]` to a tuple.
fn json_pair(value: &serde_json::Value) -> (f64, f64) {
    (value[0].as_f64().unwrap_or_default(), value[1].as_f64().unwrap_or_default())
}

/// Lay the timeline out at a known zoom and return the body rect and the V1
/// clip's painted rect, both in screen points. `zoom` is set directly and one
/// frame is rendered, so the rects egui stores belong to that layout; the clip
/// rect comes from the same function the draw loop uses, so a scripted drag
/// grabs exactly what a person sees.
fn timeline_at(h: &mut Harness, zoom: f32) -> (Rect, Rect) {
    h.app.zoom = zoom;
    h.frame(Vec::new());
    let body = h.rect_of(egui::Id::new("ff-timeline-body")).expect("the timeline body registers `ff-timeline-body`");
    let (row, start, duration) = v1_clip(&h.app);
    (body, edit::timeline_clip_rect(body, row, start, duration, zoom))
}

#[test]
fn clicking_the_ruler_puts_the_playhead_where_the_pointer_is() {
    let (mut h, _) = seeded();
    let (body, _) = timeline_at(&mut h, 40.0);

    // Two seconds in at 40 px/s, inside the ruler strip above every clip row.
    h.click_at(Pos2::new(body.left() + 2.0 * 40.0, body.top() + edit::RULER_H / 2.0));

    assert!((h.app.playhead.seconds() - 2.0).abs() < 0.01, "the ruler click scrubbed to {}s", h.app.playhead.seconds());
    assert!(h.app.selection.is_none(), "scrubbing empty space clears the clip selection");
}

#[test]
fn dragging_a_clip_moves_it_and_ctrl_z_undoes_the_move() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    let (start_before, duration_before) = v1_span(&h.app);
    assert_eq!(start_before, Tick::ZERO);

    // Press in the middle of the clip, then move 70 px right. egui calls it a
    // drag on the first waypoint past its 6 px click tolerance and the timeline
    // measures from there, so the second waypoint is the 60 px (1.5 s at
    // 40 px/s) that count.
    let grab = clip.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(70.0, 0.0)]);

    let (start, duration) = v1_span(&h.app);
    assert!((start.seconds() - 1.5).abs() < 0.02, "V1 moved by the dragged distance: {}s", start.seconds());
    assert_eq!(duration, duration_before, "a move keeps the clip's length");
    assert_eq!(h.app.status, "Moved clip");

    h.press(Key::Z, command(false));
    assert_eq!(v1_span(&h.app).0, Tick::ZERO, "the drag is one undo step");
}

#[test]
fn dragging_a_clip_snaps_its_start_and_linked_sound_to_a_marker() {
    let (mut h, _) = seeded();
    h.app.execute("markers.add", serde_json::json!({"time": 2 * TICKS_PER_SECOND, "name": "cue"})).unwrap();
    let (_, clip) = timeline_at(&mut h, 40.0);

    // The gesture is read from the first waypoint past egui's 6 px tolerance,
    // so 10 px then 86 px is a 76 px (1.9 s) move: 0.1 s short of the marker at
    // 2 s, inside the 0.2 s (8 px) snap radius, and 0.1 s short of the clip's
    // own linked sound at 0 s, which must not pull it back.
    let grab = clip.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(86.0, 0.0)]);

    assert_eq!(v1_span(&h.app).0, Tick(2 * TICKS_PER_SECOND), "the picture snapped to the marker");
    assert_eq!(a1_start(&h.app), Tick(2 * TICKS_PER_SECOND), "the linked sound followed it to the same frame");
    assert_eq!(h.app.status, "Moved clip (snapped)");
}

#[test]
fn the_speed_chip_opens_the_dialog_and_a_preset_halves_the_selected_clip() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    h.click_at(clip.center());
    assert!(h.app.selection.is_some(), "the click selected the clip under the pointer");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-speed-open"));
    assert!(h.app.speed.is_some(), "the toolbar chip opened the dialog");

    // The anchored window positions itself from the previous frame's size and
    // settles after a couple of frames, so its controls are addressable.
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-speed-preset-200"));
    assert_eq!(h.app.speed.as_ref().map(|d| d.percent), Some(200.0), "the preset sets the rate");
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-speed-apply"));

    assert_eq!(v1_span(&h.app).1, Tick(5 * TICKS_PER_SECOND), "200% halves the picture's length");
    assert_eq!(h.app.status, "Speed 200%");
    assert!(h.app.speed.is_none(), "Apply closes the dialog");

    h.press(Key::Z, command(false));
    assert_eq!(v1_span(&h.app).1, Tick(10 * TICKS_PER_SECOND), "one Ctrl+Z restores the length");
}

#[test]
fn the_transition_chip_opens_the_browser_and_applies_the_chosen_effect() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    h.click_at(clip.center());
    assert!(h.app.selection.is_some(), "the click selected the clip");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-transition-open"));
    assert!(h.app.transitions.is_some(), "the toolbar chip opened the browser");

    // The window takes a frame to appear; then the filter leaves one catalog
    // row, which is laid out (and addressable) like the marker list's rows. The
    // row arms Apply through the browser's own selection helper - the click
    // handler calls the same function.
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(h.app.transitions.as_ref().map(|b| b.catalog.len() > 1), Some(true), "the catalog came from the engine's registry");
    if let Some(browser) = h.app.transitions.as_mut() {
        browser.filter = "linear wipe".to_string();
    }
    h.frame(Vec::new());
    assert!(h.rect_of(egui::Id::new("ff-transition-effect-linear_wipe")).is_some(), "the filtered catalog row is laid out");
    if let Some(browser) = h.app.transitions.as_mut() {
        crate::transitions::choose(browser, "linear_wipe");
    }
    h.frame(Vec::new());
    assert_eq!(h.app.transitions.as_ref().and_then(|b| b.effect.clone()), Some("linear_wipe".to_string()), "the row armed the effect");

    // The browser is a fixed-size anchored window, so its controls must sit
    // still: a window that resized every frame would jitter in use and a click
    // would land where the button was read, not where it is.
    let samples: Vec<Rect> = (0..3)
        .map(|_| {
            h.frame(Vec::new());
            h.rect_of(egui::Id::new("ff-transition-apply")).expect("the Apply button is laid out")
        })
        .collect();
    assert!(samples.iter().all(|rect| *rect == samples[0]), "the browser window must stop moving before a click can land: {samples:?}");
    let apply = samples[0];
    assert!(Rect::from_min_size(Pos2::ZERO, SCREEN).contains(apply.center()), "the Apply button is on screen at {apply:?}");
    h.click(egui::Id::new("ff-transition-apply"));

    let q = h.app.sequence().expect("the fixture has a sequence");
    assert_eq!(
        q.video_tracks[0].transitions.len(),
        1,
        "one transition at the selected edit (status {:?}, selection {:?}, effect {:?}, apply rect {apply:?})",
        h.app.status,
        h.app.selection,
        h.app.transitions.as_ref().and_then(|b| b.effect.clone()),
    );
    assert_eq!(q.video_tracks[0].transitions[0].effect.effect, "linear_wipe", "the browser applied the chosen effect");
    assert!(h.app.status.contains("Linear Wipe"), "status names the applied transition: {}", h.app.status);

    h.press(Key::Z, command(false));
    assert!(h.app.sequence().expect("the fixture has a sequence").video_tracks[0].transitions.is_empty(), "the apply is one undo step");
}

#[test]
fn clicking_a_timeline_transition_selects_it_and_dragging_its_edge_sets_its_length() {
    let (mut h, _) = seeded();
    // Cut the fixture's 10 s clip in two so V1 has an edit to hang a
    // transition on (Ctrl+K also splits the linked sound).
    h.app.playhead = Tick(5 * TICKS_PER_SECOND);
    h.press(Key::K, command(false));
    let (body, _) = timeline_at(&mut h, 40.0);

    // A 24-frame dissolve at the cut through the app's own path, so the
    // timeline draws a transition the engine document really has.
    let second = h.app.sequence().expect("the fixture has a sequence").video_tracks[0].items[1].id;
    h.app.selection = Some(second);
    h.app.transition_frames = 24;
    edit::apply_dissolve(&mut h.app, true);
    let (start, duration, id) = {
        let tr = &h.app.sequence().expect("the fixture has a sequence").video_tracks[0].transitions[0];
        (tr.start, tr.duration, tr.id.0)
    };
    assert_eq!(duration, FrameRate::FPS_24.tick_of(24), "the fixture transition is 24 frames");

    // The transition paints over the cut, where a person sees it.
    let rect = edit::timeline_clip_rect(body, 0, start, duration, 40.0);
    h.click_at(rect.center());
    assert_eq!(
        h.app.session.state.transition_selection.iter().map(|t| t.0).collect::<Vec<_>>(),
        vec![id],
        "clicking the transition on the track selects it in the engine"
    );
    assert_eq!(h.app.selection, Some(second), "the click also selects the clip the transition lands on");
    assert!(h.app.status.contains("Cross Dissolve"), "the status names what was selected: {}", h.app.status);

    // Dragging the right edge one second out (40 px at 40 px/s) extends the out
    // edge: 24 frames becomes 48. The timeline reads the gesture from the first
    // waypoint past egui's 6 px click tolerance, so that waypoint has to stay
    // inside the 8 px edge band the press started in.
    let press = Pos2::new(rect.right() - 1.0, rect.center().y);
    let grab = Pos2::new(rect.right() - 7.9, rect.center().y);
    h.drag(press, &[grab, grab + Vec2::new(40.0, 0.0)]);
    assert_eq!(
        h.app.sequence().expect("the fixture has a sequence").video_tracks[0].transitions[0].duration,
        FrameRate::FPS_24.tick_of(48),
        "the dragged edge sets the length"
    );

    h.press(Key::Z, command(false));
    assert_eq!(
        h.app.sequence().expect("the fixture has a sequence").video_tracks[0].transitions[0].duration,
        FrameRate::FPS_24.tick_of(24),
        "one Ctrl+Z restores the length"
    );
}

#[test]
fn the_captions_chip_opens_the_editor_and_adds_a_caption_at_the_playhead() {
    let (mut h, _) = seeded();
    // A caption goes at the Program playhead, two seconds in.
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-open"));
    // The anchored window positions itself from the previous frame's size and
    // settles after a couple of frames, so its controls are addressable.
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.app.captions.is_some(), "the chip opens the editor (status {:?})", h.app.status);
    assert!(h.rect_of(egui::Id::new("ff-caption-add")).is_some(), "the editor's Add control is laid out");

    h.click(egui::Id::new("ff-caption-add"));
    let q = h.app.sequence().expect("the fixture has a sequence");
    assert_eq!(q.caption_tracks.len(), 1, "the first caption creates the sequence's caption track (status {:?})", h.app.status);
    let caption = q.caption_tracks[0].captions.first().expect("the caption was added");
    assert_eq!(caption.start, FrameRate::FPS_24.tick_of(48), "the caption starts at the 2 s playhead, on the frame grid");
    assert_eq!(caption.duration, FrameRate::FPS_24.tick_of(72), "the default length is 3 s");
    assert_eq!(caption.text, "New caption", "the editor's default text");
    assert_eq!(
        h.app.session.state.caption_selection.iter().map(|c| c.0).collect::<Vec<_>>(),
        vec![caption.id.0],
        "the new caption is the engine's caption selection"
    );
    assert_eq!(h.app.captions.as_ref().map(|e| e.captions.len()), Some(1), "the editor lists it");

    h.press(Key::Z, command(false));
    let q = h.app.sequence().expect("the fixture has a sequence");
    assert!(q.caption_tracks[0].captions.is_empty(), "one Ctrl+Z removes the caption");
    assert_eq!(q.caption_tracks.len(), 1, "the track is its own undo step and stays");
    h.press(Key::Z, command(false));
    assert!(h.app.sequence().expect("the fixture has a sequence").caption_tracks.is_empty(), "a second Ctrl+Z removes the track");
}

#[test]
fn splitting_and_merging_the_caption_from_the_editor_are_undoable_steps() {
    let (mut h, _) = seeded();
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;

    // A default 3 s caption from the 1 s playhead, so its middle is 2 s.
    h.app.playhead = Tick(TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add"));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "one 1 s to 4 s caption (status {:?})", h.app.status);
    // The caption list grew by a row, so the controls under it moved down:
    // let the window lay out again before reading the split control's rect.
    h.frame(Vec::new());
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());

    h.click(egui::Id::new("ff-caption-split"));
    assert_eq!(spans(&h), vec![(tick(24), tick(48)), (tick(48), tick(96))], "Split at Playhead cuts the cue at 2 s (status {:?})", h.app.status);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-merge"));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "Merge Up folds the right half into the left (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(48)), (tick(48), tick(96))], "one Ctrl+Z restores the split");
}

#[test]
fn the_caption_editor_splits_without_a_selection_and_merges_down() {
    let (mut h, _) = seeded();
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;

    // One 0-4 s cue, added through the engine and never selected: a bare Split
    // is about the playhead, not about a cue.
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app.execute("captions.add", serde_json::json!({"track": track, "text": "one", "time": 0, "durationSeconds": 4.0})).expect("the cue is added");
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    // `captions.add` names the new cue in the engine selection; clearing it makes
    // the window open with nothing selected, which is the case under test.
    h.app.execute("captions.select", serde_json::json!({"captions": []})).expect("the caption selection clears");
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.app.captions.as_ref().is_some_and(|e| e.selected.is_none()), "nothing is selected in the window");

    h.click(egui::Id::new("ff-caption-split"));
    assert_eq!(h.app.status, "Split captions at the playhead");
    assert_eq!(spans(&h), vec![(0, tick(48)), (tick(48), tick(96))], "the playhead cut the cue in two");

    // The list grew by a row, so let the window lay out again before reading the
    // merge controls. Clicking the left half's row selects it, then Merge Down
    // folds its neighbour into it.
    h.frame(Vec::new());
    h.frame(Vec::new());
    let left =
        h.app.sequence().and_then(|q| q.caption_tracks.first()).and_then(|t| t.captions.first()).map(|c| c.id.0).expect("the left half is in the document");
    h.click(egui::Id::new(format!("ff-caption-row-{left}")));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-merge-down"));
    assert_eq!(h.app.status, "Merged caption down");
    assert_eq!(spans(&h), vec![(0, tick(96))], "the merged cue spans both halves");
}

#[test]
fn a_caption_cue_paints_on_its_own_timeline_row_and_a_click_selects_it() {
    let (mut h, _) = seeded();
    // A caption track with one 3 s cue from the 1 s mark, added through the
    // engine so this test is only about the timeline.
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    let added = h
        .app
        .execute("captions.add", serde_json::json!({"track": track, "text": "A caption", "time": TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the caption is added");
    let cue = added["caption"].as_u64().expect("the caption id comes back");
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    let q = h.app.sequence().expect("the fixture has a sequence");
    let caption = q.caption_tracks.iter().flat_map(|t| t.captions.iter()).find(|c| c.id.0 == cue).expect("the cue is in the document");
    let row = q.video_tracks.len() + q.audio_tracks.len();
    let body = h.rect_of(egui::Id::new("ff-timeline-body")).expect("the timeline body registers");
    let expected = edit::timeline_clip_rect(body, row, caption.start, caption.duration, h.app.zoom);
    let id = egui::Id::new(("ff-timeline-caption", cue));
    let rect = h.rect_of(id).expect("the cue paints a bar on its own row");
    assert!((rect.left() - expected.left()).abs() < 1.0, "the bar starts at the cue's own time: {} vs {}", rect.left(), expected.left());
    assert!((rect.width() - expected.width()).abs() < 1.0, "the bar is as long as the cue: {} vs {}", rect.width(), expected.width());
    assert!((rect.top() - expected.top()).abs() < 1.0, "the bar sits on the caption row under the audio tracks: {} vs {}", rect.top(), expected.top());

    // The click, not the Add, must be what names the cue in the engine.
    h.app.session.state.caption_selection.clear();
    h.frame(Vec::new());
    h.click(id);
    assert_eq!(
        h.app.session.state.caption_selection.iter().map(|c| c.0).collect::<Vec<_>>(),
        vec![cue],
        "the click names the cue in the engine's caption selection"
    );
    assert_eq!(h.app.status, "Selected caption");
}

#[test]
fn dragging_a_caption_cue_moves_it_and_its_out_edge_trims_it_each_as_one_undo() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    let added = h
        .app
        .execute("captions.add", serde_json::json!({"track": track, "text": "A caption", "time": TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the caption is added");
    let cue = added["caption"].as_u64().expect("the caption id comes back");
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // A 1 s to 4 s cue. Dragging its body 40 px right is one second later at
    // this zoom; the drag-start waypoint is 10 px in, so the move is 40 px, and
    // release is what commits it.
    let id = egui::Id::new(("ff-timeline-caption", cue));
    let rect = h.rect_of(id).expect("the cue paints a bar");
    let grab = rect.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(50.0, 0.0)]);
    assert_eq!(spans(&h), vec![(tick(48), tick(120))], "the cue moved 1 s later (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Moved caption");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "one Ctrl+Z restores the cue's time");

    // Trimming the tail: the press and the drag-start waypoint both stay inside
    // the 8 px edge band, and the drag is 40 px = one second shorter.
    h.frame(Vec::new());
    let rect = h.rect_of(id).expect("the cue still paints");
    let y = rect.center().y;
    let press = Pos2::new(rect.right() - 1.0, y);
    let grab = Pos2::new(rect.right() - 7.9, y);
    let end = Pos2::new(rect.right() - 47.9, y);
    h.drag(press, &[grab, end]);
    assert_eq!(spans(&h), vec![(tick(24), tick(72))], "the tail lost 1 s (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Trimmed caption");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "one Ctrl+Z restores the cue's length");
}

#[test]
fn a_caption_move_and_trim_snap_to_a_marker_and_one_undo_restores_each() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    let first = h
        .app
        .execute("captions.add", serde_json::json!({"track": track, "text": "one", "time": TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the first cue is added")["caption"]
        .as_u64()
        .expect("the first cue id comes back");
    let second = h
        .app
        .execute("captions.add", serde_json::json!({"track": track, "text": "two", "time": 6 * TICKS_PER_SECOND, "durationSeconds": 2.0}))
        .expect("the second cue is added")["caption"]
        .as_u64()
        .expect("the second cue id comes back");
    // Markers the two gestures are meant to land on: one after the first cue's
    // start, one after the second cue's end.
    h.app.execute("markers.add", serde_json::json!({"time": TICKS_PER_SECOND * 5 / 2, "name": "start"})).expect("the first marker is added");
    h.app.execute("markers.add", serde_json::json!({"time": TICKS_PER_SECOND * 17 / 2, "name": "end"})).expect("the second marker is added");
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // The first cue (1 s to 4 s) dragged 1.45 s later would start at 2.45 s;
    // the 2.5 s marker is inside the 8 px snap radius (0.2 s at this zoom), so
    // the move lands on 2.5 s to 5.5 s instead.
    let first_id = egui::Id::new(("ff-timeline-caption", first));
    let rect = h.rect_of(first_id).expect("the first cue paints a bar");
    let grab = rect.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(68.0, 0.0)]);
    assert_eq!(spans(&h), vec![(tick(60), tick(132)), (tick(144), tick(192))], "the cue's start snapped to the 2.5 s marker (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Moved caption (snapped)");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96)), (tick(144), tick(192))], "one Ctrl+Z restores the cue's time");

    // The second cue's out edge dragged 0.45 s later would end at 8.45 s; the
    // 8.5 s marker pulls it to 8.5 s.
    h.frame(Vec::new());
    let second_id = egui::Id::new(("ff-timeline-caption", second));
    let rect = h.rect_of(second_id).expect("the second cue paints a bar");
    let y = rect.center().y;
    let press = Pos2::new(rect.right() - 1.0, y);
    let grab = Pos2::new(rect.right() - 7.9, y);
    let end = Pos2::new(rect.right() - 7.9 + 18.0, y);
    h.drag(press, &[grab, end]);
    assert_eq!(spans(&h), vec![(tick(24), tick(96)), (tick(144), tick(204))], "the tail snapped to the 8.5 s marker (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Trimmed caption (snapped)");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96)), (tick(144), tick(192))], "one Ctrl+Z restores the tail");
}

#[test]
fn a_caption_move_and_trim_snap_to_a_clip_edge() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app
        .execute("captions.add", serde_json::json!({"track": track, "text": "one", "time": 6 * TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the cue is added");
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // The seeded V1/A1 pair runs from zero to 10 s, so the clip's tail is the
    // edge a caption about that clip should land on. At 40 px per second the
    // 8 px snap radius is 0.2 s.
    let cue = h.app.sequence().and_then(|q| q.caption_tracks.first()).and_then(|t| t.captions.first()).map(|c| c.id.0).expect("the cue is in the document");
    let id = egui::Id::new(("ff-timeline-caption", cue));
    let rect = h.rect_of(id).expect("the cue paints a bar");
    let grab = rect.center();
    // 6 s to 9 s dragged 0.95 s later would end at 9.95 s; the clip's 10 s tail
    // pulls the end to 10 s, so the cue lands 7 s to 10 s.
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(48.0, 0.0)]);
    assert_eq!(spans(&h), vec![(tick(168), tick(240))], "the cue's end snapped to the clip's tail (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Moved caption (snapped)");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(144), tick(216))], "one Ctrl+Z restores the cue's time");

    // The out edge dragged 0.95 s later would end at 9.95 s; the same clip tail
    // pulls it to 10 s.
    h.frame(Vec::new());
    let rect = h.rect_of(id).expect("the cue still paints a bar");
    let y = rect.center().y;
    let press = Pos2::new(rect.right() - 1.0, y);
    let grab = Pos2::new(rect.right() - 7.9, y);
    let end = Pos2::new(rect.right() - 7.9 + 38.0, y);
    h.drag(press, &[grab, end]);
    assert_eq!(spans(&h), vec![(tick(144), tick(240))], "the tail snapped to the clip's end (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Trimmed caption (snapped)");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(144), tick(216))], "one Ctrl+Z restores the tail");
}

#[test]
fn a_caption_move_and_trim_snap_to_the_sequence_in_and_out() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app
        .execute("captions.add", serde_json::json!({"track": track, "text": "one", "time": TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the cue is added");
    h.app.execute("markers.markIn", serde_json::json!({"time": 6 * TICKS_PER_SECOND})).expect("the in point is marked");
    h.app.execute("markers.markOut", serde_json::json!({"time": 17 * TICKS_PER_SECOND / 2})).expect("the out point is marked");
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // 1 s to 4 s dragged 4.95 s later would start at 5.95 s; the sequence In at
    // 6 s is inside the 0.2 s radius and pulls the start over, so the cue lands
    // 6 s to 9 s. The Out at 8.5 s is 0.45 s from the raw end, outside it.
    let cue = h.app.sequence().and_then(|q| q.caption_tracks.first()).and_then(|t| t.captions.first()).map(|c| c.id.0).expect("the cue is in the document");
    let id = egui::Id::new(("ff-timeline-caption", cue));
    let before = h.rect_of(id).expect("the cue paints a bar");
    let grab = before.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(208.0, 0.0)]);
    assert_eq!(spans(&h), vec![(tick(144), tick(216))], "the cue's start snapped to the sequence In (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Moved caption (snapped)");

    // The moved cue's out edge dragged 0.45 s earlier would end at 8.55 s; the
    // sequence Out at 8.5 s pulls it back, so the cue ends on the mark.
    h.frame(Vec::new());
    h.frame(Vec::new());
    let rect = h.rect_of(id).expect("the cue still paints a bar");
    // The bar really is at its new time: a rect read before the move settled
    // would put the press on empty row and the gesture would scrub instead.
    assert!((rect.left() - before.left() - 200.0).abs() < 2.0, "the bar moved 5 s (200 px) with the cue");
    let y = rect.center().y;
    let press = Pos2::new(rect.right() - 1.0, y);
    let grab = Pos2::new(rect.right() - 7.9, y);
    let end = Pos2::new(rect.right() - 7.9 - 18.0, y);
    h.drag(press, &[grab, end]);
    assert_eq!(spans(&h), vec![(tick(144), tick(204))], "the tail snapped to the sequence Out (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Trimmed caption (snapped)");

    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(144), tick(216))], "one Ctrl+Z restores the tail");
    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "and another restores the move");
}

#[test]
fn a_caption_move_snaps_to_whole_seconds_with_the_grid_on() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app
        .execute("captions.add", serde_json::json!({"track": track, "text": "one", "time": TICKS_PER_SECOND, "durationSeconds": 3.0}))
        .expect("the cue is added");
    let spans = |h: &Harness| -> Vec<(i64, i64)> {
        h.app.sequence().map(|q| q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| (c.start.0, c.end().0))).collect()).unwrap_or_default()
    };
    let tick = |frames: i64| FrameRate::FPS_24.tick_of(frames).0;
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());

    let cue = h.app.sequence().and_then(|q| q.caption_tracks.first()).and_then(|t| t.captions.first()).map(|c| c.id.0).expect("the cue is in the document");
    let id = egui::Id::new(("ff-timeline-caption", cue));
    // 1 s to 4 s dragged 4.95 s later would start at 5.95 s and end at 8.95 s.
    // With the grid off nothing is near enough to catch either edge, so the cue
    // keeps its raw time.
    let rect = h.rect_of(id).expect("the cue paints a bar");
    let grab = rect.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(208.0, 0.0)]);
    assert_eq!(h.app.status, "Moved caption", "the grid is off by default");
    h.press(Key::Z, command(false));
    assert_eq!(spans(&h), vec![(tick(24), tick(96))], "one Ctrl+Z restores the cue");

    // The grid chip sits beside the Snap checkbox. Switching it on makes every
    // whole second a target, so the same drag lands 6-9 s.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-timeline-grid"));
    assert_eq!(h.app.status, "Grid snapping on");
    h.frame(Vec::new());
    h.frame(Vec::new());
    let rect = h.rect_of(id).expect("the cue still paints a bar");
    let grab = rect.center();
    h.drag(grab, &[grab + Vec2::new(10.0, 0.0), grab + Vec2::new(208.0, 0.0)]);
    assert_eq!(spans(&h), vec![(tick(144), tick(216))], "the cue snapped to the whole seconds (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Moved caption (snapped)");

    // Switching it back off returns the gesture to its raw time.
    h.click(egui::Id::new("ff-timeline-grid"));
    assert_eq!(h.app.status, "Grid snapping off");
}

#[test]
fn the_program_monitor_previews_captions_burned_in() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app
        .execute("captions.add", serde_json::json!({"track": track, "text": "hello", "time": TICKS_PER_SECOND, "durationSeconds": 2.0}))
        .expect("the cue is added");
    h.app.playhead = Tick(TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.frame(Vec::new());

    let monitor = h.app.monitor.as_ref().expect("the Program monitor rendered a frame");
    assert!(monitor.captions, "the monitor's texture is rendered with the caption burn-in on");
    assert_eq!(monitor.frame, FrameRate::FPS_24.frame_at(Tick(TICKS_PER_SECOND)), "the texture is the playhead's frame");
    assert!(monitor.revision <= h.app.revision, "the texture was built from this document");
}

#[test]
fn a_caption_track_header_toggles_output_and_lock_each_as_one_undo() {
    let (mut h, _) = seeded();
    let created = h.app.execute("captions.newTrack", serde_json::json!({"name": "Dialogue"})).expect("the caption track is added");
    let track = created["track"].as_u64().expect("the track id comes back");
    h.app
        .execute("captions.add", serde_json::json!({"track": track, "text": "A caption", "time": TICKS_PER_SECOND, "durationSeconds": 2.0}))
        .expect("the caption is added");
    let flags =
        |h: &Harness| -> (bool, bool) { h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| (t.enabled, t.locked)).unwrap_or((true, false)) };
    h.app.zoom = 40.0;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(flags(&h), (true, false), "a new caption track outputs and starts unlocked");

    // The caption header carries the same real document switches the video and
    // audio headers do: output (the engine's per-track `enabled`) and lock.
    h.click(egui::Id::new(("ff-caption-visible", track)));
    assert!(!flags(&h).0, "the eye turns the track's output off");
    assert_eq!(h.app.status, "Visibility updated");
    h.press(Key::Z, command(false));
    assert!(flags(&h).0, "one Ctrl+Z restores the output");

    h.frame(Vec::new());
    h.click(egui::Id::new(("ff-caption-lock", track)));
    assert!(flags(&h).1, "the lock closes the track");
    assert_eq!(h.app.status, "Lock updated");
    h.press(Key::Z, command(false));
    assert!(!flags(&h).1, "one Ctrl+Z unlocks it");
}

#[test]
fn caption_style_buttons_change_the_track_style_each_as_one_undo() {
    let (mut h, _) = seeded();
    h.click(egui::Id::new("ff-caption-open"));
    // The anchored window positions itself from the previous frame's size and
    // settles after a couple of frames, so its controls are addressable.
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let style = |h: &Harness| -> (bool, f32) {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| (t.style.background, t.style.size)).unwrap_or((true, 54.0))
    };
    assert_eq!(h.app.sequence().map(|q| q.caption_tracks.len()), Some(1), "Add Track creates the window's target track");
    assert_eq!(style(&h), (true, 54.0), "a new track takes the engine's default style");

    // The style row drives the engine's own `captions.setStyle`: the BG switch
    // flips the box behind the text, A- / A+ step the size, and Reset returns
    // that track to the engine defaults. Each click is one undoable edit.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-bg"));
    assert!(!style(&h).0, "the background box switches off (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption style updated");
    h.press(Key::Z, command(false));
    assert!(style(&h).0, "one Ctrl+Z restores the background");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-size-up"));
    assert!((style(&h).1 - 58.0).abs() < 0.01, "A+ steps the size up by 4 px: {} px", style(&h).1);
    h.press(Key::Z, command(false));
    assert!((style(&h).1 - 54.0).abs() < 0.01, "one Ctrl+Z restores the size");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-size-down"));
    assert!((style(&h).1 - 50.0).abs() < 0.01, "A- steps the size down by 4 px: {} px", style(&h).1);
    h.click(egui::Id::new("ff-caption-bg"));
    assert!(!style(&h).0, "the background is still off after the size change");
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-style-reset"));
    assert_eq!(style(&h), (true, 54.0), "Reset returns the engine defaults");
    assert_eq!(h.app.status, "Reset caption style");
}

#[test]
fn the_caption_window_bulk_hides_and_shows_tracks_each_as_one_undo() {
    let (mut h, _) = seeded();
    let flags = |h: &Harness| -> Vec<bool> { h.app.sequence().map(|q| q.caption_tracks.iter().map(|t| t.enabled).collect()).unwrap_or_default() };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    assert_eq!(flags(&h), vec![true, true], "two tracks start with their output on");

    // The engine's bulk switches are otherwise unreachable from the shell:
    // hide every caption track at once, then show them all again, each as one
    // undoable edit.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-hide-all"));
    assert_eq!(flags(&h), vec![false, false], "Hide All turns every track off (status {:?})", h.app.status);
    assert_eq!(h.app.status, "All caption tracks hidden");
    h.press(Key::Z, command(false));
    assert_eq!(flags(&h), vec![true, true], "one Ctrl+Z restores both outputs");

    // Turn just one track off so Show All has something to change.
    let first = h.app.sequence().expect("a sequence").caption_tracks[0].id.0;
    h.app.execute("captions.setTrack", serde_json::json!({"track": first, "enabled": false})).expect("one track hidden");
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-show-all"));
    assert_eq!(flags(&h), vec![true, true], "Show All turns every track on");
    assert_eq!(h.app.status, "All caption tracks shown");
    h.press(Key::Z, command(false));
    assert_eq!(flags(&h), vec![false, true], "one Ctrl+Z restores the previous output state");
}

#[test]
fn the_caption_editor_speaker_field_sets_the_selected_cue_voice_as_one_undo() {
    let (mut h, _) = seeded();
    let speaker = |h: &Harness| -> Option<String> {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).and_then(|t| t.captions.first()).and_then(|c| c.speaker.clone())
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add"));
    assert_eq!(speaker(&h), None, "a new cue has no speaker (status {:?})", h.app.status);

    // `captions.setText` also carries the WebVTT voice span, which the window
    // never sent: its Apply only wrote the text. The speaker field writes it
    // as part of the same undoable caption edit, and a blank field clears it.
    h.focus(egui::Id::new("ff-caption-speaker"));
    h.retype("Interviewer");
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-apply"));
    assert_eq!(speaker(&h).as_deref(), Some("Interviewer"), "the speaker field writes the cue's voice (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(speaker(&h), None, "one Ctrl+Z restores the cue's speaker");
}

#[test]
fn the_caption_window_deletes_the_target_track_and_can_undo_it() {
    let (mut h, _) = seeded();
    let tracks = |h: &Harness| -> Vec<u64> { h.app.sequence().map(|q| q.caption_tracks.iter().map(|t| t.id.0).collect()).unwrap_or_default() };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let before = tracks(&h);
    assert_eq!(before.len(), 2, "two tracks to delete from (status {:?})", h.app.status);
    let target = h.app.captions.as_ref().and_then(|editor| editor.track);
    assert_eq!(target, before.first().copied(), "the newest track is the window's target");

    // `captions.deleteTrack` drops a track and its cues as one undoable edit;
    // the window then falls back to the track that is left.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-delete-track"));
    let after = tracks(&h);
    assert_eq!(after.len(), 1, "the target track is gone (status {:?})", h.app.status);
    assert!(!after.contains(&target.unwrap()), "the deleted track is the one the window targeted");
    assert_eq!(h.app.status, "Deleted caption track");
    assert_eq!(h.app.captions.as_ref().and_then(|editor| editor.track), after.first().copied(), "the window retargets the remaining track");
    h.press(Key::Z, command(false));
    assert_eq!(tracks(&h), before, "one Ctrl+Z restores the track");

    // Deleting the last track empties the list and the window's target.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-delete-track"));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-delete-track"));
    assert!(tracks(&h).is_empty(), "no tracks left (status {:?})", h.app.status);
    assert!(h.app.captions.as_ref().and_then(|editor| editor.track).is_none(), "the window has no target left");
    h.press(Key::Z, command(false));
    assert_eq!(tracks(&h).len(), 1, "one Ctrl+Z restores the last track");
}

#[test]
fn caption_type_row_cycles_the_font_and_steps_line_spacing_each_as_one_undo() {
    let (mut h, _) = seeded();
    let style = |h: &Harness| -> filmcraft_project::CaptionStyle {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| t.style.clone()).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let start = style(&h);
    assert_eq!(start.font, "Inter", "a new track uses the engine's bundled default family");
    assert!((start.line_spacing - 1.25).abs() < 1e-6, "and its default line spacing (got {})", start.line_spacing);

    // `captions.setStyle` also carries the family and the line spacing. The
    // cycle stays on the engine's three bundled faces, so every entry really
    // renders instead of falling back, and the engine clamps the spacing.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-font"));
    assert_eq!(style(&h).font, "JetBrains Mono", "the family steps Inter to JetBrains Mono (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption style updated");
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).font, start.font, "one Ctrl+Z restores the family");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-spacing-up"));
    assert!((style(&h).line_spacing - 1.30).abs() < 1e-6, "spacing steps 1.25 to 1.30 (got {})", style(&h).line_spacing);
    h.press(Key::Z, command(false));
    assert!((style(&h).line_spacing - 1.25).abs() < 1e-6, "one Ctrl+Z restores the spacing");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-spacing-down"));
    assert!((style(&h).line_spacing - 1.20).abs() < 1e-6, "and steps back down (got {})", style(&h).line_spacing);
}

#[test]
fn caption_colour_rows_cycle_text_box_and_outline_each_as_one_undo() {
    let (mut h, _) = seeded();
    let style = |h: &Harness| -> filmcraft_project::CaptionStyle {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| t.style.clone()).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let start = style(&h);
    assert_eq!(start.color, [255, 255, 255, 255], "a new track takes the engine's default text colour");
    assert_eq!(start.background_color, [0, 0, 0, 191], "and its default box colour");
    assert_eq!(start.outline_color, [0, 0, 0, 255], "and its default outline colour");

    // The rest of `captions.setStyle`: the three colours. Each control steps
    // its own colour through the app's palette, one undoable edit per click.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-text-color"));
    assert_eq!(style(&h).color, [255, 255, 0, 255], "text steps white to yellow (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption style updated");
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).color, start.color, "one Ctrl+Z restores the text colour");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-box-color"));
    assert_eq!(style(&h).background_color, [0, 0, 0, 255], "the box steps to opaque black (got {:?})", style(&h).background_color);
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).background_color, start.background_color, "one Ctrl+Z restores the box colour");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-outline-color"));
    assert_eq!(style(&h).outline_color, [255, 255, 255, 255], "the outline steps black to white (got {:?})", style(&h).outline_color);
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).outline_color, start.outline_color, "one Ctrl+Z restores the outline colour");
}

#[test]
fn the_caption_colour_row_sets_an_arbitrary_hex_value() {
    let (mut h, _) = seeded();
    let style = |h: &Harness| -> filmcraft_project::CaptionStyle {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| t.style.clone()).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let start = style(&h);

    // The hex row is not a palette: the slot chip picks which of the three
    // colours the field writes, and the text is the engine's own spelling. A
    // six-digit value is opaque; eight digits carry their own alpha.
    h.frame(Vec::new());
    h.focus(egui::Id::new("ff-caption-hex"));
    h.retype("#3366ffcc");
    h.click(egui::Id::new("ff-caption-hex-set"));
    assert_eq!(style(&h).color, [0x33, 0x66, 0xff, 0xcc], "the picked colour is written with its alpha (got {:?})", style(&h).color);
    assert_eq!(h.app.status, "Caption text colour set");
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).color, start.color, "one Ctrl+Z restores the palette colour");

    // The slot chip steps to the box colour, which is a different key.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-hex-slot"));
    h.frame(Vec::new());
    h.focus(egui::Id::new("ff-caption-hex"));
    h.retype("#123456");
    h.click(egui::Id::new("ff-caption-hex-set"));
    assert_eq!(style(&h).background_color, [0x12, 0x34, 0x56, 0xff], "the box slot sets an opaque box colour (got {:?})", style(&h).background_color);
    assert_eq!(style(&h).color, start.color, "the text colour is untouched");
    assert_eq!(h.app.status, "Caption box colour set");
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).background_color, start.background_color, "one Ctrl+Z restores the box colour");

    // A word is refused with a reason, and a refused colour is not an edit.
    h.frame(Vec::new());
    h.focus(egui::Id::new("ff-caption-hex"));
    h.retype("blue");
    h.click(egui::Id::new("ff-caption-hex-set"));
    assert!(
        h.app.captions.as_ref().and_then(|e| e.error.as_deref()).is_some_and(|error| error.starts_with("not a colour")),
        "the window says what is wrong (error {:?})",
        h.app.captions.as_ref().and_then(|e| e.error.clone())
    );
    assert_eq!(style(&h).background_color, start.background_color, "a refused colour leaves the box alone");
}

#[test]
fn caption_style_row_sets_alignment_anchor_margin_and_outline_each_as_one_undo() {
    let (mut h, _) = seeded();
    let style = |h: &Harness| -> filmcraft_project::CaptionStyle {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| t.style.clone()).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    let start = style(&h);
    assert_eq!(
        (start.align, start.anchor),
        (filmcraft_project::CaptionAlign::Center, filmcraft_project::CaptionAnchor::Bottom),
        "a new track takes the engine's default place"
    );

    // The rest of `captions.setStyle`: alignment and anchor cycle through the
    // engine's own three values, and margin / outline step by a fixed amount
    // inside the engine's clamps. Each click is one undoable edit.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-align"));
    assert_eq!(style(&h).align, filmcraft_project::CaptionAlign::Right, "center steps to right (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption style updated");
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).align, filmcraft_project::CaptionAlign::Center, "one Ctrl+Z restores the alignment");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-anchor"));
    assert_eq!(style(&h).anchor, filmcraft_project::CaptionAnchor::Top, "bottom wraps to top (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(style(&h).anchor, filmcraft_project::CaptionAnchor::Bottom, "one Ctrl+Z restores the anchor");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-margin-up"));
    assert!((style(&h).margin - 0.10).abs() < 1e-6, "margin steps up from 0.08 to 0.10 (got {})", style(&h).margin);
    h.press(Key::Z, command(false));
    assert!((style(&h).margin - 0.08).abs() < 1e-6, "one Ctrl+Z restores the margin");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-outline-up"));
    assert!((style(&h).outline - 2.0).abs() < 1e-6, "outline steps up from 0 to 2 px (got {})", style(&h).outline);
    h.click(egui::Id::new("ff-caption-outline-down"));
    h.click(egui::Id::new("ff-caption-outline-down"));
    assert!((style(&h).outline - 0.0).abs() < 1e-6, "outline never goes below the engine's floor");
}

#[test]
fn the_caption_window_renames_a_track_and_cycles_its_format_each_as_one_undo() {
    let (mut h, _) = seeded();
    let track = |h: &Harness| -> (String, String) {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| (t.name.clone(), t.format.label().to_string())).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    assert_eq!(track(&h), ("Subtitle".to_string(), "Subtitle".to_string()), "Add Track names the track after its format (status {:?})", h.app.status);

    // `captions.setTrack` carries the track's identity, not just its output:
    // the window's name field commits a rename and the format control steps to
    // the next engine format. Each click is one undoable edit.
    h.focus(egui::Id::new("ff-caption-name"));
    h.retype("Interview");
    h.click(egui::Id::new("ff-caption-rename"));
    assert_eq!(track(&h).0, "Interview", "the name field renames the track (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Renamed caption track");
    h.press(Key::Z, command(false));
    assert_eq!(track(&h).0, "Subtitle", "one Ctrl+Z restores the name");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-format-cycle"));
    assert_eq!(track(&h).1, "CEA-608", "the format control steps to the next engine format (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption format: CEA-608");
    h.press(Key::Z, command(false));
    assert_eq!(track(&h).1, "Subtitle", "one Ctrl+Z restores the format");
}

#[test]
fn caption_language_row_sets_the_tag_and_toggles_sync_lock_each_as_one_undo() {
    let (mut h, _) = seeded();
    let track = |h: &Harness| -> (String, bool) {
        h.app.sequence().and_then(|q| q.caption_tracks.first()).map(|t| (t.language.clone(), t.sync_lock)).unwrap_or_default()
    };
    h.click(egui::Id::new("ff-caption-open"));
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-add-track"));
    assert_eq!(track(&h), ("en".to_string(), true), "a new track is tagged en and follows other tracks (status {:?})", h.app.status);

    // `captions.setTrack` carries the track's language tag and its sync lock
    // too, but the window only reaches the name and the format. The field
    // commits a BCP-47 tag (the engine stores it verbatim, so the window
    // trims it) and the lock control toggles the engine's own value.
    h.focus(egui::Id::new("ff-caption-language"));
    h.retype("fr-CA");
    h.click(egui::Id::new("ff-caption-language-set"));
    assert_eq!(track(&h).0, "fr-CA", "the language field sets the tag (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption language set");
    h.press(Key::Z, command(false));
    assert_eq!(track(&h).0, "en", "one Ctrl+Z restores the tag");

    h.frame(Vec::new());
    h.click(egui::Id::new("ff-caption-sync"));
    assert!(!track(&h).1, "the sync control turns the lock off (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Caption sync lock off");
    h.press(Key::Z, command(false));
    assert!(track(&h).1, "one Ctrl+Z restores the lock");
}

#[test]
fn dragging_the_out_edge_trims_the_tail_and_ctrl_z_restores_the_length() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    let (_, duration_before) = v1_span(&h.app);
    let y = clip.center().y;

    // Press inside the 8 px edge band, and keep the drag-start waypoint inside
    // it too: the timeline reads the gesture from that first waypoint, so a
    // waypoint that escaped the band would become a move instead of a trim.
    let press = Pos2::new(clip.right() - 1.0, y);
    let grab = Pos2::new(clip.right() - 7.9, y);
    let end = Pos2::new(clip.right() - 47.9, y);
    h.drag(press, &[grab, end]);

    let (start, duration) = v1_span(&h.app);
    assert_eq!(start, Tick::ZERO, "trimming the out edge leaves the start alone");
    assert!((duration.seconds() - 9.0).abs() < 0.02, "the tail lost 1 s: {}s", duration.seconds());
    assert_eq!(h.app.status, "Trimmed out edge");

    h.press(Key::Z, command(false));
    assert_eq!(v1_span(&h.app).1, duration_before, "the trim is one undo step");
}

#[test]
fn dragging_the_in_edge_trims_the_head_and_leaves_the_tail_in_place() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    let (start_before, duration_before) = v1_span(&h.app);
    let y = clip.center().y;

    let press = Pos2::new(clip.left() + 1.0, y);
    let grab = Pos2::new(clip.left() + 7.9, y);
    let end = Pos2::new(clip.left() + 27.9, y);
    h.drag(press, &[grab, end]);

    let (start, duration) = v1_span(&h.app);
    assert!((start.seconds() - 0.5).abs() < 0.02, "the head moved in by 0.5 s: {}s", start.seconds());
    assert!((duration.seconds() - 9.5).abs() < 0.02, "the clip is 0.5 s shorter: {}s", duration.seconds());
    assert_eq!(start + duration, start_before + duration_before, "a regular trim moves the head, not the tail");
    assert_eq!(h.app.status, "Trimmed in edge");
}

#[test]
fn clicking_a_clip_selects_it_and_clicking_empty_space_deselects() {
    let (mut h, _) = seeded();
    let (body, clip) = timeline_at(&mut h, 40.0);
    assert!(h.app.selection.is_none(), "nothing is selected before the click");

    h.click_at(clip.center());
    assert_eq!(h.app.selection, Some(v1_id(&h.app)), "the click selected the clip under the pointer");

    // Same row, past the clip's right edge: a hit-rect miss, so the timeline
    // scrubs and clears the selection instead of selecting anything.
    let empty = Pos2::new(clip.right() + 40.0, clip.center().y);
    h.click_at(empty);
    assert!(h.app.selection.is_none(), "empty space on a clip row deselects");
    let scrubbed = (empty.x - body.left()) as f64 / 40.0;
    assert!((h.app.playhead.seconds() - scrubbed).abs() < 0.01, "and scrubs to {}s, not {}", h.app.playhead.seconds(), scrubbed);
}

#[test]
fn delete_removes_the_selected_clip_and_ctrl_z_restores_it() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);

    h.click_at(clip.center());
    assert_eq!(h.app.selection, Some(v1_id(&h.app)), "the pointer selected the clip to delete");

    h.press(Key::Delete, Modifiers::NONE);

    assert_eq!(video_clips(&h.app), 0, "Delete removed the selected video clip");
    assert_eq!(audio_clips(&h.app), 0, "the linked sound went with it");
    assert_eq!(h.app.status, "Clip removed");
    assert!(h.app.selection.is_none(), "a deleted clip is no longer selected");

    h.press(Key::Z, command(false));
    assert_eq!(video_clips(&h.app), 1, "Ctrl+Z brought the clip back");
    assert_eq!(audio_clips(&h.app), 1, "and its linked sound");
}

// ---- relinking missing media ----------------------------------------------

/// A scratch folder under the OS temp directory, unique per call.
fn scratch(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("ff-relink-{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create the scratch folder");
    dir
}

/// Write a real 16-bit PCM WAV the media crate can open. The engine's own
/// movie helpers are not visible from this crate, and a WAV is one
/// deterministic write with no encoder.
fn wav_fixture(dir: &Path, name: &str) -> PathBuf {
    let samples: Vec<f32> = (0..24_000).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
    let path = dir.join(name);
    std::fs::write(&path, filmcraft_media::wav::write_wav16(&samples, 1, 48_000)).expect("write the WAV");
    path
}

/// A real file's properties, read once and dropped. `open_path` reads the file
/// whole, so no handle is left open on it — the recorded path of a missing item
/// is never touched on disk, which matters on Windows where an imported file is
/// held open by the streaming reader.
fn wav_info(path: &Path) -> filmcraft_media::MediaInfo {
    let source = filmcraft_media::open_path(path, &[]).expect("open the WAV to read its properties");
    source.info().clone()
}

/// Add a project item that names `recorded` (a file that is not there) but
/// carries a real file's properties, so the offline scan reports it missing.
fn add_missing_item(app: &mut App, name: &str, recorded: &Path, info: filmcraft_media::MediaInfo) -> ItemId {
    app.edit_project("Missing media", |project, _| {
        Ok(project.add_item(
            name,
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: recorded.display().to_string() },
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        ))
    })
    .expect("add the item that names the missing file")
}

/// The file path the project stores for a media item.
fn media_path(app: &App, item: ItemId) -> String {
    match &app.session.project.item(item).and_then(|i| i.as_media()).expect("a media item").media {
        MediaRef::File { path } => path.clone(),
        MediaRef::Generator(_) => panic!("the relink fixture is file media"),
    }
}

#[test]
fn a_missing_file_shows_the_badge_and_the_relink_dialog_lists_it() {
    let (mut h, _) = seeded();
    h.app.refresh_offline();
    assert!(!h.app.has_offline_media(), "a project of generators has nothing missing");
    assert!(RelinkDialog::open(&h.app).rows.is_empty(), "and the dialog has nothing to show");

    let present = wav_fixture(&scratch("present"), "take.wav");
    let recorded = scratch("missing").join("take.wav");
    let item = add_missing_item(&mut h.app, "take", &recorded, wav_info(&present));
    h.app.refresh_offline();

    assert!(h.app.has_offline_media(), "the badge appears once a named file is not there");
    let dialog = RelinkDialog::open(&h.app);
    assert_eq!(dialog.rows.len(), 1, "the one missing file is listed");
    assert_eq!(dialog.rows[0].item, item, "by the item the project holds");
    assert_eq!(dialog.rows[0].file_name, "take.wav");
    assert_eq!(dialog.rows[0].status, "missing");
    assert_eq!(dialog.selected, Some(0), "the first row is ready to link");
    assert_eq!(dialog.path, recorded.display().to_string(), "the path field starts at the recorded location");
}

#[test]
fn linking_a_missing_row_repairs_the_path_and_ctrl_z_restores_it() {
    let (mut h, _) = seeded();
    let found = wav_fixture(&scratch("found"), "take.wav");
    let recorded = scratch("recorded").join("take.wav");
    let item = add_missing_item(&mut h.app, "take", &recorded, wav_info(&found));
    let old_path = media_path(&h.app, item);
    h.app.refresh_offline();
    assert!(h.app.has_offline_media(), "the project cannot find the recorded file");

    let mut dialog = RelinkDialog::open(&h.app);
    dialog.select(0);
    dialog.path = found.display().to_string();
    dialog.link(&mut h.app, false);

    assert_eq!(media_path(&h.app, item), found.display().to_string(), "the project now points at the real file");
    assert!(!h.app.has_offline_media(), "the badge clears once the file is linked");
    assert!(dialog.rows.is_empty(), "the dialog has nothing left to link");
    assert!(dialog.message.as_deref().unwrap_or_default().starts_with("Linked"), "the dialog reports the link: {:?}", dialog.message);

    h.press(Key::Z, command(false));
    assert_eq!(media_path(&h.app, item), old_path, "the relink is one undo step");
}

#[test]
fn a_mismatched_file_is_refused_until_forced() {
    let (mut h, _) = seeded();
    let dir = scratch("candidates");
    let found = wav_fixture(&dir, "take.wav");
    let other = wav_fixture(&dir, "different.wav");
    let recorded = scratch("recorded-2").join("take.wav");
    let item = add_missing_item(&mut h.app, "take", &recorded, wav_info(&found));
    h.app.refresh_offline();

    let mut dialog = RelinkDialog::open(&h.app);
    dialog.select(0);
    dialog.path = other.display().to_string();
    dialog.link(&mut h.app, false);

    assert!(dialog.message.as_deref().unwrap_or_default().contains("doesn't match"), "the mismatch is reported: {:?}", dialog.message);
    assert_eq!(dialog.rows.len(), 1, "the row is still there");
    assert!(h.app.has_offline_media(), "nothing was linked");

    dialog.link(&mut h.app, true);
    assert!(dialog.rows.is_empty(), "Force linked the mismatched file anyway");
    assert_eq!(media_path(&h.app, item), other.display().to_string());
}

#[test]
fn the_relink_button_opens_the_dialog_and_its_link_button_repairs_the_project() {
    let (mut h, _) = seeded();
    let found = wav_fixture(&scratch("button-found"), "take.wav");
    let recorded = scratch("button-recorded").join("take.wav");
    let item = add_missing_item(&mut h.app, "take", &recorded, wav_info(&found));
    h.app.refresh_offline();
    h.frame(Vec::new());

    // The badge's button appears in the media browser; a click opens the dialog.
    h.click(egui::Id::new("ff-relink-open"));
    assert!(h.app.relink.is_some(), "the media-browser button opened the dialog");

    // One frame lays the floating window out, then its rows are addressable.
    h.frame(Vec::new());
    h.click(egui::Id::new(("ff-relink-row", 0usize)));
    assert_eq!(h.app.relink.as_ref().and_then(|d| d.selected), Some(0), "clicking a row selects it");

    // Typing would need focus and text events; the field is set directly, the
    // way a pasted path arrives, and the Link button is still a real click.
    h.app.relink.as_mut().expect("the dialog is open").path = found.display().to_string();
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-relink-link"));

    let dialog = h.app.relink.as_ref().expect("the dialog stays open");
    assert!(dialog.rows.is_empty(), "the Link button cleared the row");
    assert_eq!(media_path(&h.app, item), found.display().to_string(), "and repointed the project");
    assert!(!h.app.has_offline_media(), "the badge is gone");
}

// ---- source range drag and source markers ---------------------------------

/// The marks the project holds for a media item.
fn source_marks(app: &App, item: ItemId) -> (Option<Tick>, Option<Tick>) {
    let media = app.session.project.item(item).and_then(|i| i.as_media()).expect("a media item");
    (media.mark_in, media.mark_out)
}

/// The open source's marker starts, in project order.
fn source_marker_starts(app: &App) -> Vec<Tick> {
    let Some(item) = app.session.state.source_item else { return Vec::new() };
    app.session.project.item(item).and_then(|i| i.as_media()).map(|m| m.markers.iter().map(|k| k.start).collect()).unwrap_or_default()
}

/// Open the seeded clip in the Source monitor and mark In at 2 s and Out at
/// 6 s through the real commands, so the range bar has two interior handles.
fn source_with_marks(h: &mut Harness, item: ItemId) {
    edit::open_source(&mut h.app, item);
    h.app.session.execute("source.setPlayhead", serde_json::json!({"frame": 48})).unwrap();
    edit::source_mark(&mut h.app, true);
    h.app.session.execute("source.setPlayhead", serde_json::json!({"frame": 144})).unwrap();
    edit::source_mark(&mut h.app, false);
    h.frame(Vec::new());
}

#[test]
fn dragging_the_source_in_handle_sets_the_mark_and_one_undo_restores_it() {
    let (mut h, item) = seeded();
    source_with_marks(&mut h, item);
    let before = source_marks(&h.app, item);
    assert_eq!(before, (Some(Tick(2 * TICKS_PER_SECOND)), Some(Tick(6 * TICKS_PER_SECOND))), "the fixture marked 2 s to 6 s");

    let bar = h.rect_of(egui::Id::new("ff-source-range")).expect("the range bar is laid out");
    let handle = h.rect_of(egui::Id::new("ff-source-range-in")).expect("the In handle is laid out");
    // A tenth of the bar is exactly one second of this ten-second clip.
    let step = egui::vec2(bar.width() / 10.0, 0.0);

    h.drag(handle.center(), &[handle.center() + step]);

    assert_eq!(source_marks(&h.app, item).0, Some(Tick(3 * TICKS_PER_SECOND)), "dragging the In handle by one second moved the mark");
    assert_eq!(source_marks(&h.app, item).1, before.1, "the Out mark stayed put");

    h.press(Key::Z, command(false));
    assert_eq!(source_marks(&h.app, item), before, "the whole drag is one undo step");
}

#[test]
fn dragging_the_source_range_body_moves_both_marks() {
    let (mut h, item) = seeded();
    source_with_marks(&mut h, item);

    let bar = h.rect_of(egui::Id::new("ff-source-range")).expect("the range bar is laid out");
    let body = h.rect_of(egui::Id::new("ff-source-range-body")).expect("the range body is laid out");
    let step = egui::vec2(bar.width() / 10.0, 0.0);

    h.drag(body.center(), &[body.center() + step]);

    assert_eq!(
        source_marks(&h.app, item),
        (Some(Tick(3 * TICKS_PER_SECOND)), Some(Tick(7 * TICKS_PER_SECOND))),
        "the body drag slid both marks forward by one second"
    );
}

// ---- sequence In/Out ruler drag -------------------------------------------

/// The Program (sequence) In/Out marks the document holds.
fn sequence_marks(app: &App) -> (Option<Tick>, Option<Tick>) {
    app.sequence().map(|q| (q.mark_in, q.mark_out)).unwrap_or((None, None))
}

/// Mark In at 2 s and Out at 6 s on the sequence through the real commands, so
/// the ruler has two interior handles to drag.
fn sequence_with_marks(h: &mut Harness) {
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    edit::program_mark(&mut h.app, true);
    h.app.playhead = Tick(6 * TICKS_PER_SECOND);
    edit::program_mark(&mut h.app, false);
    h.frame(Vec::new());
}

#[test]
fn dragging_the_sequence_in_handle_sets_the_mark_and_one_undo_restores_it() {
    let (mut h, _) = seeded();
    assert_eq!(sequence_marks(&h.app), (None, None), "the fixture starts with no Program marks");
    assert!(h.rect_of(egui::Id::new("ff-sequence-mark-in")).is_none(), "no handle is painted without a mark");
    sequence_with_marks(&mut h);
    let before = sequence_marks(&h.app);
    assert_eq!(before, (Some(Tick(2 * TICKS_PER_SECOND)), Some(Tick(6 * TICKS_PER_SECOND))), "the fixture marked 2 s to 6 s");

    let body = h.rect_of(egui::Id::new("ff-timeline-body")).expect("the timeline body registers `ff-timeline-body`");
    let handle = h.rect_of(egui::Id::new("ff-sequence-mark-in")).expect("the Program In handle is laid out");
    let at_two = body.left() + 2.0 * h.app.zoom;
    assert!((handle.center().x - at_two).abs() < 1.5, "the In handle sits on the 2 s mark");
    // The ruler zoom is pixels per second, so one second is one zoom-step wide.
    let step = egui::vec2(h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + step]);

    assert_eq!(sequence_marks(&h.app).0, Some(Tick(3 * TICKS_PER_SECOND)), "dragging the In handle by one second moved the mark");
    assert_eq!(sequence_marks(&h.app).1, before.1, "the Out mark stayed put");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_marks(&h.app), before, "the whole drag is one undo step");
}

#[test]
fn dragging_the_sequence_out_handle_sets_the_mark_and_one_undo_restores_it() {
    let (mut h, _) = seeded();
    sequence_with_marks(&mut h);
    let before = sequence_marks(&h.app);

    let handle = h.rect_of(egui::Id::new("ff-sequence-mark-out")).expect("the Program Out handle is laid out");
    let step = egui::vec2(h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + step]);

    assert_eq!(sequence_marks(&h.app).1, Some(Tick(7 * TICKS_PER_SECOND)), "dragging the Out handle by one second moved the mark");
    assert_eq!(sequence_marks(&h.app).0, before.0, "the In mark stayed put");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_marks(&h.app), before, "the whole drag is one undo step");
}

#[test]
fn dragging_the_sequence_out_before_the_in_clamps_at_the_in() {
    let (mut h, _) = seeded();
    sequence_with_marks(&mut h);

    let handle = h.rect_of(egui::Id::new("ff-sequence-mark-out")).expect("the Program Out handle is laid out");
    let back_five = egui::vec2(-5.0 * h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + back_five]);

    assert_eq!(
        sequence_marks(&h.app),
        (Some(Tick(2 * TICKS_PER_SECOND)), Some(Tick(2 * TICKS_PER_SECOND))),
        "an Out dragged past In stops on the In mark instead of clearing it"
    );
}

// ---- sequence marker ruler drag -------------------------------------------

/// The sequence marker starts, in document order.
fn sequence_marker_starts(app: &App) -> Vec<Tick> {
    app.sequence().map(|q| q.markers.iter().map(|m| m.start).collect()).unwrap_or_default()
}

/// The id of the sequence marker whose start is `at`.
fn sequence_marker_id(app: &App, at: Tick) -> u64 {
    app.sequence().and_then(|q| q.markers.iter().find(|m| m.start == at).map(|m| m.id.0)).expect("a sequence marker at the expected time")
}

#[test]
fn dragging_the_sequence_marker_handle_moves_only_that_marker_and_one_undo_restores_it() {
    let (mut h, _) = seeded();
    h.app.execute("markers.add", serde_json::json!({"time": 2 * TICKS_PER_SECOND, "name": "A"})).unwrap();
    h.app.execute("markers.add", serde_json::json!({"time": 6 * TICKS_PER_SECOND, "name": "B"})).unwrap();
    h.frame(Vec::new());
    let before = sequence_marker_starts(&h.app);
    assert_eq!(before, vec![Tick(2 * TICKS_PER_SECOND), Tick(6 * TICKS_PER_SECOND)], "two sequence markers");
    let marker_id = sequence_marker_id(&h.app, Tick(2 * TICKS_PER_SECOND));

    let body = h.rect_of(egui::Id::new("ff-timeline-body")).expect("the timeline body registers `ff-timeline-body`");
    let handle = h.rect_of(egui::Id::new(("ff-sequence-marker-handle", marker_id))).expect("the marker has a ruler handle");
    let at_two = body.left() + 2.0 * h.app.zoom;
    assert!((handle.center().x - at_two).abs() < 1.5, "the marker handle sits on the 2 s mark");
    // The ruler zoom is pixels per second, so one second is one zoom-step wide.
    let step = egui::vec2(h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + step]);

    assert_eq!(sequence_marker_starts(&h.app), vec![Tick(3 * TICKS_PER_SECOND), Tick(6 * TICKS_PER_SECOND)], "only the dragged marker moved, by one second");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_marker_starts(&h.app), before, "the whole drag is one undo step");
}

#[test]
fn dragging_a_sequence_marker_before_the_start_clamps_at_zero() {
    let (mut h, _) = seeded();
    h.app.execute("markers.add", serde_json::json!({"time": 2 * TICKS_PER_SECOND, "name": "A"})).unwrap();
    h.frame(Vec::new());
    let marker_id = sequence_marker_id(&h.app, Tick(2 * TICKS_PER_SECOND));
    let handle = h.rect_of(egui::Id::new(("ff-sequence-marker-handle", marker_id))).expect("the marker has a ruler handle");

    let back_five = egui::vec2(-5.0 * h.app.zoom, 0.0);
    h.drag(handle.center(), &[handle.center() + back_five]);

    assert_eq!(sequence_marker_starts(&h.app), vec![Tick::ZERO], "a marker dragged past the start stops at zero");
}

// ---- marker list ----------------------------------------------------------

/// Open the floating timeline-marker list from the timeline header and lay the
/// window out, so its rows are addressable on the next frame.
fn marker_list_open(h: &mut Harness) {
    h.click(egui::Id::new("ff-marker-list-open"));
    // The anchored window positions itself from the previous frame's size, so
    // let it settle before its rows are clicked.
    h.frame(Vec::new());
    h.frame(Vec::new());
}

#[test]
fn the_marker_list_selects_a_row_and_seeks_the_playhead_to_its_marker() {
    let (mut h, _) = seeded();
    h.app.execute("markers.add", serde_json::json!({"time": 2 * TICKS_PER_SECOND, "name": "Intro"})).unwrap();
    h.app.execute("markers.add", serde_json::json!({"time": 6 * TICKS_PER_SECOND, "name": "Outro"})).unwrap();
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    let intro = sequence_marker_id(&h.app, Tick(2 * TICKS_PER_SECOND));

    marker_list_open(&mut h);
    h.click(egui::Id::new(("ff-marker-list-row", intro)));

    assert_eq!(h.app.playhead, Tick(2 * TICKS_PER_SECOND), "the row seeks the Program playhead to its marker");
    assert_eq!(h.app.session.playhead(), Tick(2 * TICKS_PER_SECOND), "the engine playhead stays in step");
    assert_eq!(h.app.status, "Marker \"Intro\" at 00:00:02:00", "the row names the marker and its position");

    h.frame(Vec::new());
    let outro = sequence_marker_id(&h.app, Tick(6 * TICKS_PER_SECOND));
    h.click(egui::Id::new(("ff-marker-list-row", outro)));
    assert_eq!(h.app.playhead, Tick(6 * TICKS_PER_SECOND), "another row moves to its own marker");
    assert_eq!(h.app.status, "Marker \"Outro\" at 00:00:06:00");
}

#[test]
fn deleting_a_marker_from_the_list_removes_only_that_marker_and_one_undo_restores_it() {
    let (mut h, _) = seeded();
    h.app.execute("markers.add", serde_json::json!({"time": 2 * TICKS_PER_SECOND, "name": "A"})).unwrap();
    h.app.execute("markers.add", serde_json::json!({"time": 6 * TICKS_PER_SECOND, "name": "B"})).unwrap();
    h.frame(Vec::new());
    let before = sequence_marker_starts(&h.app);
    assert_eq!(before, vec![Tick(2 * TICKS_PER_SECOND), Tick(6 * TICKS_PER_SECOND)], "two sequence markers");
    let two = sequence_marker_id(&h.app, Tick(2 * TICKS_PER_SECOND));

    marker_list_open(&mut h);
    h.click(egui::Id::new(("ff-marker-list-row", two)));
    h.frame(Vec::new());
    h.click(egui::Id::new(("ff-marker-list-del", two)));

    assert_eq!(sequence_marker_starts(&h.app), vec![Tick(6 * TICKS_PER_SECOND)], "only the chosen marker is deleted");
    assert_eq!(h.app.status, "Marker deleted");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_marker_starts(&h.app), before, "deleting a marker from the list is one undo step");
}

// ---- sequence split (video/audio) In/Out -----------------------------------

/// The sequence's four split points, in the ruler's order: video In, video Out,
/// audio In, audio Out.
fn sequence_split(app: &App) -> (Option<Tick>, Option<Tick>, Option<Tick>, Option<Tick>) {
    app.sequence().map(|q| (q.split.video_in, q.split.video_out, q.split.audio_in, q.split.audio_out)).unwrap_or((None, None, None, None))
}

#[test]
fn the_split_chips_set_video_and_audio_marks_and_undo() {
    let (mut h, _) = seeded();
    assert_eq!(sequence_split(&h.app), (None, None, None, None), "the fixture starts with no split marks");
    assert!(h.rect_of(egui::Id::new("ff-sequence-split-handle-video-in")).is_none(), "no split handle is painted without a mark");

    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-sequence-split-video-in"));
    assert_eq!(sequence_split(&h.app).0, Some(Tick(2 * TICKS_PER_SECOND)), "the chip set a video-only In at the playhead");

    h.app.playhead = Tick(6 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-sequence-split-audio-out"));
    assert_eq!(sequence_split(&h.app).3, Some(Tick(6 * TICKS_PER_SECOND)), "the audio Out chip set its mark");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_split(&h.app).3, None, "a split mark is undoable");
    assert_eq!(sequence_split(&h.app).0, Some(Tick(2 * TICKS_PER_SECOND)), "the undo removed only the last split");
}

#[test]
fn dragging_the_split_video_in_handle_moves_only_that_mark_and_one_undo_restores_it() {
    let (mut h, _) = seeded();
    // A video-only range plus an audio-only In, through the engine commands.
    h.app.execute("markers.markSplitVideoIn", serde_json::json!({"time": 2 * TICKS_PER_SECOND})).unwrap();
    h.app.execute("markers.markSplitVideoOut", serde_json::json!({"time": 6 * TICKS_PER_SECOND})).unwrap();
    h.app.execute("markers.markSplitAudioIn", serde_json::json!({"time": TICKS_PER_SECOND})).unwrap();
    h.frame(Vec::new());
    let before = sequence_split(&h.app);

    let body = h.rect_of(egui::Id::new("ff-timeline-body")).expect("the timeline body registers `ff-timeline-body`");
    let handle = h.rect_of(egui::Id::new("ff-sequence-split-handle-video-in")).expect("the video In split handle is laid out");
    let at_two = body.left() + 2.0 * h.app.zoom;
    assert!((handle.center().x - at_two).abs() < 1.5, "the video In handle sits on the 2 s mark");
    let step = egui::vec2(h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + step]);

    let after = sequence_split(&h.app);
    assert_eq!(after.0, Some(Tick(3 * TICKS_PER_SECOND)), "dragging the video In split moved it by one second");
    assert_eq!((after.1, after.2, after.3), (before.1, before.2, before.3), "the other channel and the video Out stayed put");

    h.press(Key::Z, command(false));
    assert_eq!(sequence_split(&h.app), before, "the whole drag is one undo step");
}

#[test]
fn dragging_the_split_audio_out_before_its_in_clamps_at_the_channel_in() {
    let (mut h, _) = seeded();
    h.app.execute("markers.markSplitAudioIn", serde_json::json!({"time": 2 * TICKS_PER_SECOND})).unwrap();
    h.app.execute("markers.markSplitAudioOut", serde_json::json!({"time": 6 * TICKS_PER_SECOND})).unwrap();
    h.frame(Vec::new());

    let handle = h.rect_of(egui::Id::new("ff-sequence-split-handle-audio-out")).expect("the audio Out split handle is laid out");
    let back_five = egui::vec2(-5.0 * h.app.zoom, 0.0);

    h.drag(handle.center(), &[handle.center() + back_five]);

    let split = sequence_split(&h.app);
    assert_eq!((split.2, split.3), (Some(Tick(2 * TICKS_PER_SECOND)), Some(Tick(2 * TICKS_PER_SECOND))), "the audio Out stopped on the audio In");
}

#[test]
fn dragging_the_source_marker_handle_moves_only_that_marker_and_one_undo_restores_it() {
    let (mut h, item) = seeded();
    edit::open_source(&mut h.app, item);
    h.app.execute("markers.add", serde_json::json!({"target": "source", "time": 2 * TICKS_PER_SECOND, "name": "A"})).unwrap();
    h.app.execute("markers.add", serde_json::json!({"target": "source", "time": 6 * TICKS_PER_SECOND, "name": "B"})).unwrap();
    h.frame(Vec::new());
    let before = source_marker_starts(&h.app);
    assert_eq!(before, vec![Tick(2 * TICKS_PER_SECOND), Tick(6 * TICKS_PER_SECOND)], "two source markers");

    let marker_id = h.app.session.project.item(item).and_then(|i| i.as_media()).and_then(|m| m.markers.first()).map(|m| m.id.0).expect("the 2 s marker id");
    let bar = h.rect_of(egui::Id::new("ff-source-range")).expect("the range bar registers `ff-source-range`");
    let handle = h.rect_of(egui::Id::new(("ff-source-marker-handle", marker_id))).expect("the marker has a bar handle");
    let at_two = bar.left() + 0.2 * bar.width();
    assert!((handle.center().x - at_two).abs() < 1.5, "the marker handle sits on the 2 s mark");

    // One second of the 10 s source is a tenth of the bar.
    let step = egui::vec2(bar.width() / 10.0, 0.0);
    h.drag(handle.center(), &[handle.center() + step]);

    let after = source_marker_starts(&h.app);
    assert_eq!(after, vec![Tick(3 * TICKS_PER_SECOND), Tick(6 * TICKS_PER_SECOND)], "only the dragged marker moved, by one second");

    h.press(Key::Z, command(false));
    assert_eq!(source_marker_starts(&h.app), before, "the whole drag is one undo step");
}

#[test]
fn the_source_marker_strip_adds_seeks_and_deletes() {
    let (mut h, item) = seeded();
    edit::open_source(&mut h.app, item);
    h.app.session.execute("source.setPlayhead", serde_json::json!({"frame": 48})).unwrap();
    h.frame(Vec::new());

    h.click(egui::Id::new("ff-source-marker-add"));
    assert_eq!(source_marker_starts(&h.app), vec![Tick(2 * TICKS_PER_SECOND)], "the button added a marker on the playhead");

    // Moving away and clicking the row brings the playhead back to the marker.
    h.app.session.execute("source.setPlayhead", serde_json::json!({"frame": 0})).unwrap();
    h.frame(Vec::new());
    h.click(egui::Id::new(("ff-source-marker", 0usize)));
    assert_eq!(h.app.session.state.source_playhead, Tick(2 * TICKS_PER_SECOND), "the row seeks to its marker");

    h.frame(Vec::new());
    h.click(egui::Id::new(("ff-source-marker-del", 0usize)));
    assert!(source_marker_starts(&h.app).is_empty(), "the row's delete removed the marker");

    h.press(Key::Z, command(false));
    assert_eq!(source_marker_starts(&h.app), vec![Tick(2 * TICKS_PER_SECOND)], "deleting a source marker is undoable");
}

/// The value of one `motion` parameter on a placed clip, or a panic naming it.
fn motion_value(app: &App, clip: filmcraft_project::ClipId, param: &str) -> f64 {
    app.sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effect("motion"))
        .and_then(|effect| effect.param(param))
        .and_then(|param| param.value.as_f64())
        .unwrap_or_else(|| panic!("motion/{param} is set"))
}

#[test]
fn the_color_stack_resets_an_effect_and_one_parameter() {
    let (mut h, _item) = seeded();
    let clip = h
        .app
        .sequence()
        .and_then(|sequence| sequence.video_tracks.first())
        .and_then(|track| track.items.first())
        .map(|item| item.id)
        .expect("the fixture placed a video clip");
    h.app.selection = Some(clip);
    let index = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "scale", "value": 140.0})).expect("set scale");
    h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "rotation", "value": 25.0})).expect("set rotation");

    h.app.color_effect = Some(index);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());

    h.click(egui::Id::new("ff-color-reset-param-rotation"));
    assert_eq!(motion_value(&h.app, clip, "rotation"), 0.0, "the row button resets just that parameter (status {:?})", h.app.status);
    assert_eq!(motion_value(&h.app, clip, "scale"), 140.0, "the other parameter is untouched");
    assert_eq!(h.app.status, "Parameter reset", "the panel names the command that ran");

    h.press(Key::Z, command(false));
    assert_eq!(motion_value(&h.app, clip, "rotation"), 25.0, "one Ctrl+Z restores the parameter");

    // A history jump drops the clip selection (`after_history_change`), so the
    // panel would show its empty state; select the clip again before the row click.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new(format!("ff-color-reset-effect-{index}")));
    assert_eq!(motion_value(&h.app, clip, "scale"), 100.0, "the effect button resets every parameter (status {:?})", h.app.status);
    assert_eq!(motion_value(&h.app, clip, "rotation"), 0.0, "rotation is back to its default too");
    assert_eq!(h.app.status, "Effect reset", "the panel names the command that ran");
}

#[test]
fn the_effects_chain_moves_and_duplicates_an_effect_each_as_one_undo() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Two catalog effects whose `radius` tells them apart, so the order is
    // read from the parameters instead of two identical display names.
    {
        let composition = h.app.compositions.entry(item).or_default();
        for radius in [1.0, 2.0] {
            let mut link = frameforge_bridge::EffectLink { effect: "ec.blur.gaussian".to_string(), enabled: true, params: Default::default() };
            link.params.insert("radius".to_string(), filmcraft_project::keyframe::Param::new(filmcraft_project::keyframe::ParamValue::Float(radius)));
            composition.effects.push(link);
        }
    }
    let radii = |h: &Harness| -> Vec<f64> {
        h.app.compositions.get(&item).map(|c| c.effects.iter().filter_map(|l| l.params.get("radius")?.value.as_f64()).collect()).unwrap_or_default()
    };
    h.app.workspace = crate::app::Workspace::Effects;
    // The workspace lays out from the previous frame, so let it settle.
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(radii(&h), vec![1.0, 2.0], "the fixture chain starts in insertion order");

    // The first entry has nowhere to go up: the click reports that and edits
    // nothing (so it is not an undo step either).
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-fx-up-0"));
    assert_eq!(radii(&h), vec![1.0, 2.0], "Up on the first effect leaves the chain alone");
    assert_eq!(h.app.status, "Effect is already first");

    // Down swaps the selected effect with its neighbour, and the selection
    // follows the entry to its new slot.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-fx-down-0"));
    assert_eq!(radii(&h), vec![2.0, 1.0], "Down moved the first effect below the second (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Effect moved down");
    assert_eq!(h.app.selected_effect, Some(1), "the moved effect stays selected");
    h.press(Key::Z, command(false));
    assert_eq!(radii(&h), vec![1.0, 2.0], "one Ctrl+Z restores the chain order");

    // A history jump drops the clip selection, so select it again before the
    // workspace can show the chain.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());

    // Duplicate inserts a copy directly below its source, carrying its
    // parameters, with the copy selected.
    h.click(egui::Id::new("ff-fx-duplicate-0"));
    assert_eq!(radii(&h), vec![1.0, 1.0, 2.0], "Duplicate copied the first effect into the slot below it (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Effect duplicated");
    assert_eq!(h.app.selected_effect, Some(1), "the copy is selected");
    h.press(Key::Z, command(false));
    assert_eq!(radii(&h), vec![1.0, 2.0], "one Ctrl+Z removes the copy");
}

#[test]
fn the_effects_stopwatch_keys_deletes_and_clears_a_parameter_through_the_frame_loop() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // A real EffectCraft parameter (`blurriness` is Gaussian Blur's own id) with
    // a known static value, so the keys can be read back without touching a
    // slider.
    {
        let composition = h.app.compositions.entry(item).or_default();
        let mut link = frameforge_bridge::EffectLink { effect: "ec.blur.gaussian".to_string(), enabled: true, params: Default::default() };
        link.params.insert("blurriness".to_string(), filmcraft_project::keyframe::Param::new(filmcraft_project::keyframe::ParamValue::Float(2.0)));
        composition.effects.push(link);
    }
    let keys = |h: &Harness| -> Vec<(i64, f64)> {
        h.app
            .compositions
            .get(&item)
            .and_then(|c| c.effects.first())
            .and_then(|l| l.params.get("blurriness"))
            .map(|p| p.keyframes.iter().map(|k| (k.time.0, k.value.as_f64().unwrap())).collect())
            .unwrap_or_default()
    };
    h.app.selected_effect = Some(0);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(keys(&h).is_empty(), "the fixture parameter starts static");

    // The stopwatch keys the parameter at the playhead's media time, one
    // undoable edit per click: 0 s, then 2 s.
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-fx-key-blurriness"));
    let two = Tick(2 * TICKS_PER_SECOND).0;
    assert_eq!(keys(&h), vec![(0, 2.0)], "the stopwatch added the first key at 0 s (status {:?})", h.app.status);

    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-fx-key-blurriness"));
    assert_eq!(keys(&h), vec![(0, 2.0), (two, 2.0)], "a second click at 2 s adds a second key");

    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 2.0)], "one Ctrl+Z removes only the second key");

    // A history jump drops the clip selection, so select it again before the
    // row can be clicked.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());

    // The key chip deletes exactly its own key; the static value returns to
    // the removed key's value when the track is gone.
    h.click(egui::Id::new("ff-fx-key-del-blurriness-0"));
    assert!(keys(&h).is_empty(), "the key chip deleted the 0 s key");
    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 2.0)], "one Ctrl+Z restores the deleted key");

    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());

    // Clear drops the rest of the track in one undoable edit.
    h.click(egui::Id::new("ff-fx-key-clear-blurriness"));
    assert!(keys(&h).is_empty(), "Clear removed every key");
    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 2.0)], "one Ctrl+Z restores the cleared track");
}

#[test]
fn the_color_panel_keys_and_deletes_a_parameter_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let index = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "scale", "value": 150.0})).expect("set scale");
    let keys = |h: &Harness| -> Vec<(i64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effect("motion"))
            .and_then(|effect| effect.param("scale"))
            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.as_f64().unwrap())).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(index);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(keys(&h).is_empty(), "the fixture parameter starts static");

    // The stopwatch keys the parameter at the playhead's media time, one
    // undoable edit per click: 0 s, then 2 s.
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-scale"));
    assert_eq!(keys(&h), vec![(0, 150.0)], "the stopwatch added the first key at 0 s (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Keyframe added");

    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-scale"));
    let two = Tick(2 * TICKS_PER_SECOND).0;
    assert_eq!(keys(&h), vec![(0, 150.0), (two, 150.0)], "a second click at 2 s adds a second key");

    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 150.0)], "one Ctrl+Z removes only the second key");

    // A history jump drops the clip selection, so select it again before the
    // key row can be clicked.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());

    // The key chip deletes exactly its own key; the static value holds the
    // removed key's value when the track is gone.
    h.click(egui::Id::new("ff-color-key-del-scale-0"));
    assert!(keys(&h).is_empty(), "the key chip deleted the 0 s key (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Keyframe removed");
    assert_eq!(motion_value(&h.app, clip, "scale"), 150.0, "the last removed key leaves its value behind");
    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 150.0)], "one Ctrl+Z restores the deleted key");
}

#[test]
fn non_animatable_kinds_offer_no_keyframe_row_and_refuse_a_key() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let effect_index = |h: &Harness, id: &str| -> usize {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == id))
            .unwrap_or_else(|| panic!("the clip carries {id}"))
    };
    let motion = effect_index(&h, "motion");
    let opacity = effect_index(&h, "opacity");

    // The float rows offer the stopwatch ...
    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.rect_of(egui::Id::new("ff-color-key-scale")).is_some(), "an animatable float row has a stopwatch");

    // ... the bool row does not: the engine marks `uniform_scale` as not
    // animatable, so offering a stopwatch would be a control the document
    // refuses.
    assert!(h.rect_of(egui::Id::new("ff-color-key-uniform_scale")).is_none(), "no stopwatch for a non-animatable bool");
    let refused =
        h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "uniform_scale", "value": false, "keyframe": true}));
    assert!(refused.is_err(), "the engine refuses to animate a non-animatable bool: {refused:?}");
    // A static write is still fine.
    h.app
        .execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "uniform_scale", "value": false}))
        .expect("a non-animatable parameter is still editable as a static value");
    let uniform_scale = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effect("motion"))
        .and_then(|effect| effect.param("uniform_scale"))
        .and_then(|param| param.value.as_bool())
        .expect("motion/uniform_scale is set");
    assert!(!uniform_scale, "the static value changed");

    // The choice row behaves the same way.
    h.frame(Vec::new());
    h.app.color_effect = Some(opacity);
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.rect_of(egui::Id::new("ff-color-key-opacity")).is_some(), "the opacity float row has a stopwatch");
    assert!(h.rect_of(egui::Id::new("ff-color-key-blend")).is_none(), "no stopwatch for a non-animatable choice");
    let refused = h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "opacity", "param": "blend", "value": 1, "keyframe": true}));
    assert!(refused.is_err(), "the engine refuses to animate a non-animatable choice: {refused:?}");
}

#[test]
fn the_color_panel_toggles_a_bool_parameter_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    let uniform_scale = |h: &Harness| -> bool {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effect("motion"))
            .and_then(|effect| effect.param("uniform_scale"))
            .and_then(|param| param.value.as_bool())
            .expect("motion/uniform_scale is set")
    };

    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(uniform_scale(&h), "the fixture starts with uniform scale on");

    // The row's toggle writes the opposite value through `effects.setParam`,
    // and a second click is one more undoable edit.
    h.click(egui::Id::new("ff-color-toggle-uniform_scale"));
    assert!(!uniform_scale(&h), "the panel's toggle turned uniform scale off (status {:?})", h.app.status);
    h.click(egui::Id::new("ff-color-toggle-uniform_scale"));
    assert!(uniform_scale(&h), "a second click turns it back on");

    h.press(Key::Z, command(false));
    assert!(!uniform_scale(&h), "one Ctrl+Z restores the first value");
}

#[test]
fn the_color_panel_sets_a_colour_from_hex_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "tint"})).expect("a real video effect applies to the placed clip");
    let tint = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "tint"))
        .expect("the clip now carries tint");
    let black = |h: &Harness| -> Option<[f32; 4]> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(tint))
            .and_then(|effect| effect.param("black"))
            .and_then(|param| param.value.as_color())
    };

    h.app.color_effect = Some(tint);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(black(&h), Some([0.0, 0.0, 0.0, 1.0]), "the fixture starts on opaque black");

    // The colour row offers a hex field and a Set button rather than the
    // "not editable" label.
    let field = egui::Id::new("ff-color-hex-black");
    let set = egui::Id::new("ff-color-hex-set-black");
    assert!(h.rect_of(field).is_some(), "the colour row has a hex field");
    assert!(h.rect_of(set).is_some(), "the colour row has a Set button");

    // Typing a value and committing it is one undoable edit. Each colour row
    // keeps its own draft, so the tint's three colour rows cannot overwrite
    // each other's text between frames.
    h.focus(field);
    assert_eq!(h.context.memory(|memory| memory.focused()), Some(field), "the hex field holds keyboard focus");
    h.retype("ff8000");
    assert_eq!(h.app.color_drafts.text(tint, "black"), Some("ff8000"), "the hex field holds the typed value");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(h.app.color_drafts.text(tint, "black"), Some("#ff8000"), "Set canonicalised the field (status {:?})", h.app.status);
    let written = black(&h).expect("the colour is still set");
    assert!(
        (written[0] - 1.0).abs() < 1e-3 && (written[1] - 0.502).abs() < 1e-2 && written[2].abs() < 1e-3,
        "the hex row wrote #ff8000: {written:?} (status {:?})",
        h.app.status
    );
    h.press(Key::Z, command(false));
    assert_eq!(black(&h), Some([0.0, 0.0, 0.0, 1.0]), "one Ctrl+Z restores the black");

    // A malformed value is refused without touching the document.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.focus(field);
    h.retype("zz");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(black(&h), Some([0.0, 0.0, 0.0, 1.0]), "a malformed value left the colour alone");
    assert!(h.app.status.contains("rrggbb"), "the status names the accepted formats: {:?}", h.app.status);
}

#[test]
fn the_color_panel_keys_a_colour_parameter_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "tint"})).expect("a real video effect applies to the placed clip");
    let tint = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "tint"))
        .expect("the clip now carries tint");
    let keys = |h: &Harness| -> Vec<(i64, [f32; 4])> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(tint))
            .and_then(|effect| effect.param("black"))
            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.as_color().expect("a colour key"))).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(tint);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(keys(&h).is_empty(), "the fixture colour starts static");

    // Colour is animatable in the engine, so the row offers the same
    // stopwatch and key chips as an animatable Float row.
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-black"));
    assert_eq!(keys(&h), vec![(0, [0.0, 0.0, 0.0, 1.0])], "the colour stopwatch keys black at 0 s (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Keyframe added");

    let two = Tick(2 * TICKS_PER_SECOND);
    h.app.playhead = two;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-black"));
    assert_eq!(keys(&h).len(), 2, "a second click at 2 s adds a second key (status {:?})", h.app.status);

    // Set writes at the playhead when the parameter is animated, so the
    // colour typed here lands on the 2 s key and leaves 0 s black.
    let field = egui::Id::new("ff-color-hex-black");
    let set = egui::Id::new("ff-color-hex-set-black");
    h.focus(field);
    h.retype("ff8000");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    let keyed = keys(&h);
    assert_eq!(keyed.len(), 2, "Set changed a key rather than collapsing the track (status {:?})", h.app.status);
    assert_eq!(keyed[0], (0, [0.0, 0.0, 0.0, 1.0]), "the 0 s key kept its black");
    let last = keyed[1].1;
    assert!(
        (last[0] - 1.0).abs() < 1e-3 && (last[1] - 0.502).abs() < 1e-2 && last[2].abs() < 1e-3,
        "the 2 s key holds #ff8000: {last:?} (status {:?})",
        h.app.status
    );

    // The key chip deletes exactly its own colour key, and one Ctrl+Z brings
    // it back.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-del-black-0"));
    assert_eq!(keys(&h).len(), 1, "the key chip deleted the 0 s colour key (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(keys(&h).len(), 2, "one Ctrl+Z restores the deleted colour key");
}

#[test]
fn the_color_panel_sets_and_keys_an_angle_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "mirror"})).expect("a real video effect applies to the placed clip");
    let mirror = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "mirror"))
        .expect("the clip now carries mirror");
    let angle = |h: &Harness| -> Option<f64> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(mirror))
            .and_then(|effect| effect.param("angle"))
            .and_then(|param| param.value.as_f64())
    };
    let keys = |h: &Harness| -> Vec<(i64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(mirror))
            .and_then(|effect| effect.param("angle"))
            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.as_f64().expect("a numeric key"))).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(mirror);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(angle(&h), Some(0.0), "the fixture angle starts at zero");

    // An angle is a plain Float in the engine, edited here in degrees.
    let field = egui::Id::new("ff-color-angle-angle");
    let set = egui::Id::new("ff-color-angle-set-angle");
    assert!(h.rect_of(field).is_some(), "the angle row has a degrees field");
    assert!(h.rect_of(set).is_some(), "the angle row has a Set button");
    h.focus(field);
    h.retype("45");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(angle(&h), Some(45.0), "the angle row wrote 45 degrees (status {:?})", h.app.status);

    // Angle is animatable, so it carries the same stopwatch as a Float row.
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-angle"));
    assert_eq!(keys(&h), vec![(0, 45.0)], "the angle stopwatch keys 45 degrees at 0 s (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert!(keys(&h).is_empty(), "one Ctrl+Z removes the angle key");
    h.press(Key::Z, command(false));
    assert_eq!(angle(&h), Some(0.0), "a second Ctrl+Z restores zero");

    // A malformed value is refused, and the document keeps its angle.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.focus(field);
    h.retype("sideways");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(angle(&h), Some(0.0), "a malformed angle left the document alone");
    assert!(h.app.status.contains("degrees"), "the status says the unit: {:?}", h.app.status);
}

#[test]
fn the_color_panel_chooses_a_choice_option_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let opacity = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "opacity"))
        .expect("the placed clip carries the intrinsic opacity effect");
    let blend = |h: &Harness| -> Option<u32> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(opacity))
            .and_then(|effect| effect.param("blend"))
            .and_then(|param| match &param.value {
                filmcraft_project::keyframe::ParamValue::Choice(index) => Some(*index),
                _ => None,
            })
    };

    h.app.color_effect = Some(opacity);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(blend(&h), Some(0), "the fixture blend mode starts on Normal");

    // The choice is a drop-down with explicit ids: the chip opens it, an
    // option chip picks, and the pick is one undoable engine write. The
    // automatic ids of a salted `ComboBox`'s items cannot be clicked.
    let chip = egui::Id::new("ff-color-choice-blend");
    assert!(h.rect_of(chip).is_some(), "the choice row has a drop-down chip");
    h.click(chip);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-choice-blend-option-3"));
    assert_eq!(blend(&h), Some(3), "the option chip chose Multiply (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(blend(&h), Some(0), "one Ctrl+Z restores Normal");

    // The list is long, so the test also picks a later option rather than
    // only advancing one step.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(chip);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-choice-blend-option-8"));
    assert_eq!(blend(&h), Some(8), "a second pick chose Screen (status {:?})", h.app.status);
}

#[test]
fn the_color_panel_sets_a_float_precisely_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    let scale = |h: &Harness| -> Option<f64> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(motion))
            .and_then(|effect| effect.param("scale"))
            .and_then(|param| param.value.as_f64())
    };

    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(scale(&h), Some(100.0), "the fixture scale starts at 100");

    // A slider cannot name a value a person already has in mind, so the Float
    // row carries a precise number field beside it. The field and Set have
    // explicit ids, so the write is an ordinary click.
    let field = egui::Id::new("ff-color-number-scale");
    let set = egui::Id::new("ff-color-number-set-scale");
    assert!(h.rect_of(field).is_some(), "the float row has a precise number field");
    assert!(h.rect_of(set).is_some(), "the float row has a Set button");
    h.focus(field);
    h.retype("12.5");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(scale(&h), Some(12.5), "the number field wrote 12.5 (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(scale(&h), Some(100.0), "one Ctrl+Z restores 100");

    // A word is not a number, and the document keeps its value.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.focus(field);
    h.retype("wide");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(scale(&h), Some(100.0), "a malformed number left the document alone");
    assert!(h.app.status.contains("number"), "the status names the value: {:?}", h.app.status);
}

#[test]
fn the_color_panel_sets_a_point_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    let position = |h: &Harness| -> Option<(f64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(motion))
            .and_then(|effect| effect.param("position"))
            .and_then(|param| match &param.value {
                filmcraft_project::keyframe::ParamValue::Vec2(v) => Some((v.x, v.y)),
                _ => None,
            })
    };
    // A point coordinate may be NaN ("auto"), and NaN never equals itself.
    let bits = |h: &Harness| position(h).map(|(x, y)| (x.to_bits(), y.to_bits()));

    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // A point is two numbers, so the row carries one field per coordinate and
    // one Set chip: an exact pixel pair, with "auto" shown for a NaN ("auto")
    // coordinate.
    let fx = egui::Id::new("ff-color-point-x-position");
    let fy = egui::Id::new("ff-color-point-y-position");
    let set = egui::Id::new("ff-color-point-set-position");
    assert!(h.rect_of(fx).is_some(), "the point row has an x field");
    assert!(h.rect_of(fy).is_some(), "the point row has a y field");
    assert!(h.rect_of(set).is_some(), "the point row has a Set button");
    let before = bits(&h);
    h.focus(fx);
    h.retype("12");
    h.context.memory_mut(|memory| memory.surrender_focus(fx));
    h.frame(Vec::new());
    h.focus(fy);
    h.retype("-4");
    h.context.memory_mut(|memory| memory.surrender_focus(fy));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(position(&h), Some((12.0, -4.0)), "the point row wrote 12, -4 (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(bits(&h), before, "one Ctrl+Z restores the original point");

    // Both coordinates must be numbers; a word refuses the whole write.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.focus(fx);
    h.retype("12");
    h.context.memory_mut(|memory| memory.surrender_focus(fx));
    h.frame(Vec::new());
    h.focus(fy);
    h.retype("wide");
    h.context.memory_mut(|memory| memory.surrender_focus(fy));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(bits(&h), before, "a malformed coordinate left the document alone");
    assert!(h.app.status.contains("numbers"), "the status names two numbers: {:?}", h.app.status);
}

#[test]
fn the_color_panel_sets_a_text_parameter_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "lumetri"})).expect("a real colour effect applies to the placed clip");
    let lumetri = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "lumetri"))
        .expect("the clip now carries Lumetri Color");
    let lut = |h: &Harness| -> Option<String> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(lumetri))
            .and_then(|effect| effect.param("input_lut"))
            .and_then(|param| match &param.value {
                filmcraft_project::keyframe::ParamValue::Text(text) => Some(text.clone()),
                _ => None,
            })
    };

    h.app.color_effect = Some(lumetri);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(lut(&h), Some(String::new()), "the fixture LUT starts empty");

    // A text parameter is a field and a Set chip, writing exactly what the
    // field holds (including nothing, which clears it).
    let field = egui::Id::new("ff-color-text-input_lut");
    let set = egui::Id::new("ff-color-text-set-input_lut");
    assert!(h.rect_of(field).is_some(), "the text row has a field");
    assert!(h.rect_of(set).is_some(), "the text row has a Set button");
    h.focus(field);
    h.retype("looks/teal.cube");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(lut(&h), Some("looks/teal.cube".to_string()), "the text field wrote the LUT path (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(lut(&h), Some(String::new()), "one Ctrl+Z restores the empty LUT");
}

#[test]
fn the_color_panel_sets_a_wheel_offset_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "lumetri"})).expect("a real colour effect applies to the placed clip");
    let lumetri = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "lumetri"))
        .expect("the clip now carries Lumetri Color");
    let wheel = |h: &Harness| -> Option<(f64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(lumetri))
            .and_then(|effect| effect.param("wheel_shadows"))
            .and_then(|param| match &param.value {
                filmcraft_project::keyframe::ParamValue::Vec2(v) => Some((v.x, v.y)),
                _ => None,
            })
    };

    h.app.color_effect = Some(lumetri);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(wheel(&h), Some((0.0, 0.0)), "the fixture shadow wheel starts neutral");

    // A wheel offset is an x/y pair in -1..1; the row names exactly what the
    // engine stores, one field per offset and one Set chip.
    let fx = egui::Id::new("ff-color-wheel-x-wheel_shadows");
    let fy = egui::Id::new("ff-color-wheel-y-wheel_shadows");
    let set = egui::Id::new("ff-color-wheel-set-wheel_shadows");
    assert!(h.rect_of(fx).is_some(), "the wheel row has an x field");
    assert!(h.rect_of(fy).is_some(), "the wheel row has a y field");
    assert!(h.rect_of(set).is_some(), "the wheel row has a Set button");
    // Lumetri has dozens of rows and the wheels sit below the fold, so scroll
    // the list to this row the way a person does: the pointer stays on the
    // first row's reset chip, which marks the top of the list.
    let anchor = egui::Id::new("ff-color-reset-param-basic_on");
    h.scroll_into_view(set, anchor);
    h.focus(fx);
    h.retype("0.5");
    h.context.memory_mut(|memory| memory.surrender_focus(fx));
    h.frame(Vec::new());
    h.focus(fy);
    h.retype("-0.25");
    h.context.memory_mut(|memory| memory.surrender_focus(fy));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(wheel(&h), Some((0.5, -0.25)), "the wheel row wrote 0.5, -0.25 (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(wheel(&h), Some((0.0, 0.0)), "one Ctrl+Z restores neutral");

    // A word is not an offset, and the document keeps its value.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    // The undo cleared the selection, so the panel came back from the top.
    h.scroll_into_view(set, anchor);
    h.focus(fx);
    h.retype("0.5");
    h.context.memory_mut(|memory| memory.surrender_focus(fx));
    h.frame(Vec::new());
    h.focus(fy);
    h.retype("warm");
    h.context.memory_mut(|memory| memory.surrender_focus(fy));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(wheel(&h), Some((0.0, 0.0)), "a malformed offset left the document alone");
    assert!(h.app.status.contains("numbers"), "the status names two numbers: {:?}", h.app.status);
}

#[test]
fn the_color_panel_sets_a_curve_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "lumetri"})).expect("a real colour effect applies to the placed clip");
    let lumetri = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "lumetri"))
        .expect("the clip now carries Lumetri Color");
    let curve = |h: &Harness| -> Option<Vec<(f32, f32)>> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(lumetri))
            .and_then(|effect| effect.param("curve_luma"))
            .and_then(|param| match &param.value {
                filmcraft_project::keyframe::ParamValue::Curve(points) => Some(points.iter().map(|point| (point[0], point[1])).collect()),
                _ => None,
            })
    };

    h.app.color_effect = Some(lumetri);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(curve(&h), Some(vec![(0.0, 0.0), (1.0, 1.0)]), "the fixture luma curve is the identity");

    // A curve is a list of x,y control points; the row names them in one
    // field as x,y pairs separated by spaces.
    let field = egui::Id::new("ff-color-curve-curve_luma");
    let set = egui::Id::new("ff-color-curve-set-curve_luma");
    assert!(h.rect_of(field).is_some(), "the curve row has a field");
    assert!(h.rect_of(set).is_some(), "the curve row has a Set button");
    // The curves are below the fold of Lumetri's long list, so scroll to the
    // row from the first row's reset chip, as a person would.
    let anchor = egui::Id::new("ff-color-reset-param-basic_on");
    h.scroll_into_view(set, anchor);
    h.focus(field);
    h.retype("0,0 0.5,0.25 1,1");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(curve(&h), Some(vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]), "the curve field wrote three points (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(curve(&h), Some(vec![(0.0, 0.0), (1.0, 1.0)]), "one Ctrl+Z restores the identity curve");

    // Points must run from 0 to 1 with increasing x; anything else is refused.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.scroll_into_view(set, anchor);
    h.focus(field);
    h.retype("0,0 1,1 0.5,0.25");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(curve(&h), Some(vec![(0.0, 0.0), (1.0, 1.0)]), "a descending curve left the document alone");
    assert!(h.app.status.contains("curve"), "the status names the curve spelling: {:?}", h.app.status);

    // An empty field clears the curve, which is the project's default state
    // (the hue curves start there).
    h.focus(field);
    h.press(Key::A, command(false));
    h.press(Key::Backspace, Modifiers::NONE);
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(curve(&h), Some(Vec::new()), "an empty field cleared the curve (status {:?})", h.app.status);
}

#[test]
fn the_color_panel_keys_a_point_and_a_wheel_through_the_frame_loop() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    h.app
        .execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "position", "value": [12.0, -4.0]}))
        .expect("set the point");
    let keys = |h: &Harness, effect: usize, param: &str| -> Vec<(i64, (f64, f64))> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(effect))
            .and_then(|effect| effect.param(param))
            .map(|param| param.keyframes.iter().filter_map(|key| key.value.as_vec2().map(|v| (key.time.0, (v.x, v.y)))).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // A point is animatable in the project crate, so its row carries the same
    // stopwatch and key chips as a Float row.
    let stopwatch = egui::Id::new("ff-color-key-position");
    assert!(h.rect_of(stopwatch).is_some(), "the point row has a stopwatch");
    h.click(stopwatch);
    assert_eq!(keys(&h, motion, "position"), vec![(0, (12.0, -4.0))], "the stopwatch keyed the point at 0 s (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Keyframe added");

    let two = Tick(2 * TICKS_PER_SECOND);
    h.app.playhead = two;
    h.frame(Vec::new());
    h.click(stopwatch);
    assert_eq!(keys(&h, motion, "position").len(), 2, "a second click at 2 s adds a second key (status {:?})", h.app.status);

    // Set writes at the playhead when the parameter is animated, so the pair
    // typed here lands on the 2 s key and leaves 0 s alone.
    let fx = egui::Id::new("ff-color-point-x-position");
    let fy = egui::Id::new("ff-color-point-y-position");
    let set = egui::Id::new("ff-color-point-set-position");
    h.focus(fx);
    h.retype("20");
    h.context.memory_mut(|memory| memory.surrender_focus(fx));
    h.frame(Vec::new());
    h.focus(fy);
    h.retype("6");
    h.context.memory_mut(|memory| memory.surrender_focus(fy));
    h.frame(Vec::new());
    h.click(set);
    let keyed = keys(&h, motion, "position");
    assert_eq!(keyed.len(), 2, "Set changed a key rather than collapsing the track (status {:?})", h.app.status);
    assert_eq!(keyed[0], (0, (12.0, -4.0)), "the 0 s key kept its point");
    assert_eq!(keyed[1], (two.0, (20.0, 6.0)), "the 2 s key holds 20, 6");

    // The chip deletes exactly its own key, and one Ctrl+Z brings it back.
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-del-position-0"));
    assert_eq!(keys(&h, motion, "position").len(), 1, "the key chip deleted the 0 s point key (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(keys(&h, motion, "position").len(), 2, "one Ctrl+Z restores the deleted point key");

    // A wheel offset is a Vec2 too, and animatable, so it keys the same way.
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "lumetri"})).expect("a real colour effect applies to the placed clip");
    let lumetri = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "lumetri"))
        .expect("the clip now carries Lumetri Color");
    h.app
        .execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "lumetri", "param": "wheel_shadows", "value": [0.5, -0.25]}))
        .expect("set the wheel offset");
    h.app.color_effect = Some(lumetri);
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let wheel_key = egui::Id::new("ff-color-key-wheel_shadows");
    let anchor = egui::Id::new("ff-color-reset-param-basic_on");
    assert!(h.rect_of(wheel_key).is_some(), "the wheel row has a stopwatch");
    // The wheels sit below the fold of Lumetri's long list.
    h.scroll_into_view(wheel_key, anchor);
    h.click(wheel_key);
    assert_eq!(keys(&h, lumetri, "wheel_shadows"), vec![(0, (0.5, -0.25))], "the stopwatch keyed the wheel offset (status {:?})", h.app.status);

    let wheel_chip = egui::Id::new("ff-color-key-del-wheel_shadows-0");
    h.scroll_into_view(wheel_chip, anchor);
    h.click(wheel_chip);
    assert!(keys(&h, lumetri, "wheel_shadows").is_empty(), "the chip deleted the wheel key (status {:?})", h.app.status);
}

#[test]
fn the_color_panel_shows_the_animated_value_at_the_playhead() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    let keys = |h: &Harness| -> Vec<(i64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(motion))
            .and_then(|effect| effect.param("scale"))
            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.as_f64().unwrap_or_default())).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // Key the static 100 at 0 s and a 150 at 2 s, so the value between them is
    // a 125 at 1 s.
    let stopwatch = egui::Id::new("ff-color-key-scale");
    h.click(stopwatch);
    let two = Tick(2 * TICKS_PER_SECOND);
    h.app.playhead = two;
    h.frame(Vec::new());
    h.click(stopwatch);
    let field = egui::Id::new("ff-color-number-scale");
    let set = egui::Id::new("ff-color-number-set-scale");
    h.focus(field);
    h.retype("150");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(keys(&h), vec![(0, 100.0), (two.0, 150.0)], "the fixture keys 100 at 0 s and 150 at 2 s (status {:?})", h.app.status);

    // At 1 s the row must show the interpolated value, not the static 100 it
    // started from: Set without typing writes what the field displays.
    h.app.playhead = Tick(TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(
        keys(&h),
        vec![(0, 100.0), (Tick(TICKS_PER_SECOND).0, 125.0), (two.0, 150.0)],
        "the row showed the interpolated 125 at 1 s, not the static 100 (status {:?})",
        h.app.status
    );
}

#[test]
fn dragging_the_color_panel_slider_is_one_undo_step() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let motion = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "scale", "value": 50.0})).expect("set scale");
    let scale = |h: &Harness| -> f64 {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(motion))
            .and_then(|effect| effect.param("scale"))
            .and_then(|param| param.value.as_f64())
            .unwrap_or_default()
    };
    h.app.color_effect = Some(motion);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(scale(&h), 50.0, "the fixture scale is 50");

    // The slider track follows the row's reset chip and is 120 points wide
    // (`ui::style`). A drag presses inside the track, moves to its far end and
    // releases - three frames, each of which egui reports as a change.
    let reset = h.rect_of(egui::Id::new("ff-color-reset-param-scale")).expect("the reset chip is laid out");
    let y = reset.center().y;
    h.drag(Pos2::new(reset.right() + 16.0, y), &[Pos2::new(reset.right() + 6.0 + 112.0, y)]);
    let dragged = scale(&h);
    assert!((dragged - 50.0).abs() > 10.0, "the slider drag changed scale: {dragged}");

    // One drag is one change a person would undo once.
    h.press(Key::Z, command(false));
    assert_eq!(scale(&h), 50.0, "one Ctrl+Z restores the pre-drag value, not one drag frame (dragged to {dragged})");
}

#[test]
fn typing_a_mask_path_edits_the_mask() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let path = |h: &mut Harness| -> Vec<(f64, f64)> {
        h.app
            .execute("masks.list", serde_json::json!({"clip": clip.0}))
            .ok()
            .and_then(|listed| listed["masks"].as_array().cloned())
            .and_then(|masks| masks.into_iter().find(|m| m["effect"].as_u64() == Some(effect as u64) && m["mask"].as_u64() == Some(mask as u64)))
            .and_then(|m| m["path"]["vertices"].as_array().cloned())
            .map(|vertices| vertices.iter().map(|v| (v["p"][0].as_f64().unwrap_or_default(), v["p"][1].as_f64().unwrap_or_default())).collect())
            .unwrap_or_default()
    };
    let rectangle = path(&mut h);
    assert_eq!(rectangle.len(), 4, "the rectangle mask has four vertices");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-mask-path");
    let set = egui::Id::new("ff-mask-path-set");
    assert!(h.rect_of(field).is_some(), "the mask path has a field");

    h.focus(field);
    h.retype("100,100 400,100 400,300 100,300");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(path(&mut h), vec![(100.0, 100.0), (400.0, 100.0), (400.0, 300.0), (100.0, 300.0)], "Set wrote the typed mask path (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(path(&mut h), rectangle, "one Ctrl+Z restores the rectangle path");

    // A single point cannot close a mask, so it is refused unchanged and the
    // status names the spelling.
    h.focus(field);
    h.retype("10,20");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(path(&mut h), rectangle, "a one-point path is refused unchanged");
    assert!(h.app.status.contains("x,y"), "the status names the x,y spelling (status {:?})", h.app.status);
}

#[test]
fn retyping_a_mask_path_keeps_the_curve() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "ellipse", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("an ellipse mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let vertices = |h: &mut Harness| -> Vec<serde_json::Value> {
        h.app
            .execute("masks.list", serde_json::json!({"clip": clip.0}))
            .ok()
            .and_then(|listed| listed["masks"].as_array().cloned())
            .and_then(|masks| masks.into_iter().find(|m| m["effect"].as_u64() == Some(effect as u64) && m["mask"].as_u64() == Some(mask as u64)))
            .and_then(|m| m["path"]["vertices"].as_array().cloned())
            .unwrap_or_default()
    };
    let points = |h: &mut Harness| -> Vec<(f64, f64)> {
        vertices(h).iter().map(|v| (v["p"][0].as_f64().unwrap_or_default(), v["p"][1].as_f64().unwrap_or_default())).collect()
    };
    let tangents = |h: &mut Harness| -> Vec<((f64, f64), (f64, f64))> {
        vertices(h)
            .iter()
            .map(|v| {
                let t = |key: &str| (v[key][0].as_f64().unwrap_or_default(), v[key][1].as_f64().unwrap_or_default());
                (t("in"), t("out"))
            })
            .collect()
    };
    let ellipse = tangents(&mut h);
    assert!(ellipse.iter().any(|(incoming, outgoing)| *incoming != (0.0, 0.0) || *outgoing != (0.0, 0.0)), "the ellipse has curve tangents");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-mask-path");
    let set = egui::Id::new("ff-mask-path-set");
    h.focus(field);
    h.retype("500,200 800,360 500,520 200,360");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(set);
    assert_eq!(points(&mut h), vec![(500.0, 200.0), (800.0, 360.0), (500.0, 520.0), (200.0, 360.0)], "Set moved the four vertices (status {:?})", h.app.status);
    assert_eq!(tangents(&mut h), ellipse, "the same vertex count keeps the ellipse's curve");

    h.press(Key::Z, command(false));
    assert_eq!(tangents(&mut h), ellipse, "one Ctrl+Z restores the ellipse");
}

#[test]
fn the_color_panel_clears_a_parameter_track_in_one_undo() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    let index = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "motion"))
        .expect("the placed clip carries the intrinsic motion effect");
    h.app.execute("effects.setParam", serde_json::json!({"clip": clip.0, "effect": "motion", "param": "scale", "value": 150.0})).expect("set scale");
    let keys = |h: &Harness| -> Vec<(i64, f64)> {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effect("motion"))
            .and_then(|effect| effect.param("scale"))
            .map(|param| param.keyframes.iter().map(|key| (key.time.0, key.value.as_f64().unwrap())).collect())
            .unwrap_or_default()
    };

    h.app.color_effect = Some(index);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let clear = egui::Id::new("ff-color-key-clear-scale");
    assert!(h.rect_of(clear).is_none(), "a static row has nothing to clear");

    // Key the row at 0 s and 2 s, so there is a track to clear.
    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-scale"));
    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-color-key-scale"));
    let two = Tick(2 * TICKS_PER_SECOND).0;
    assert_eq!(keys(&h), vec![(0, 150.0), (two, 150.0)], "the stopwatch keyed twice (status {:?})", h.app.status);

    h.frame(Vec::new());
    assert!(h.rect_of(clear).is_some(), "an animated row offers Clear");
    h.click(clear);
    assert!(keys(&h).is_empty(), "Clear removed every key (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Keys cleared");
    assert_eq!(motion_value(&h.app, clip, "scale"), 150.0, "the cleared track holds the value at the playhead");

    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, 150.0), (two, 150.0)], "one Ctrl+Z restores the whole track");
}

#[test]
fn moving_a_mask_by_a_delta_moves_every_vertex() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let points = |h: &mut Harness| -> Vec<(f64, f64)> {
        h.app
            .execute("masks.list", serde_json::json!({"clip": clip.0}))
            .ok()
            .and_then(|listed| listed["masks"].as_array().cloned())
            .and_then(|masks| masks.into_iter().find(|m| m["effect"].as_u64() == Some(effect as u64) && m["mask"].as_u64() == Some(mask as u64)))
            .and_then(|m| m["path"]["vertices"].as_array().cloned())
            .map(|vertices| vertices.iter().map(|v| (v["p"][0].as_f64().unwrap_or_default(), v["p"][1].as_f64().unwrap_or_default())).collect())
            .unwrap_or_default()
    };
    let rectangle = points(&mut h);
    assert_eq!(rectangle.len(), 4, "the rectangle mask has four vertices");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-mask-move");
    let apply = egui::Id::new("ff-mask-move-apply");
    assert!(h.rect_of(field).is_some(), "the mask has a move field");

    h.focus(field);
    h.retype("50,-20");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(apply);
    let moved: Vec<(f64, f64)> = rectangle.iter().map(|(x, y)| (x + 50.0, y - 20.0)).collect();
    assert_eq!(points(&mut h), moved, "Move shifted every vertex by 50,-20 (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(points(&mut h), rectangle, "one Ctrl+Z restores the rectangle");

    // A word cannot be a delta, so it is refused unchanged and the status
    // names the spelling.
    h.frame(Vec::new());
    h.focus(field);
    h.retype("wide");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(apply);
    assert_eq!(points(&mut h), rectangle, "a word is refused unchanged");
    assert!(h.app.status.contains("dx,dy"), "the status names the dx,dy spelling (status {:?})", h.app.status);
}

#[test]
fn deleting_a_mask_vertex_from_the_inspector_is_one_undo() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let rectangle = mask_points(&mut h, clip, effect, mask);
    assert_eq!(rectangle.len(), 4, "the rectangle mask has four vertices");
    let mut triangle = rectangle.clone();
    triangle.remove(1);

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-mask-vertex");
    let delete = egui::Id::new("ff-mask-vertex-delete");
    assert!(h.rect_of(field).is_some(), "the mask has a vertex field");

    h.focus(field);
    h.retype("1");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(delete);
    assert_eq!(mask_points(&mut h, clip, effect, mask), triangle, "vertex 1 is gone (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Vertex deleted", "the status names the edit");

    h.press(Key::Z, command(false));
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "one Ctrl+Z restores the rectangle");

    // A number past the end is refused unchanged: the engine ignores an
    // out-of-range index, so the panel checks the count first.
    h.frame(Vec::new());
    h.focus(field);
    h.retype("9");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(delete);
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "an out-of-range vertex is refused unchanged");
    assert!(h.app.status.contains("0 to 3"), "the status names the valid range (status {:?})", h.app.status);
}

#[test]
fn adding_a_mask_vertex_from_the_inspector_is_one_undo() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let rectangle = mask_points(&mut h, clip, effect, mask);
    assert_eq!(rectangle.len(), 4, "the rectangle mask has four vertices");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let after = egui::Id::new("ff-mask-vertex");
    let at = egui::Id::new("ff-mask-vertex-at");
    let add = egui::Id::new("ff-mask-vertex-add");
    assert!(h.rect_of(at).is_some(), "the mask has a point field for adding");

    h.focus(after);
    h.retype("1");
    h.context.memory_mut(|memory| memory.surrender_focus(after));
    h.frame(Vec::new());
    h.focus(at);
    h.retype("700,360");
    h.context.memory_mut(|memory| memory.surrender_focus(at));
    h.frame(Vec::new());
    h.click(add);
    let grown = mask_points(&mut h, clip, effect, mask);
    assert_eq!(grown.len(), 5, "the new vertex joins the path (status {:?})", h.app.status);
    assert_eq!(grown[2], (700.0, 360.0), "the new point follows vertex 1");
    assert_eq!(h.app.status, "Vertex added", "the status names the edit");

    h.press(Key::Z, command(false));
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "one Ctrl+Z restores the rectangle");

    // A word cannot be a point, so it is refused unchanged and the status
    // names the spelling.
    h.frame(Vec::new());
    h.focus(at);
    h.retype("wide");
    h.context.memory_mut(|memory| memory.surrender_focus(at));
    h.frame(Vec::new());
    h.click(add);
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "a word is refused unchanged");
    assert!(h.app.status.contains("x,y"), "the status names the x,y spelling (status {:?})", h.app.status);
}

#[test]
fn converting_a_mask_vertex_toggles_between_corner_and_smooth() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let handles = |h: &mut Harness| -> Vec<((f64, f64), (f64, f64))> {
        mask_vertices(h, clip, effect, mask)
            .iter()
            .map(|v| {
                let t = |key: &str| (v[key][0].as_f64().unwrap_or_default(), v[key][1].as_f64().unwrap_or_default());
                (t("in"), t("out"))
            })
            .collect()
    };
    let corners = |h: &mut Harness| handles(h).iter().all(|t| *t == ((0.0, 0.0), (0.0, 0.0)));
    assert!(corners(&mut h), "a rectangle's vertices start as corners");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-mask-vertex");
    let convert = egui::Id::new("ff-mask-vertex-convert");
    assert!(h.rect_of(convert).is_some(), "the mask has a convert chip");

    h.focus(field);
    h.retype("0");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(convert);
    let smooth = handles(&mut h);
    assert!(smooth[0].0 != (0.0, 0.0) || smooth[0].1 != (0.0, 0.0), "vertex 0 gains handles (status {:?})", h.app.status);
    assert_eq!(smooth[1], ((0.0, 0.0), (0.0, 0.0)), "the other vertices stay corners");
    assert_eq!(h.app.status, "Vertex converted", "the status names the edit");

    // The same chip toggles back, and each toggle is its own undo step.
    h.click(convert);
    assert!(corners(&mut h), "a second click makes it a corner again");
    h.press(Key::Z, command(false));
    let back = handles(&mut h);
    assert!(back[0].0 != (0.0, 0.0) || back[0].1 != (0.0, 0.0), "one Ctrl+Z restores the smooth vertex");
    h.press(Key::Z, command(false));
    assert!(corners(&mut h), "a second Ctrl+Z restores the corner");

    // A number past the end is refused unchanged, like Delete and Add.
    h.frame(Vec::new());
    h.focus(field);
    h.retype("9");
    h.context.memory_mut(|memory| memory.surrender_focus(field));
    h.frame(Vec::new());
    h.click(convert);
    assert!(corners(&mut h), "an out-of-range vertex is refused unchanged");
    assert!(h.app.status.contains("0 to 3"), "the status names the valid range (status {:?})", h.app.status);
}

#[test]
fn dragging_a_mask_vertex_on_the_monitor_is_one_undo_per_gesture() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let rectangle = mask_points(&mut h, clip, effect, mask);

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let handle = egui::Id::new("ff-mask-handle-0");
    let from = h.rect_of(handle).expect("the mask draws a first vertex handle").center();
    let path = [from + egui::vec2(20.0, 10.0), from + egui::vec2(40.0, 20.0)];
    h.drag(from, &path);
    let moved = mask_points(&mut h, clip, effect, mask);
    assert_eq!(moved.len(), 4, "the drag keeps the four vertices");
    assert!(moved[0].0 > rectangle[0].0, "the dragged vertex follows the pointer right (status {:?})", h.app.status);
    assert!(moved[0].1 > rectangle[0].1, "the dragged vertex follows the pointer down");
    assert_eq!(moved[1..], rectangle[1..], "the other vertices stay put");
    assert_eq!(h.app.status, "Vertex moved", "the status names the edit");

    // A second drag of the same handle, without an undo in between, is a new
    // gesture: the first Ctrl+Z returns to the first drag's result, not the
    // rectangle, so the two gestures are separate undo steps.
    h.frame(Vec::new());
    let from = h.rect_of(handle).expect("the handle is still there").center();
    h.drag(from, &[from + egui::vec2(-30.0, 0.0)]);
    let again = mask_points(&mut h, clip, effect, mask);
    assert_ne!(again, rectangle, "the second drag moves the vertex again");
    assert_ne!(again, moved, "the second drag changes the first drag's position");
    h.press(Key::Z, command(false));
    assert_eq!(mask_points(&mut h, clip, effect, mask), moved, "the first undo returns to the first drag");
    h.press(Key::Z, command(false));
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "the second undo returns to the rectangle");
}

#[test]
fn dragging_a_mask_tangent_handle_moves_the_curve_and_undoes() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    h.app
        .execute("masks.toggleVertexSmooth", serde_json::json!({"clip": clip.0, "effect": effect, "mask": mask, "vertex": 0}))
        .expect("vertex 0 becomes smooth");
    let before = mask_vertices(&mut h, clip, effect, mask);
    let point = json_pair(&before[0]["p"]);
    assert_ne!(json_pair(&before[0]["in"]), (0.0, 0.0), "the smooth vertex has tangents");

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let tangent = egui::Id::new("ff-mask-tangent-0-in");
    let from = h.rect_of(tangent).expect("a smooth vertex draws its in tangent").center();
    h.drag(from, &[from + egui::vec2(0.0, -24.0)]);
    let after = mask_vertices(&mut h, clip, effect, mask);
    assert_eq!(json_pair(&after[0]["p"]), point, "the point stays put");
    let t_in = json_pair(&after[0]["in"]);
    assert_ne!(t_in, json_pair(&before[0]["in"]), "the in tangent follows the pointer (status {:?})", h.app.status);
    assert_eq!(json_pair(&after[0]["out"]), (-t_in.0, -t_in.1), "the opposite tangent mirrors it");
    assert_eq!(after[1..], before[1..], "the other vertices keep their handles");
    assert_eq!(h.app.status, "Tangent moved", "the status names the edit");

    h.press(Key::Z, command(false));
    assert_eq!(mask_vertices(&mut h, clip, effect, mask), before, "one Ctrl+Z restores both tangents");
}

#[test]
fn rounding_a_mask_corner_fillets_the_rectangle_and_undoes() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("a video effect carries the mask");
    let added = h
        .app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [640.0, 360.0], "size": [400.0, 300.0]}))
        .expect("a rectangle mask is created");
    let effect = added["effect"].as_u64().expect("the mask names its effect") as usize;
    let mask = added["mask"].as_u64().expect("the mask names its index") as usize;
    let rectangle = mask_points(&mut h, clip, effect, mask);

    h.app.workspace = crate::app::Workspace::Masking;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let radius = egui::Id::new("ff-mask-corner-radius");
    let round = egui::Id::new("ff-mask-round");
    assert!(h.rect_of(radius).is_some(), "the mask has a corner radius field");

    h.focus(radius);
    h.retype("24");
    h.context.memory_mut(|memory| memory.surrender_focus(radius));
    h.frame(Vec::new());
    h.click(round);
    let rounded = mask_points(&mut h, clip, effect, mask);
    assert_eq!(rounded.len(), 8, "each of the four corners becomes two fillet points (status {:?})", h.app.status);
    assert_eq!(h.app.status, "4 corners rounded", "the status counts the fillets");
    assert!(!rounded.contains(&rectangle[0]), "the sharp corner is gone");

    h.press(Key::Z, command(false));
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "one Ctrl+Z restores the rectangle");

    // Zero is not a radius, so it is refused here and the path stays put.
    h.frame(Vec::new());
    h.focus(radius);
    h.retype("0");
    h.context.memory_mut(|memory| memory.surrender_focus(radius));
    h.frame(Vec::new());
    h.click(round);
    assert_eq!(mask_points(&mut h, clip, effect, mask), rectangle, "a zero radius is refused unchanged");
    assert!(h.app.status.contains("above zero"), "the status names the radius rule (status {:?})", h.app.status);
}

#[test]
fn picking_a_key_colour_from_the_monitor_sets_the_parameter_and_undoes() {
    let (mut h, _item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "ultra_key"})).expect("Ultra Key is applied");
    let effect = h
        .app
        .sequence()
        .and_then(|sequence| sequence.find_item(clip))
        .and_then(|(_, item)| item.effects.iter().position(|effect| effect.effect == "ultra_key"))
        .expect("the clip carries Ultra Key");
    h.app.color_effect = Some(effect);
    h.app.workspace = crate::app::Workspace::Color;
    h.frame(Vec::new());
    h.frame(Vec::new());

    // The key colour as the document holds it, spelled the way the row shows it.
    let key_colour = |h: &Harness| -> String {
        h.app
            .sequence()
            .and_then(|sequence| sequence.find_item(clip))
            .and_then(|(_, item)| item.effects.get(effect))
            .and_then(|effect| effect.param("key_color"))
            .and_then(|param| param.value.as_color())
            .map(filmcraft_color::to_hex)
            .unwrap_or_default()
    };
    let before = key_colour(&h);
    assert_eq!(before, "#00cc33", "Ultra Key starts on its default green");

    let pick = egui::Id::new("ff-color-pick-key_color");
    assert!(h.rect_of(pick).is_some(), "the key colour row has a pick chip");
    h.click(pick);
    assert!(h.app.status.contains("picture"), "the status asks for a picture click (status {:?})", h.app.status);

    // The armed overlay appears on the next frame, over the letterboxed picture.
    h.frame(Vec::new());
    let target = egui::Id::new("ff-color-pick-monitor");
    let rect = h.rect_of(target).expect("the armed picture is clickable");

    // The expected colour is the pixel under the click, taken from an
    // independent render of the same frame with the monitor's options.
    let seq = h.app.sequence_id().expect("a sequence");
    let playhead = h.app.playhead;
    let rendered = h
        .app
        .with_sources(|project, sources| {
            filmcraft_render::render_sequence(project, seq, playhead, filmcraft_render::RenderOptions { captions: true, ..Default::default() }, sources)
        })
        .expect("the frame renders");
    let image = crate::pixels::to_color_image(&rendered);
    let [width, height] = image.size;
    let centre = rect.center();
    let fx = ((centre.x - rect.min.x) / rect.width()).clamp(0.0, 0.999_999);
    let fy = ((centre.y - rect.min.y) / rect.height()).clamp(0.0, 0.999_999);
    let pixel = image.pixels[(fy * height as f32) as usize * width + (fx * width as f32) as usize];
    let [r, g, b, a] = pixel.to_srgba_unmultiplied();
    let expected = filmcraft_color::to_hex([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, a as f32 / 255.0]);
    assert_ne!(expected, before, "the clicked pixel differs from the default green");

    h.click(target);
    assert_eq!(key_colour(&h), expected, "the pick writes the pixel under the pointer (status {:?})", h.app.status);
    assert!(h.app.status.contains("Picked"), "the status names the picked colour (status {:?})", h.app.status);

    // A disarmed eyedropper writes nothing: clicking the same point again
    // leaves the picked colour alone even though the picture re-rendered with
    // the new key. (egui's `read_response` also still reports the previous
    // frame's widget, so the overlay is checked after this click's frames.)
    h.click_at(rect.center());
    assert_eq!(key_colour(&h), expected, "a disarmed eyedropper writes nothing");
    assert!(h.rect_of(target).is_none(), "one click disarms the eyedropper");

    h.press(Key::Z, command(false));
    assert_eq!(key_colour(&h), before, "one Ctrl+Z restores the default key colour");
}

#[test]
fn the_monitor_shows_the_frames_alpha_as_a_matte() {
    let (mut h, _) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.execute("effects.apply", serde_json::json!({"clips": [clip.0], "effect": "opacity"})).expect("the opacity effect is applied");
    h.app
        .execute("masks.add", serde_json::json!({"clip": clip.0, "shape": "rectangle", "center": [320.0, 360.0], "size": [400.0, 600.0]}))
        .expect("a rectangle mask cuts the left side out");
    h.frame(Vec::new());
    h.frame(Vec::new());

    let chip = egui::Id::new("ff-monitor-alpha");
    assert!(h.rect_of(chip).is_some(), "the monitor has an alpha chip");

    let picture = h.app.monitor.as_ref().expect("the Program monitor rendered a frame").image.clone();
    let [width, height] = picture.size;
    let outside = picture.pixels[(height / 2) * width + 10];
    let inside = picture.pixels[(height / 2) * width + 320];
    assert_eq!(outside.to_srgba_unmultiplied()[3], 0, "the mask cuts the picture's alpha outside it");
    assert_eq!(inside.to_srgba_unmultiplied()[3], 255, "the picture stays opaque inside the mask");

    h.click(chip);
    h.frame(Vec::new());
    h.frame(Vec::new());

    let matte = h.app.monitor.as_ref().expect("the monitor rendered a frame").image.clone();
    assert_eq!(matte.pixels[(height / 2) * width + 10], egui::Color32::from_rgb(0, 0, 0), "the masked-out pixel is black");
    assert_eq!(matte.pixels[(height / 2) * width + 320], egui::Color32::from_rgb(255, 255, 255), "the covered pixel is white");

    h.click(chip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    let restored = h.app.monitor.as_ref().expect("the monitor rendered a frame").image.clone();
    assert_eq!(restored.pixels[(height / 2) * width + 10].to_srgba_unmultiplied()[3], 0, "the picture comes back after the matte");
}

#[test]
fn the_effects_panel_edits_a_text_parameter() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Lumetri Color's Input LUT File is a real EffectCraft text parameter
    // (`basicCorrection/inputLutFile`), near the top of the parameter list.
    {
        let composition = h.app.compositions.entry(item).or_default();
        composition.effects.push(frameforge_bridge::EffectLink { effect: "ec.color.lumetri".to_string(), enabled: true, params: Default::default() });
    }
    let lut = |h: &Harness| -> String {
        h.app
            .compositions
            .get(&item)
            .and_then(|c| c.effects.first())
            .and_then(|l| l.params.get("basicCorrection/inputLutFile"))
            .and_then(|p| match &p.value {
                filmcraft_project::keyframe::ParamValue::Text(text) => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    };
    h.app.selected_effect = Some(0);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(lut(&h), "", "the fixture starts with an empty LUT path");

    let field = egui::Id::new("ff-fx-text-basicCorrection/inputLutFile");
    assert!(h.rect_of(field).is_some(), "the text parameter has a field");
    h.focus(field);
    h.retype("looks/teal.cube");
    h.click(egui::Id::new("ff-fx-text-set-basicCorrection/inputLutFile"));
    assert_eq!(lut(&h), "looks/teal.cube", "Set writes the field's text to the parameter (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(lut(&h), "", "one Ctrl+Z restores the empty value");
}

#[test]
fn the_effects_panel_edits_a_point_parameter() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Twirl's centre is a real EffectCraft point parameter (`center`); the
    // fixture leaves it unset, so the row shows the effect's default.
    {
        let composition = h.app.compositions.entry(item).or_default();
        composition.effects.push(frameforge_bridge::EffectLink { effect: "ec.distort.twirl".to_string(), enabled: true, params: Default::default() });
    }
    let center = |h: &Harness| -> Option<(f64, f64)> {
        h.app.compositions.get(&item).and_then(|c| c.effects.first()).and_then(|l| l.params.get("center")).and_then(|p| p.value.as_vec2()).map(|v| (v.x, v.y))
    };
    h.app.selected_effect = Some(0);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(center(&h), None, "the fixture has no centre yet");

    let x = egui::Id::new("ff-fx-point-x-center");
    let y = egui::Id::new("ff-fx-point-y-center");
    assert!(h.rect_of(x).is_some(), "the point parameter has an x field");
    assert!(h.rect_of(y).is_some(), "the point parameter has a y field");
    h.focus(x);
    h.retype("0.25");
    h.focus(y);
    h.retype("0.75");
    h.click(egui::Id::new("ff-fx-point-set-center"));
    assert_eq!(center(&h), Some((0.25, 0.75)), "Set writes both coordinates (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(center(&h), None, "one Ctrl+Z removes the written point");
}

#[test]
fn the_effects_panel_keys_a_point_parameter() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Twirl's centre starts unset; the stopwatch seeds the track from the
    // effect's default (0.5, 0.5).
    {
        let composition = h.app.compositions.entry(item).or_default();
        composition.effects.push(frameforge_bridge::EffectLink { effect: "ec.distort.twirl".to_string(), enabled: true, params: Default::default() });
    }
    let keys = |h: &Harness| -> Vec<(i64, (f64, f64))> {
        h.app
            .compositions
            .get(&item)
            .and_then(|c| c.effects.first())
            .and_then(|l| l.params.get("center"))
            .map(|p| p.keyframes.iter().filter_map(|k| k.value.as_vec2().map(|v| (k.time.0, (v.x, v.y)))).collect())
            .unwrap_or_default()
    };
    h.app.selected_effect = Some(0);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(keys(&h).is_empty(), "the fixture has no keys yet");
    assert!(h.rect_of(egui::Id::new("ff-fx-key-center")).is_some(), "the point parameter has a stopwatch");

    h.app.playhead = Tick::ZERO;
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-fx-key-center"));
    assert_eq!(keys(&h), vec![(0, (0.5, 0.5))], "the stopwatch keys the default centre at 0 s (status {:?})", h.app.status);

    h.app.playhead = Tick(2 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.focus(egui::Id::new("ff-fx-point-x-center"));
    h.retype("0.25");
    h.focus(egui::Id::new("ff-fx-point-y-center"));
    h.retype("0.75");
    h.click(egui::Id::new("ff-fx-point-set-center"));
    let two = Tick(2 * TICKS_PER_SECOND).0;
    assert_eq!(keys(&h), vec![(0, (0.5, 0.5)), (two, (0.25, 0.75))], "Set writes the key at the playhead");

    h.press(Key::Z, command(false));
    assert_eq!(keys(&h), vec![(0, (0.5, 0.5))], "one Ctrl+Z removes only the second key");
}

#[test]
fn the_effects_catalog_filters_by_name_id_and_category() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-fx-search");
    assert!(h.rect_of(field).is_some(), "the catalog has a search field");
    let twirl = egui::Id::new("ff-fx-add-ec.distort.twirl");
    let lumetri = egui::Id::new("ff-fx-add-ec.color.lumetri");
    let gaussian = egui::Id::new("ff-fx-add-ec.blur.gaussian");

    h.focus(field);
    h.retype("twirl");
    h.frame(Vec::new());
    assert!(h.rect_of(twirl).is_some(), "Twirl matches its name");
    assert!(h.rect_of(lumetri).is_none(), "an unrelated effect is filtered out");

    h.retype("blur & sharpen");
    h.frame(Vec::new());
    assert!(h.rect_of(gaussian).is_some(), "Gaussian Blur matches its category");
    assert!(h.rect_of(twirl).is_none(), "Twirl is filtered out");

    h.retype("ec.distort.twirl");
    h.frame(Vec::new());
    assert!(h.rect_of(twirl).is_some(), "the effect id matches");
    h.click(twirl);
    let last = h.app.compositions.get(&item).and_then(|c| c.effects.last()).map(|l| l.effect.clone());
    assert_eq!(last.as_deref(), Some("ec.distort.twirl"), "the matching row adds the effect (status {:?})", h.app.status);
}

#[test]
fn the_effects_panel_edits_a_file_parameter() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Apply Color LUT's `lut` is a File parameter (extensions: cube), so the
    // fixture leaves it unset and the row offers a path field.
    {
        let composition = h.app.compositions.entry(item).or_default();
        composition.effects.push(frameforge_bridge::EffectLink { effect: "ec.utility.applylut".to_string(), enabled: true, params: Default::default() });
    }
    let lut = |h: &Harness| -> Option<String> {
        h.app.compositions.get(&item).and_then(|c| c.effects.first()).and_then(|l| l.params.get("lut")).and_then(|p| match &p.value {
            filmcraft_project::keyframe::ParamValue::Text(text) => Some(text.clone()),
            _ => None,
        })
    };
    h.app.selected_effect = Some(0);
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let field = egui::Id::new("ff-fx-file-lut");
    let set = egui::Id::new("ff-fx-file-set-lut");
    assert!(h.rect_of(field).is_some(), "the file parameter has a path field");
    assert!(h.rect_of(set).is_some(), "the file parameter has a Set chip");
    assert_eq!(lut(&h), None, "the fixture has no path yet");

    h.focus(field);
    h.retype("looks/teal.cube");
    h.click(set);
    assert_eq!(lut(&h).as_deref(), Some("looks/teal.cube"), "Set writes the path (status {:?})", h.app.status);

    h.press(Key::Z, command(false));
    assert_eq!(lut(&h), None, "one Ctrl+Z removes the written path");
}

#[test]
fn the_effects_chain_bypasses_and_removes_an_effect() {
    let (mut h, item) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    // Two blurs whose `radius` tells them apart, so the chain's contents are
    // read from the parameters rather than two identical display names.
    {
        let composition = h.app.compositions.entry(item).or_default();
        for radius in [1.0, 2.0] {
            let mut link = frameforge_bridge::EffectLink { effect: "ec.blur.gaussian".to_string(), enabled: true, params: Default::default() };
            link.params.insert("radius".to_string(), filmcraft_project::keyframe::Param::new(filmcraft_project::keyframe::ParamValue::Float(radius)));
            composition.effects.push(link);
        }
    }
    let chain = |h: &Harness| -> Vec<(f64, bool)> {
        h.app
            .compositions
            .get(&item)
            .map(|c| c.effects.iter().filter_map(|l| Some((l.params.get("radius")?.value.as_f64()?, l.enabled))).collect())
            .unwrap_or_default()
    };
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let enable = egui::Id::new("ff-fx-enabled-0");
    let remove = egui::Id::new("ff-fx-remove-1");
    assert!(h.rect_of(enable).is_some(), "the chain has an enable chip");
    assert!(h.rect_of(remove).is_some(), "the chain has a remove chip");
    assert_eq!(chain(&h), vec![(1.0, true), (2.0, true)], "the fixture chain starts enabled");

    h.click(enable);
    assert_eq!(chain(&h), vec![(1.0, false), (2.0, true)], "the chip bypasses the first effect (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Effect disabled");
    h.click(enable);
    assert_eq!(chain(&h), vec![(1.0, true), (2.0, true)], "a second click enables it again");
    assert_eq!(h.app.status, "Effect enabled");
    h.press(Key::Z, command(false));
    h.press(Key::Z, command(false));

    // A history jump drops the clip selection, so select it again before the
    // chain can be shown.
    h.app.selection = Some(clip);
    h.frame(Vec::new());
    h.frame(Vec::new());
    h.click(remove);
    assert_eq!(chain(&h), vec![(1.0, true)], "the chip removed the second effect (status {:?})", h.app.status);
    assert_eq!(h.app.status, "Effect removed");
    h.press(Key::Z, command(false));
    assert_eq!(chain(&h), vec![(1.0, true), (2.0, true)], "one Ctrl+Z restores the removed effect");
}

#[test]
fn the_workspace_tabs_switch_layouts_and_keep_the_project_state() {
    let (mut h, _) = seeded();
    let clip = v1_id(&h.app);
    h.app.selection = Some(clip);
    h.app.playhead = Tick(3 * TICKS_PER_SECOND);
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.app.workspace == crate::app::Workspace::Edit, "the app starts in the Edit workspace");
    let timeline = egui::Id::new("ff-timeline-body");
    assert!(h.rect_of(timeline).is_some(), "the Edit workspace lays out its timeline");
    let catalog = egui::Id::new("ff-fx-search");
    assert!(h.rect_of(catalog).is_none(), "the Effects catalog is not laid out yet");

    let effects = egui::Id::new("ff-ws-effects");
    assert!(h.rect_of(effects).is_some(), "the tab strip has an Effects tab");
    h.click(effects);
    h.frame(Vec::new());
    assert!(h.app.workspace == crate::app::Workspace::Effects, "the Effects tab switches the workspace");
    assert!(h.rect_of(catalog).is_some(), "the Effects workspace lays out its catalog");
    assert_eq!(h.app.selection, Some(clip), "switching keeps the clip selection");
    assert_eq!(h.app.playhead, Tick(3 * TICKS_PER_SECOND), "switching keeps the playhead");

    let editing = egui::Id::new("ff-ws-editing");
    assert!(h.rect_of(editing).is_some(), "the tab strip has an Editing tab");
    h.click(editing);
    h.frame(Vec::new());
    assert!(h.app.workspace == crate::app::Workspace::Edit, "the Editing tab switches back");
    assert!(h.rect_of(timeline).is_some(), "the Edit workspace lays out its timeline again");
    assert_eq!(h.app.selection, Some(clip), "the clip is still selected after the round trip");
    assert_eq!(h.app.playhead, Tick(3 * TICKS_PER_SECOND), "the playhead is still where it was");
}

#[test]
fn the_effects_workspace_picks_a_media_item_by_hand() {
    let (mut h, item) = seeded();
    // Nothing selected in the timeline: the workspace asks which item to edit.
    h.app.selection = None;
    h.app.effects_item = None;
    h.app.workspace = crate::app::Workspace::Effects;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let catalog = egui::Id::new("ff-fx-search");
    assert!(h.rect_of(catalog).is_none(), "no chain is shown before an item is picked");
    let pick = egui::Id::new(format!("ff-fx-pick-{}", item.0));
    assert!(h.rect_of(pick).is_some(), "the picker lists the media item");
    h.click(pick);
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert!(h.app.effects_item == Some(item), "the row picks the item");
    assert!(h.rect_of(catalog).is_some(), "the picked item's chain shows the catalog");
}

#[test]
fn the_export_panel_edits_audio_and_the_range() {
    let (mut h, _) = seeded();
    h.app.workspace = crate::app::Workspace::Export;
    h.frame(Vec::new());
    h.frame(Vec::new());

    let audio = egui::Id::new("ff-export-audio");
    assert!(h.rect_of(audio).is_some(), "the export panel has an include-audio switch");
    assert!(h.app.export.include_audio, "include audio starts on");
    h.app.export.preset_index = Some(0);
    h.click(audio);
    assert!(!h.app.export.include_audio, "the switch turns include audio off");
    assert_eq!(h.app.export.preset_index, None, "editing audio clears the chosen preset");
    h.click(audio);
    assert!(h.app.export.include_audio, "a second click turns it back on");

    let entire = egui::Id::new("ff-export-range-entire");
    assert!(h.rect_of(entire).is_some(), "the panel lays out the whole-sequence range");
    assert!(h.app.export.range == crate::export::ExportRange::EntireSequence, "the whole sequence starts chosen");

    h.app.execute("markers.markIn", serde_json::json!({"time": 2 * TICKS_PER_SECOND})).expect("the in point is marked");
    h.app.execute("markers.markOut", serde_json::json!({"time": 5 * TICKS_PER_SECOND})).expect("the out point is marked");
    h.frame(Vec::new());
    h.frame(Vec::new());
    let in_out = egui::Id::new("ff-export-range-in-out");
    assert!(h.rect_of(in_out).is_some(), "with marks the panel lays out the in/out range");
    h.click(in_out);
    assert!(h.app.export.range == crate::export::ExportRange::InOut, "with marks the in/out range is chosen");
    h.click(entire);
    assert!(h.app.export.range == crate::export::ExportRange::EntireSequence, "the whole-sequence range is chosen again");
}

#[test]
fn the_audio_mixer_mutes_and_solos_a_track_each_as_one_undo() {
    let (mut h, _) = seeded();
    h.app.workspace = crate::app::Workspace::Audio;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let strip = |h: &Harness| -> Option<(bool, bool)> { h.app.sequence().and_then(|s| s.audio_tracks.first()).map(|t| (t.muted, t.solo)) };
    assert_eq!(strip(&h), Some((false, false)), "the fixture track starts live");

    let mute = egui::Id::new("ff-mix-mute-0");
    let solo = egui::Id::new("ff-mix-solo-0");
    assert!(h.rect_of(mute).is_some(), "the mixer strip has a mute chip");
    assert!(h.rect_of(solo).is_some(), "the mixer strip has a solo chip");
    h.click(mute);
    assert_eq!(strip(&h), Some((true, false)), "the chip mutes the track (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(strip(&h), Some((false, false)), "one Ctrl+Z unmutes the track");

    h.click(solo);
    assert_eq!(strip(&h), Some((false, true)), "the chip solos the track (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(strip(&h), Some((false, false)), "one Ctrl+Z un-solos the track");
}

#[test]
fn the_audio_mixer_faders_and_pan_are_each_one_undo() {
    let (mut h, _) = seeded();
    h.app.workspace = crate::app::Workspace::Audio;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let level = |h: &Harness| -> Option<(f64, f64)> { h.app.sequence().and_then(|s| s.audio_tracks.first()).map(|t| (t.volume_db, t.pan)) };
    assert_eq!(level(&h), Some((0.0, 0.0)), "the fixture track starts at unity and centre");

    let fader = egui::Id::new("ff-mix-vol-0");
    let pan = egui::Id::new("ff-mix-pan-0");
    let master = egui::Id::new("ff-mix-vol-master");
    assert!(h.rect_of(fader).is_some(), "the mixer strip has a fader");
    assert!(h.rect_of(pan).is_some(), "the mixer strip has a pan control");
    assert!(h.rect_of(master).is_some(), "the mix strip has a master fader");

    // The fader is vertical: a third of the way down its travel is a cut.
    let rail = h.rect_of(fader).expect("the fader rect");
    h.click_at(egui::pos2(rail.center().x, rail.top() + rail.height() * 0.35));
    let (volume, _) = level(&h).expect("the track");
    assert!(volume < -10.0 && volume > -60.0, "the fader moved the track's volume, not {volume:+.1} dB");
    h.press(Key::Z, command(false));
    assert_eq!(level(&h), Some((0.0, 0.0)), "one Ctrl+Z restores the track's level");

    // The pan control is horizontal: a tenth of the way in from the left is well
    // left of centre.
    let rail = h.rect_of(pan).expect("the pan rect");
    h.click_at(egui::pos2(rail.left() + rail.width() * 0.1, rail.center().y));
    let (_, panning) = level(&h).expect("the track");
    assert!(panning < -50.0 && panning > -100.0, "the pan control moved the track's pan, not {panning:+.1}");
    h.press(Key::Z, command(false));
    assert_eq!(level(&h), Some((0.0, 0.0)), "one Ctrl+Z restores the track's pan");

    // The master fader moves the sequence's own level.
    let rail = h.rect_of(master).expect("the master fader rect");
    h.click_at(egui::pos2(rail.center().x, rail.top() + rail.height() * 0.35));
    let master_level = |h: &Harness| h.app.sequence().map(|s| s.master_volume_db);
    let master_db = master_level(&h).expect("the sequence");
    assert!(master_db < -10.0 && master_db > -60.0, "the master fader moved the sequence's level, not {master_db:+.1} dB");
    h.press(Key::Z, command(false));
    assert_eq!(master_level(&h), Some(0.0), "one Ctrl+Z restores the sequence's level");
}

#[test]
fn the_audio_mixer_pan_detents_at_centre() {
    let (mut h, _) = seeded();
    h.app.workspace = crate::app::Workspace::Audio;
    let panning = |h: &Harness| -> Option<f64> { h.app.sequence().and_then(|s| s.audio_tracks.first()).map(|t| t.pan) };
    let name = h.app.sequence().and_then(|s| s.audio_tracks.first()).map(|t| t.name.clone()).expect("the fixture track");
    // Start off-centre so a centre click has a real change to write.
    h.app.execute("mixer.setStrip", serde_json::json!({"strip": name, "pan": -60.0})).expect("seed the track's pan");
    h.frame(Vec::new());
    h.frame(Vec::new());
    assert_eq!(panning(&h), Some(-60.0), "the fixture track starts hard left");

    let pan = egui::Id::new("ff-mix-pan-0");
    let rail = h.rect_of(pan).expect("the pan control rect");
    let y = rail.center().y;

    // Two points right of the rail's centre is inside the detent: exactly zero.
    h.click_at(egui::pos2(rail.center().x + 2.0, y));
    assert_eq!(panning(&h), Some(0.0), "a click just off centre detents the pan to exactly zero, not {:?}", panning(&h));
    h.press(Key::Z, command(false));
    assert_eq!(panning(&h), Some(-60.0), "one Ctrl+Z restores the seeded pan");

    // Further out the detent lets go, so a real pan still moves.
    h.click_at(egui::pos2(rail.center().x - 25.0, y));
    let panned = panning(&h).expect("the track");
    assert!(panned < -20.0, "outside the detent the pan control still pans, not {panned:+.1}");
}

#[test]
fn the_audio_mixer_level_readout_takes_a_typed_value() {
    let (mut h, _) = seeded();
    h.app.workspace = crate::app::Workspace::Audio;
    h.frame(Vec::new());
    h.frame(Vec::new());
    let level = |h: &Harness| -> Option<f64> { h.app.sequence().and_then(|s| s.audio_tracks.first()).map(|t| t.volume_db) };
    assert_eq!(level(&h), Some(0.0), "the fixture track starts at unity");

    // The readout under the fader is editable: a click puts it in edit mode,
    // the typed text replaces the value and Enter writes it through
    // mixer.setStrip.
    let readout = egui::Id::new("ff-mix-db-0");
    assert!(h.rect_of(readout).is_some(), "the mixer strip has an editable dB readout");
    h.click(readout);
    h.retype("-6.0");
    h.press(Key::Enter, Modifiers::NONE);
    assert_eq!(level(&h), Some(-6.0), "the typed level was written (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(level(&h), Some(0.0), "one Ctrl+Z restores unity");
}

#[test]
fn the_compositing_workspace_adds_toggles_and_removes_comp_layers() {
    let (mut h, item) = seeded();
    seed_comp(&mut h, item);
    h.app.workspace = crate::app::Workspace::Compositing;
    h.app.effects_item = Some(item);
    h.frame(Vec::new());
    h.frame(Vec::new());
    let layers = |h: &Harness| h.app.compositions.get(&item).map(|c| c.comp_layers()).unwrap_or_default();
    assert!(layers(&h).is_empty(), "the fixture composition starts bare");

    let add_text = egui::Id::new("ff-comp-add-text");
    let add_solid = egui::Id::new("ff-comp-add-solid");
    assert!(h.rect_of(add_text).is_some(), "the layer panel has an add-text button");
    assert!(h.rect_of(add_solid).is_some(), "the layer panel has an add-solid button");

    h.click(add_text);
    let rows = layers(&h);
    assert_eq!(rows.len(), 1, "the add-text button adds one layer (status {:?})", h.app.status);
    assert_eq!(rows[0].0, "Text", "the added layer is the text layer");
    assert!(rows[0].1, "the added layer starts visible");
    h.press(Key::Z, command(false));
    assert!(layers(&h).is_empty(), "one Ctrl+Z removes the added text layer");

    h.click(add_solid);
    h.frame(Vec::new());
    assert_eq!(layers(&h).len(), 1, "the add-solid button adds one layer (status {:?})", h.app.status);
    assert_eq!(layers(&h)[0].0, "Solid", "the added layer is the solid layer");

    let video = egui::Id::new("ff-comp-video-0");
    assert!(h.rect_of(video).is_some(), "the first layer row has a video switch");
    h.click(video);
    assert!(!layers(&h)[0].1, "the video switch hides the layer (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert!(layers(&h)[0].1, "one Ctrl+Z shows the layer again");

    let remove = egui::Id::new("ff-comp-remove");
    assert!(h.rect_of(remove).is_some(), "the selected layer has a remove button");
    h.click(remove);
    assert!(layers(&h).is_empty(), "Remove drops the selected layer (status {:?})", h.app.status);
    h.press(Key::Z, command(false));
    assert_eq!(layers(&h).len(), 1, "one Ctrl+Z restores the removed layer");
}

#[test]
fn ctrl_y_redoes_through_the_keymap_like_ctrl_shift_z() {
    let (mut h, _) = seeded();

    h.press(Key::Z, command(false));
    assert_eq!(video_clips(&h.app), 0, "Ctrl+Z undid the placement");

    h.press(Key::Y, command(false));
    assert_eq!(video_clips(&h.app), 1, "Ctrl+Y redoes it, the second Redo binding");
    assert!(h.app.status.starts_with("Redo "), "the frame ran the redo path: {}", h.app.status);
}

#[test]
fn shift_delete_ripple_deletes_the_selected_clip_through_the_keymap() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    h.click_at(clip.center());
    assert_eq!(h.app.selection, Some(v1_id(&h.app)), "the pointer selected the clip");

    h.press(Key::Delete, Modifiers { shift: true, ..Modifiers::NONE });

    assert_eq!(video_clips(&h.app), 0, "Shift+Delete removed the selected clip");
    assert!(h.app.status.starts_with("Ripple deleted"), "the frame ran ripple delete, not plain delete: {}", h.app.status);
}

#[test]
fn i_and_o_mark_the_program_in_and_out_with_no_source_open() {
    let (mut h, _) = seeded();
    assert!(h.app.session.state.source_item.is_none(), "no source clip is open in the fixture");

    h.app.playhead = Tick(TICKS_PER_SECOND);
    h.press(Key::I, Modifiers::NONE);
    assert_eq!(h.app.status, "Sequence In marked");

    h.app.playhead = Tick(3 * TICKS_PER_SECOND);
    h.press(Key::O, Modifiers::NONE);
    assert_eq!(h.app.status, "Sequence Out marked");

    h.press(Key::Z, command(false));
    assert!(h.app.status.starts_with("Undo "), "the Out mark was one undoable step: {}", h.app.status);
}

#[test]
fn space_starts_and_stops_program_playback_through_the_keymap() {
    let (mut h, _) = seeded();
    h.app.playhead = Tick::ZERO;

    h.press(Key::Space, Modifiers::NONE);
    assert!(h.app.playing, "Space started playback");
    assert!(h.app.status.starts_with("Playing"), "through the transport's start path: {}", h.app.status);

    h.press(Key::Space, Modifiers::NONE);
    assert!(!h.app.playing, "a second Space stopped it");
    assert_eq!(h.app.status, "Stopped");
}

/// Drag a dock splitter by `delta` from its centre, through waypoints past
/// egui's click tolerance, and return where its centre was before.
fn drag_splitter(h: &mut Harness, id: egui::Id, delta: Vec2) -> Pos2 {
    let from = h.rect_of(id).unwrap_or_else(|| panic!("no dock splitter registered for {id:?}")).center();
    let path: Vec<Pos2> = (1..=8).map(|step| from + delta * (step as f32 / 8.0)).collect();
    h.drag(from, &path);
    h.frame(Vec::new());
    from
}

#[test]
fn the_edit_layout_splitters_follow_the_pointer_and_survive_a_workspace_round_trip() {
    let (mut h, _) = seeded();
    h.frame(Vec::new());

    // The media column's right edge: the root split of the Editing layout.
    let column = egui::Id::new("ff-dock-split-r");
    let before = drag_splitter(&mut h, column, Vec2::new(80.0, 0.0));
    let after = h.rect_of(column).expect("the splitter is still laid out").center();
    assert!((after.x - (before.x + 80.0)).abs() <= 1.0, "the column edge followed the pointer: {} -> {}", before.x, after.x);

    // The inspector's left edge sits inside the right-hand split.
    let inspector = egui::Id::new("ff-dock-split-rb");
    let before = drag_splitter(&mut h, inspector, Vec2::new(-60.0, 0.0));
    let after = h.rect_of(inspector).expect("the splitter is still laid out").center();
    assert!((after.x - (before.x - 60.0)).abs() <= 1.0, "the inspector edge followed the pointer: {} -> {}", before.x, after.x);

    // The program / timeline edge.
    let timeline = egui::Id::new("ff-dock-split-rba");
    let before = drag_splitter(&mut h, timeline, Vec2::new(0.0, -50.0));
    let after = h.rect_of(timeline).expect("the splitter is still laid out").center();
    assert!((after.y - (before.y - 50.0)).abs() <= 1.0, "the timeline edge followed the pointer: {} -> {}", before.y, after.y);

    let kept = [h.rect_of(column).unwrap().center(), h.rect_of(inspector).unwrap().center(), h.rect_of(timeline).unwrap().center()];
    h.click(egui::Id::new("ff-ws-effects"));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-ws-editing"));
    h.frame(Vec::new());
    let back = [h.rect_of(column).unwrap().center(), h.rect_of(inspector).unwrap().center(), h.rect_of(timeline).unwrap().center()];
    assert_eq!(back, kept, "the Editing layout kept every split across Edit -> Effects -> Edit");
}

#[test]
fn a_splitter_stops_at_its_panels_minimum_size() {
    let (mut h, _) = seeded();
    h.frame(Vec::new());

    // Drag the media column's edge far left: the column keeps its 260 pt floor.
    let column = egui::Id::new("ff-dock-split-r");
    drag_splitter(&mut h, column, Vec2::new(-400.0, 0.0));
    let at = h.rect_of(column).expect("the splitter is still laid out").center().x;
    assert!((at - 260.0).abs() <= 1.0, "the media column stopped at its minimum width, not {at}");

    // Drag the timeline edge far down: the timeline keeps its 180 pt floor.
    let timeline = egui::Id::new("ff-dock-split-rba");
    drag_splitter(&mut h, timeline, Vec2::new(0.0, 600.0));
    let edge = h.rect_of(timeline).expect("the splitter is still laid out").center().y;
    let bottom = SCREEN.y - crate::app::STATUS_H;
    assert!((bottom - edge - 180.0).abs() <= 1.0, "the timeline stopped at its minimum height, edge at {edge}");
}

/// Show `workspace` and let it lay out (the first pass after a switch is
/// layout-only for some panels).
fn show_workspace(h: &mut Harness, workspace: crate::app::Workspace) {
    h.app.workspace = workspace;
    h.frame(Vec::new());
    h.frame(Vec::new());
}

#[test]
fn every_split_workspace_has_its_own_dock_layout_that_keeps_its_splits() {
    use crate::app::Workspace;
    let (mut h, _) = seeded();
    h.app.selection = Some(v1_id(&h.app));
    let root = egui::Id::new("ff-dock-split-r");

    for workspace in [Workspace::Effects, Workspace::Color, Workspace::Compositing, Workspace::Text, Workspace::Masking] {
        let name = workspace.label();
        show_workspace(&mut h, workspace);
        let before = drag_splitter(&mut h, root, Vec2::new(40.0, 0.0));
        let moved = h.rect_of(root).unwrap_or_else(|| panic!("{name} lost its root splitter")).center();
        assert!((moved.x - (before.x + 40.0)).abs() <= 1.0, "{name}: the root split followed the pointer: {} -> {}", before.x, moved.x);

        show_workspace(&mut h, Workspace::Edit);
        show_workspace(&mut h, workspace);
        let back = h.rect_of(root).unwrap_or_else(|| panic!("{name} lost its root splitter after the round trip")).center();
        assert_eq!(back, moved, "{name} kept its split across a trip to Edit");
    }

    // Each workspace owns its layout: none of those drags moved Edit's split.
    show_workspace(&mut h, Workspace::Edit);
    let edit = h.rect_of(root).expect("Edit's root splitter").center();
    assert!((edit.x - 320.0).abs() <= 1.0, "Edit's media column is still 320 pt, not {}", edit.x);
}

#[test]
fn the_single_panel_workspaces_fill_the_body_through_the_dock() {
    use crate::app::Workspace;
    let (mut h, _) = seeded();
    let root = egui::Id::new("ff-dock-split-r");

    show_workspace(&mut h, Workspace::Audio);
    assert!(h.rect_of(egui::Id::new("ff-mix-mute-0")).is_some(), "the mixer's first strip is laid out");
    assert!(h.rect_of(root).is_none(), "one panel has no splitter");

    show_workspace(&mut h, Workspace::Export);
    assert!(h.rect_of(egui::Id::new("ff-export-audio")).is_some(), "the export panel is laid out");
    assert!(h.rect_of(root).is_none(), "one panel has no splitter");
}

// ---- saved dock layouts ------------------------------------------------------

/// A `layouts.json` path in a fresh scratch folder (the file does not exist).
fn layout_file(name: &str) -> PathBuf {
    scratch(&format!("layouts-{name}")).join("layouts.json")
}

/// Run two frames, so `rect_of` reads a rect laid out after a change made
/// between frames. egui swaps its pass buffers at the end of a pass and
/// `read_response` checks the swapped-out one first, so after one frame it
/// still answers with the rect from the frame before.
fn settle(h: &mut Harness) {
    h.frame(Vec::new());
    h.frame(Vec::new());
}

/// The x of the Editing layout's root splitter, as `rect_of` reports it.
fn edit_column_x(h: &Harness) -> f32 {
    h.rect_of(egui::Id::new("ff-dock-split-r")).expect("the Editing root splitter is laid out").center().x
}

#[test]
fn a_dragged_split_is_saved_to_layouts_json_and_restored_on_the_next_start() {
    let path = layout_file("roundtrip");
    let (mut h, _) = seeded();
    h.app.load_layouts(path.clone());
    assert!(!path.exists(), "a first start with no file writes nothing until a layout changes");

    drag_splitter(&mut h, egui::Id::new("ff-dock-split-r"), Vec2::new(80.0, 0.0));
    assert!((edit_column_x(&h) - 400.0).abs() <= 1.0, "the drag moved the column edge to 400");
    assert!(path.exists(), "releasing the splitter wrote the layouts file");

    let mut app = App::new();
    app.load_layouts(path.clone());
    let mut restarted = Harness::new(app);
    restarted.frame(Vec::new());
    assert!((edit_column_x(&restarted) - 400.0).abs() <= 1.0, "the next start restored the column at {}", edit_column_x(&restarted));
}

#[test]
fn a_corrupt_layouts_file_falls_back_to_the_defaults_with_a_notice_and_is_kept() {
    let cases = [
        ("not-json", "{ this is not json"),
        ("future-version", r#"{"version": 99, "workspaces": {}, "saved": []}"#),
        ("unknown-panel", r#"{"version": 1, "workspaces": {"edit": {"panel": "no-such-panel"}}, "saved": []}"#),
        (
            "panel-twice",
            r#"{"version": 1, "workspaces": {"edit": {"split": "row", "ratio": 0.5, "a": {"panel": "timeline"}, "b": {"panel": "timeline"}}}, "saved": []}"#,
        ),
        (
            "bad-ratio",
            r#"{"version": 1, "workspaces": {"edit": {"split": "row", "ratio": 7, "a": {"panel": "timeline"}, "b": {"panel": "inspector"}}}, "saved": []}"#,
        ),
    ];
    for (case, text) in cases {
        let path = layout_file(case);
        std::fs::write(&path, text).expect("write the bad file");

        let mut app = App::new();
        app.load_layouts(path.clone());
        assert!(app.status.contains("default layouts"), "{case}: the status says the defaults are in use: {}", app.status);
        let kept = path.with_file_name("layouts.json.corrupt");
        assert_eq!(std::fs::read_to_string(&kept).ok().as_deref(), Some(text), "{case}: the unreadable file is kept beside it");
        assert!(!path.exists(), "{case}: the bad file is moved aside, not left to be overwritten");

        let mut h = Harness::new(app);
        h.frame(Vec::new());
        assert!((edit_column_x(&h) - 320.0).abs() <= 1.0, "{case}: the Editing layout is the default");
    }
}

#[test]
fn save_layout_as_load_and_reset_restore_a_workspace_layout_across_a_restart() {
    let path = layout_file("named");
    let (mut h, _) = seeded();
    h.app.load_layouts(path.clone());
    drag_splitter(&mut h, egui::Id::new("ff-dock-split-r"), Vec2::new(80.0, 0.0));

    assert!((edit_column_x(&h) - 400.0).abs() <= 1.0, "the drag moved the column first, to {}", edit_column_x(&h));

    h.app.save_layout_as("Wide bin");
    assert_eq!(h.app.status, "Layout \"Wide bin\" saved");
    h.app.reset_workspace_layout();
    assert_eq!(h.app.layouts.get(&crate::app::Workspace::Edit), Some(&crate::dock::Node::editing()), "Reset put the default tree back: {}", h.app.status);
    settle(&mut h);
    assert!(
        (edit_column_x(&h) - 320.0).abs() <= 1.0,
        "Reset Workspace restored the default column, not {} (status: {}; tree: {:?})",
        edit_column_x(&h),
        h.app.status,
        h.app.layouts.get(&crate::app::Workspace::Edit)
    );

    let index = h.app.saved_layouts.iter().position(|saved| saved.name == "Wide bin").expect("Save Layout As kept the layout");
    h.app.load_saved_layout(index);
    settle(&mut h);
    assert!((edit_column_x(&h) - 400.0).abs() <= 1.0, "Load Layout brought the saved column back");

    let mut app = App::new();
    app.load_layouts(path);
    assert!(app.saved_layouts.iter().any(|saved| saved.name == "Wide bin"), "the named layout survives a restart");
}

#[test]
fn view_reset_workspace_in_the_menu_restores_the_default_split() {
    let (mut h, _) = seeded();
    drag_splitter(&mut h, egui::Id::new("ff-dock-split-r"), Vec2::new(80.0, 0.0));
    assert!((edit_column_x(&h) - 400.0).abs() <= 1.0, "the drag moved the column first");

    h.click(egui::Id::new("ff-menu-view"));
    h.frame(Vec::new());
    h.click(egui::Id::new("ff-view-reset-layout"));
    h.frame(Vec::new());
    assert!((edit_column_x(&h) - 320.0).abs() <= 1.0, "View > Reset Workspace restored 320, not {}", edit_column_x(&h));
}

// ---- dock tabs: stack and split by dragging a tab ----------------------------

/// The body the workspaces lay out in at the harness's screen size.
fn workspace_body() -> Rect {
    Rect::from_min_max(Pos2::new(0.0, crate::app::TOP_H), Pos2::new(SCREEN.x, SCREEN.y - crate::app::STATUS_H))
}

/// The rect the Editing layout gives `panel` (its whole area, tab strip included).
fn edit_area(h: &Harness, panel: crate::panels::PanelId) -> Rect {
    let root = h.app.layouts.get(&crate::app::Workspace::Edit).expect("the Editing layout exists");
    crate::dock::layout(root, workspace_body()).panels.into_iter().find(|(p, _)| *p == panel).map(|(_, rect)| rect).expect("the panel is laid out")
}

/// A compact spelling of a layout tree: `row(a,b)`, `column(a,b)`, a panel
/// key, or `tabs[a,*b]` with the active tab starred. Ratios are left out.
fn shape(node: &serde_json::Value) -> String {
    if let Some(panel) = node.get("panel") {
        return panel.as_str().expect("a panel key").to_string();
    }
    if let Some(tabs) = node.get("tabs") {
        let active = node["active"].as_u64().expect("an active tab") as usize;
        let names: Vec<String> = tabs
            .as_array()
            .expect("a tab list")
            .iter()
            .enumerate()
            .map(|(i, key)| format!("{}{}", if i == active { "*" } else { "" }, key.as_str().expect("a key")))
            .collect();
        return format!("tabs[{}]", names.join(","));
    }
    format!("{}({},{})", node["split"].as_str().expect("a split"), shape(&node["a"]), shape(&node["b"]))
}

fn edit_shape(h: &Harness) -> String {
    shape(&crate::layouts::node_to_json(h.app.layouts.get(&crate::app::Workspace::Edit).expect("the Editing layout exists")))
}

/// Drag the tab of the panel with layout key `key` to `to`, then settle.
fn drag_tab(h: &mut Harness, key: &str, to: Pos2) {
    let id = egui::Id::new(format!("ff-dock-tab-{key}"));
    let from = h.rect_of(id).unwrap_or_else(|| panic!("no dock tab registered for {key}")).center();
    let path: Vec<Pos2> = (1..=8).map(|step| from + (to - from) * (step as f32 / 8.0)).collect();
    h.drag(from, &path);
    settle(h);
}

const EDIT_DEFAULT_SHAPE: &str = "row(column(source-monitor,media-bin),row(column(program-monitor,timeline),inspector))";

#[test]
fn dropping_a_tab_on_another_panel_stacks_it_and_a_click_switches_tabs() {
    use crate::panels::PanelId;
    let path = layout_file("tabs");
    let (mut h, _) = seeded();
    h.app.load_layouts(path.clone());
    settle(&mut h);
    assert_eq!(edit_shape(&h), EDIT_DEFAULT_SHAPE);

    let bin = edit_area(&h, PanelId::MediaBin);
    drag_tab(&mut h, "inspector", bin.center());
    assert_eq!(
        edit_shape(&h),
        "row(column(source-monitor,tabs[media-bin,*inspector]),column(program-monitor,timeline))",
        "the inspector joined the media bin's area as the active tab and its old column closed"
    );
    assert!(h.rect_of(egui::Id::new("ff-dock-tab-media-bin")).is_some(), "the hidden panel keeps its tab");

    h.click(egui::Id::new("ff-dock-tab-media-bin"));
    settle(&mut h);
    assert_eq!(
        edit_shape(&h),
        "row(column(source-monitor,tabs[*media-bin,inspector]),column(program-monitor,timeline))",
        "a click brings the media bin forward"
    );

    assert!(path.exists(), "the tab moves were saved");
    let mut app = App::new();
    app.load_layouts(path);
    let restarted = Harness::new(app);
    assert_eq!(edit_shape(&restarted), edit_shape(&h), "the tab group survives a restart");
}

#[test]
fn dropping_a_tab_on_each_edge_of_a_panel_splits_that_side() {
    use crate::panels::PanelId;
    let cases = [
        ("left", "row(column(source-monitor,media-bin),row(row(timeline,program-monitor),inspector))"),
        ("right", "row(column(source-monitor,media-bin),row(row(program-monitor,timeline),inspector))"),
        ("top", "row(column(source-monitor,media-bin),row(column(timeline,program-monitor),inspector))"),
        ("bottom", "row(column(source-monitor,media-bin),row(column(program-monitor,timeline),inspector))"),
    ];
    for (zone, expected) in cases {
        let (mut h, _) = seeded();
        settle(&mut h);
        // Take the timeline off first by dropping it on the media bin, so the
        // bottom case is a real move and not the default.
        let bin = edit_area(&h, PanelId::MediaBin);
        drag_tab(&mut h, "timeline", bin.center());
        let program = edit_area(&h, PanelId::ProgramMonitor);
        let target = match zone {
            "left" => Pos2::new(program.left() + program.width() * 0.1, program.center().y),
            "right" => Pos2::new(program.right() - program.width() * 0.1, program.center().y),
            "top" => Pos2::new(program.center().x, program.top() + program.height() * 0.18),
            _ => Pos2::new(program.center().x, program.bottom() - program.height() * 0.1),
        };
        drag_tab(&mut h, "timeline", target);
        assert_eq!(edit_shape(&h), expected, "dropping the timeline on the Program monitor's {zone} edge");
    }
}

#[test]
fn dropping_a_lone_panel_on_its_own_area_changes_nothing() {
    use crate::panels::PanelId;
    let (mut h, _) = seeded();
    settle(&mut h);
    let program = edit_area(&h, PanelId::ProgramMonitor);
    drag_tab(&mut h, "program-monitor", program.center());
    assert_eq!(edit_shape(&h), EDIT_DEFAULT_SHAPE, "centre of its own area");
    drag_tab(&mut h, "program-monitor", Pos2::new(program.left() + 20.0, program.center().y));
    assert_eq!(edit_shape(&h), EDIT_DEFAULT_SHAPE, "an edge of its own area");
}

// ---- closing and reopening panels (T98) --------------------------------------

/// The layout shape of `workspace`, as [`shape`] spells it.
fn workspace_shape(h: &Harness, workspace: crate::app::Workspace) -> String {
    shape(&crate::layouts::node_to_json(h.app.layouts.get(&workspace).expect("the workspace has been laid out")))
}

/// View > Panels > `key`: open the View menu and click the panel's item.
fn view_panel(h: &mut Harness, key: &str) {
    h.click(egui::Id::new("ff-menu-view"));
    h.frame(Vec::new());
    h.click(egui::Id::new(format!("ff-view-panel-{key}")));
    settle(h);
}

const EDIT_WITHOUT_INSPECTOR: &str = "row(column(source-monitor,media-bin),column(program-monitor,timeline))";

#[test]
fn a_panel_closed_from_its_tab_stays_closed_across_a_restart_and_view_reopens_it_in_place() {
    use crate::panels::PanelId;
    let path = layout_file("close");
    let (mut h, _) = seeded();
    h.app.load_layouts(path.clone());
    settle(&mut h);

    h.click(egui::Id::new("ff-dock-close-inspector"));
    settle(&mut h);
    assert_eq!(edit_shape(&h), EDIT_WITHOUT_INSPECTOR, "the inspector's column closed with it");
    assert!(h.rect_of(egui::Id::new("ff-dock-tab-inspector")).is_none(), "a closed panel has no tab");
    assert_eq!(h.app.status, "Inspector closed; View > Panels reopens it");
    assert!(path.exists(), "closing a panel saved the layouts");

    let mut app = App::new();
    app.load_layouts(path);
    let mut restarted = Harness::new(app);
    settle(&mut restarted);
    assert_eq!(edit_shape(&restarted), EDIT_WITHOUT_INSPECTOR, "the panel stays closed after a restart");

    view_panel(&mut restarted, "inspector");
    assert_eq!(edit_shape(&restarted), EDIT_DEFAULT_SHAPE, "View > Panels put the inspector back where the default has it");
    assert_eq!(restarted.app.status, "Inspector reopened");
    assert!((edit_column_x(&restarted) - 320.0).abs() <= 1.0, "the media column kept its width");
    let inspector = edit_area(&restarted, PanelId::Inspector);
    assert!((inspector.width() - 340.0).abs() <= 1.0, "the inspector came back at its default 340 pt, not {}", inspector.width());
}

#[test]
fn view_panels_closes_an_open_panel_and_reopening_in_any_order_rebuilds_the_default() {
    let (mut h, _) = seeded();
    settle(&mut h);
    view_panel(&mut h, "program-monitor");
    view_panel(&mut h, "timeline");
    assert_eq!(edit_shape(&h), "row(column(source-monitor,media-bin),inspector)", "both centre panels closed");

    view_panel(&mut h, "timeline");
    assert_eq!(
        edit_shape(&h),
        "row(column(source-monitor,media-bin),row(timeline,inspector))",
        "with the Program monitor still closed the timeline returns beside the inspector"
    );
    view_panel(&mut h, "program-monitor");
    assert_eq!(edit_shape(&h), EDIT_DEFAULT_SHAPE, "the Program monitor returns above the timeline");
}

#[test]
fn closing_a_stacked_tab_shows_the_rest_and_the_last_panel_cannot_be_closed() {
    use crate::app::Workspace;
    use crate::panels::PanelId;
    let (mut h, _) = seeded();
    settle(&mut h);
    let bin = edit_area(&h, PanelId::MediaBin);
    drag_tab(&mut h, "inspector", bin.center());
    h.click(egui::Id::new("ff-dock-close-inspector"));
    settle(&mut h);
    assert_eq!(edit_shape(&h), EDIT_WITHOUT_INSPECTOR, "closing the active tab left the media bin alone in its area");
    assert!(h.rect_of(egui::Id::new("ff-dock-tab-media-bin")).is_some(), "the media bin is shown");

    // The Effects workspace shows its dock only with a clip selected.
    h.app.selection = Some(v1_id(&h.app));
    h.app.workspace = Workspace::Effects;
    settle(&mut h);
    h.click(egui::Id::new("ff-dock-close-effect-list"));
    settle(&mut h);
    assert_eq!(workspace_shape(&h, Workspace::Effects), "effect-controls");
    assert!(h.rect_of(egui::Id::new("ff-dock-close-effect-controls")).is_none(), "the last panel has no close button");
    view_panel(&mut h, "effect-controls");
    assert_eq!(workspace_shape(&h, Workspace::Effects), "effect-controls", "View > Panels cannot close the last panel either");

    h.app.workspace = Workspace::Audio;
    settle(&mut h);
    assert!(h.rect_of(egui::Id::new("ff-dock-close-audio-mixer")).is_none(), "a one-panel workspace has no close button");
}

// ---- toolbar and transport: tools change what a timeline click does ---------

/// The V1 clips' start times, in timeline order.
fn v1_starts(app: &App) -> Vec<Tick> {
    let seq = app.sequence().expect("a sequence");
    let mut starts: Vec<Tick> = seq.video_tracks[0].items.iter().map(|item| item.start).collect();
    starts.sort();
    starts
}

#[test]
fn the_razor_tool_cuts_the_clicked_clip_at_the_pointer_and_the_selection_tool_does_not() {
    let (mut h, _) = seeded();
    let (_, clip) = timeline_at(&mut h, 40.0);
    settle(&mut h);
    // Four seconds into the clip, on a whole frame at 24 fps.
    let at = Pos2::new(clip.left() + 4.0 * 40.0, clip.center().y);
    h.click_at(at);
    assert_eq!(video_clips(&h.app), 1, "the Selection tool selects; it does not cut");

    h.click(egui::Id::new("ff-tool-razor"));
    h.click_at(at);
    assert_eq!(video_clips(&h.app), 2, "the Razor tool cut the clicked clip");
    assert_eq!(audio_clips(&h.app), 2, "and its linked audio, like Premiere's razor");
    assert_eq!(v1_starts(&h.app), vec![Tick::ZERO, Tick(4 * TICKS_PER_SECOND)], "the cut is where the pointer was");

    // A drag with the razor neither moves nor trims a clip.
    settle(&mut h);
    let grab = Pos2::new(clip.left() + 2.0 * 40.0, clip.center().y);
    let path: Vec<Pos2> = (1..=8).map(|step| grab + egui::vec2(step as f32 * 15.0, 0.0)).collect();
    h.drag(grab, &path);
    assert_eq!(v1_starts(&h.app), vec![Tick::ZERO, Tick(4 * TICKS_PER_SECOND)], "a razor drag moved a clip");

    // V goes back to Selection: the same click selects instead of cutting.
    h.press(Key::V, Modifiers::NONE);
    h.click_at(Pos2::new(clip.left() + 6.0 * 40.0, clip.center().y));
    assert_eq!(video_clips(&h.app), 2, "V switched back to the Selection tool");
    // C is the Razor tool's key.
    h.press(Key::C, Modifiers::NONE);
    h.click_at(Pos2::new(clip.left() + 6.0 * 40.0, clip.center().y));
    assert_eq!(video_clips(&h.app), 3, "C switched to the Razor tool");

    h.click(egui::Id::new("ff-tool-selection"));
    h.click_at(Pos2::new(clip.left() + 8.0 * 40.0, clip.center().y));
    assert_eq!(video_clips(&h.app), 3, "the Selection chip switched back");
}

#[test]
fn the_monitor_transport_and_its_keys_move_the_playhead_through_one_path() {
    let (mut h, _) = seeded();
    // The wall clock, not the sound card: on CI the test binary crashed
    // (access violation) each time this test opened the audio device after
    // another test had (T96). The Space test covers the device path.
    h.app.player = crate::audio::Player::without_device("tests share one audio device");
    settle(&mut h);
    let end = h.app.sequence_end();
    let frame = FrameRate::FPS_24.tick_of(1);
    assert!(end > frame, "the fixture has a clip");

    h.click(egui::Id::new("ff-transport-end"));
    assert_eq!(h.app.playhead, end, "go to end");
    h.click(egui::Id::new("ff-transport-back"));
    assert_eq!(h.app.playhead, FrameRate::FPS_24.tick_of(FrameRate::FPS_24.frame_at(end) - 1), "one frame back");
    h.click(egui::Id::new("ff-transport-start"));
    assert_eq!(h.app.playhead, Tick::ZERO, "go to start");
    h.click(egui::Id::new("ff-transport-forward"));
    assert_eq!(h.app.playhead, frame, "one frame forward");

    h.press(Key::End, Modifiers::NONE);
    assert_eq!(h.app.playhead, end, "End");
    h.press(Key::Home, Modifiers::NONE);
    assert_eq!(h.app.playhead, Tick::ZERO, "Home");
    h.press(Key::ArrowRight, Modifiers::NONE);
    h.press(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(h.app.playhead, FrameRate::FPS_24.tick_of(2), "Right steps a frame");
    h.press(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(h.app.playhead, frame, "Left steps back a frame");

    h.click(egui::Id::new("ff-transport-play"));
    assert!(h.app.playing, "the play button starts playback");
    assert!(h.app.status.starts_with("Playing (silent"), "on the wall clock: {}", h.app.status);
    h.click(egui::Id::new("ff-transport-play"));
    assert!(!h.app.playing, "and stops it");
}

// ---- shortcut rebinding (B7) -------------------------------------------------

/// Edit > Keyboard Shortcuts.
fn open_shortcuts(h: &mut Harness) {
    h.click(egui::Id::new("ff-menu-edit"));
    settle(h);
    h.click(egui::Id::new("ff-edit-shortcuts"));
    settle(h);
}

/// Click an action's Set button in the shortcuts window and press `key`.
fn rebind(h: &mut Harness, action: &str, key: Key, modifiers: Modifiers) {
    h.click(egui::Id::new(format!("ff-shortcut-set-{action}")));
    h.press(key, modifiers);
    settle(h);
}

#[test]
fn a_shortcut_is_rebound_by_pressing_the_new_chord_and_the_old_one_stops() {
    use crate::app::Tool;
    let (mut h, _) = seeded();
    settle(&mut h);
    open_shortcuts(&mut h);
    rebind(&mut h, "razor-tool", Key::R, Modifiers::NONE);

    h.press(Key::C, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Selection, "C is no longer the Razor key");
    h.press(Key::R, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Razor, "R is");
}

#[test]
fn a_chord_another_action_uses_is_refused_and_nothing_runs_while_capturing() {
    use crate::app::Tool;
    let (mut h, _) = seeded();
    settle(&mut h);
    open_shortcuts(&mut h);
    rebind(&mut h, "razor-tool", Key::K, Modifiers::COMMAND);
    assert!(h.app.status.contains("Add Edit"), "the refusal names the action that has the chord: {}", h.app.status);
    assert_eq!(video_clips(&h.app), 1, "Ctrl+K was captured, not run as Add Edit");

    h.press(Key::C, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Razor, "the Razor tool kept its key");
}

#[test]
fn escape_cancels_a_capture_and_reset_restores_every_default() {
    use crate::app::Tool;
    let (mut h, _) = seeded();
    settle(&mut h);
    open_shortcuts(&mut h);

    rebind(&mut h, "razor-tool", Key::Escape, Modifiers::NONE);
    h.press(Key::C, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Razor, "Escape left C bound");

    rebind(&mut h, "selection-tool", Key::S, Modifiers::NONE);
    h.press(Key::S, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Selection, "S selects after the rebind");
    h.press(Key::C, Modifiers::NONE);
    h.press(Key::V, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Razor, "V no longer selects");

    h.click(egui::Id::new("ff-shortcuts-reset"));
    settle(&mut h);
    h.press(Key::V, Modifiers::NONE);
    assert_eq!(h.app.tool, Tool::Selection, "Reset gave V back to the Selection tool");
}

#[test]
fn a_rebound_shortcut_is_saved_to_keymap_json_and_used_on_the_next_start() {
    use crate::keymap::{Action, Binding};
    let path = scratch("keymap-saved").join("keymap.json");
    let (mut h, _) = seeded();
    h.app.load_keymap(path.clone());
    settle(&mut h);
    open_shortcuts(&mut h);
    rebind(&mut h, "razor-tool", Key::R, Modifiers::NONE);
    assert!(path.exists(), "the rebind was written to keymap.json");

    let mut app = App::new();
    app.load_keymap(path);
    let chords: Vec<String> = app.keymap.bindings_for(Action::RazorTool).map(Binding::label).collect();
    assert_eq!(chords, vec!["R".to_string()], "a fresh start uses the saved chord");
    assert!(app.keymap.bindings_for(Action::SelectionTool).any(|b| b.key == Key::V), "the other shortcuts are unchanged");
}

#[test]
fn a_corrupt_keymap_file_falls_back_to_the_defaults_with_a_notice_and_is_kept() {
    let folder = scratch("keymap-corrupt");
    let path = folder.join("keymap.json");
    let kept = folder.join("keymap.json.corrupt");
    for (case, text) in [
        ("not json", "{ this is not json"),
        ("an unknown action", r#"{"version": 1, "bindings": [{"action": "fly", "key": "F"}]}"#),
        ("a shared chord", r#"{"version": 1, "bindings": [{"action": "undo", "key": "Z"}, {"action": "redo", "key": "Z"}]}"#),
    ] {
        std::fs::write(&path, text).expect("write the bad keymap");
        let _ = std::fs::remove_file(&kept);
        let mut app = App::new();
        app.load_keymap(path.clone());
        assert_eq!(app.keymap, crate::keymap::Keymap::defaults(), "{case}: the defaults are used");
        assert!(app.status.contains("keymap file could not be used"), "{case}: a notice says so: {}", app.status);
        assert!(!path.exists() && kept.exists(), "{case}: the bad file is kept beside it as .corrupt");
        assert_eq!(std::fs::read_to_string(&kept).expect("read the kept file"), text, "{case}: kept byte for byte");
    }
}
