//! The application state: the editing engine's session owns the editing
//! project (every edit is a real, undoable engine command), the compositing
//! compositions live beside it, and the workspaces sit on top. Playback runs
//! on the audio clock when a sound device exists, the wall clock otherwise.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use filmcraft_engine::{EditorState, Session};
use filmcraft_project::{BinId, ClipId, ItemId, ItemKind, Project};
use filmcraft_render::SourceProvider;
use filmcraft_time::{FrameRate, Tick, TimeRange};
use frameforge_bridge::{Composition, FFPROJ_SCHEMA, FrameForgeProject, ProjectSources};

use crate::audio::Player;
use crate::export::ExportState;
use crate::history::{CompositionStep, EditHistory, undo_top};
use crate::previews::MediaPreviews;
use crate::ui;

/// The workspaces, in the order the design's tab strip uses. Editing, Effects,
/// Color and Audio are the original engine workspaces; Compositing, Text &
/// Graphics and Masking are first-class screens over the same document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Workspace {
    Edit,
    Effects,
    Color,
    Audio,
    Compositing,
    Text,
    Masking,
    Export,
}

impl Workspace {
    /// Every workspace, in tab order.
    pub const ALL: [Workspace; 8] = [
        Workspace::Edit,
        Workspace::Effects,
        Workspace::Color,
        Workspace::Audio,
        Workspace::Compositing,
        Workspace::Text,
        Workspace::Masking,
        Workspace::Export,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Workspace::Edit => "Editing",
            Workspace::Effects => "Effects",
            Workspace::Color => "Color",
            Workspace::Audio => "Audio",
            Workspace::Compositing => "Compositing",
            Workspace::Text => "Text & Graphics",
            Workspace::Masking => "Masking",
            Workspace::Export => "Export",
        }
    }
}

/// The project browser's tabs. All three are real document views: media from
/// the editing project, sequence markers, and the combined undo history.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProjectTab {
    Media,
    Markers,
    History,
}

/// The right-hand inspector's tabs in the editing workspace.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    Controls,
    Metadata,
}

pub const TOP_H: f32 = 60.0;
pub const STATUS_H: f32 = 24.0;

pub const SEQUENCE_RATE: FrameRate = FrameRate::FPS_24;
pub const SEQUENCE_W: u32 = 1280;
pub const SEQUENCE_H: u32 = 720;

/// What a click or drag in the timeline does (T96).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    /// Clicks select, drags move and trim.
    #[default]
    Selection,
    /// A click on a clip cuts it, and what it is linked to, at the pointer.
    Razor,
}

/// An in-progress timeline drag, applied through an engine command on
/// release (one undo step per gesture). `last_x` tracks the pointer during
/// the drag for the ghost preview and the final delta.
pub enum TimelineDrag {
    Move {
        clip: ClipId,
        track: filmcraft_project::TrackId,
        grab_x: f32,
        origin: Tick,
        last_x: f32,
    },
    Trim {
        clip: ClipId,
        edge: &'static str,
        grab_x: f32,
        last_x: f32,
    },
    /// A transition being dragged by one edge (`Some("in")` / `Some("out")`)
    /// or by its body (`None`, which moves it over the cut).
    Transition {
        transition: u64,
        edge: Option<&'static str>,
        grab_x: f32,
        last_x: f32,
    },
    /// A caption cue being dragged: its body (`None`) moves it, an edge
    /// (`Some("in")` / `Some("out")`) trims it. The engine's `captions.move`
    /// and `captions.trim` commit it on release, one undo step per gesture.
    Caption {
        caption: u64,
        edge: Option<&'static str>,
        grab_x: f32,
        last_x: f32,
    },
}

pub struct App {
    /// The editing engine session: owns the editing project, the command
    /// registry, and the undo history. Every project-changing action the
    /// shell performs goes through [`Session::execute`].
    pub session: Session,
    /// The compositing compositions, keyed by media item — the bridge's half
    /// of the document (`.ffproj`).
    pub compositions: HashMap<ItemId, Composition>,
    pub path: Option<PathBuf>,
    pub dirty: bool,
    /// Bumped on every edit; the monitor cache keys on it.
    pub revision: u64,
    sources: Option<ProjectSources>,
    /// Timeline and composition edits in one chronological undo/redo order.
    pub history: EditHistory,

    pub workspace: Workspace,
    pub playhead: Tick,
    pub playing: bool,
    /// Wall-clock playback (no audio device, or playback not started yet).
    pub last: Option<Instant>,
    pub zoom: f32,
    /// Snap clip and caption gestures to every whole second, on top of the
    /// engine's own targets. An editor preference: never saved, never undoable.
    pub snap_grid: bool,
    /// The timeline tool (T96).
    pub tool: Tool,
    pub selection: Option<ClipId>,
    /// The media item selected in the project panel (the Insert/Overwrite source).
    pub bin_selection: Option<ItemId>,
    /// The cached Source-monitor texture and what it was rendered from.
    pub source_monitor: Option<SourceMonitor>,
    /// Source-monitor playback. With sound the Source playhead follows the
    /// audio clock (the shared output stream); without it a wall clock stands in.
    pub source_playing: bool,
    pub source_last: Option<Instant>,
    /// True while the shared audio stream drives Source playback.
    pub source_audio: bool,
    /// The Source playhead when the audio clock started, so `player.position()`
    /// (elapsed device frames) lands on real source time.
    pub source_clock_start: Tick,
    pub seq: Option<ItemId>,
    pub status: String,
    pub export: ExportState,
    pub monitor: Option<Monitor>,
    pub effects_item: Option<ItemId>,
    pub selected_effect: Option<usize>,
    pub effect_search: String,
    /// The marker-name field in the timeline header (T10 marker editing).
    pub marker_name: String,
    /// The marker-comment field in the timeline header.
    pub marker_comment: String,
    /// Marker length in frames (0 = point marker) for the marker editor.
    pub marker_duration_frames: u32,
    /// Marker colour for the marker editor.
    pub marker_color: filmcraft_project::Label,
    /// Transition length applied by Dissolve/Crossfade and edited by Update Transition.
    pub transition_frames: u32,
    /// Where the transition sits relative to the cut (center by default).
    pub transition_align: filmcraft_project::TransitionAlign,
    /// Each workspace's dock layout, made from its default on first show
    /// (session state; saved layouts are a later step).
    pub layouts: HashMap<Workspace, crate::dock::Node>,
    /// Where the layouts persist (`layouts.json`); `None` keeps them for the
    /// session only, as a fresh `App` (and every test) does until
    /// [`App::load_layouts`] names a file.
    pub layouts_path: Option<PathBuf>,
    /// The user's named layouts (View > Save Layout As / Load Layout).
    pub saved_layouts: Vec<crate::layouts::SavedLayout>,
    /// The name typed into View > Save Layout As.
    pub layout_name_draft: String,
    /// Where the keymap is saved; `None` in tests that never load one.
    pub keymap_path: Option<PathBuf>,
    /// Edit > Keyboard Shortcuts is open (T97).
    pub shortcuts_open: bool,
    /// The action whose new chord the next key press sets.
    pub shortcut_capture: Option<crate::keymap::Action>,
    pub project_tab: ProjectTab,
    pub inspector_tab: InspectorTab,
    pub media_search: String,
    /// The bin the media browser is showing; `None` is the project root.
    pub media_bin: Option<BinId>,
    /// The name typed into the media browser's new-bin field.
    pub new_bin_name: String,
    /// The tag the media browser is filtering by, if any.
    pub media_tag_filter: Option<String>,
    /// The selected item's tags as typed, and which item the draft belongs to.
    pub media_tags_draft: String,
    pub media_tags_for: Option<ItemId>,
    /// Thumbnails and audio waveforms, made on background threads and bounded.
    pub previews: MediaPreviews,
    /// Media files the last offline scan could not find (the badge and the
    /// relink dialog read this; the engine owns the scan itself).
    pub offline_rows: Vec<crate::relink::MissingRow>,
    /// The floating Link Media dialog, when one is open.
    pub relink: Option<crate::relink::RelinkDialog>,
    /// The floating timeline marker list, when one is open.
    pub marker_list: Option<crate::edit::MarkerList>,
    /// The floating Speed / Duration dialog, when one is open.
    pub speed: Option<crate::speed::SpeedDialog>,
    /// The floating Transition browser, when one is open.
    pub transitions: Option<crate::transitions::TransitionBrowser>,
    /// The floating Caption editor, when one is open.
    pub captions: Option<crate::captions::CaptionEditor>,
    /// The graphic clip selected in the Text & Graphics workspace.
    pub graphics_clip: Option<ClipId>,
    /// The layer index selected inside that graphic clip.
    pub graphics_layer: usize,
    /// The text draft for the Text & Graphics and Compositing workspaces.
    pub text_draft: String,
    /// Point size for a new text layer.
    pub text_size: f32,
    /// Feather, opacity and inversion for the next mask.
    pub mask_feather: f32,
    pub mask_opacity: f32,
    pub mask_inverted: bool,
    pub mask_name: String,
    /// The comp layer selected in the Compositing workspace.
    pub comp_layer: usize,
    pub player: Player,
    /// The wall-clock position when audio playback fell back.
    pub wall_start: Option<Tick>,
    /// An in-progress timeline drag (move or trim).
    pub timeline_drag: Option<TimelineDrag>,
    /// The selected FilmCraft effect of the Color workspace's clip.
    pub color_effect: Option<usize>,
    /// The Color workspace's text drafts, one per editable parameter: the
    /// document value each was loaded from and the text being typed.
    pub color_drafts: crate::color::Drafts,
    /// The Effects workspace's text drafts, kept apart from the Color
    /// workspace's: the two panels index different effect lists.
    pub effect_drafts: crate::color::Drafts,
    /// The Color workspace's open choice list, if one is expanded under a row.
    pub color_choice_open: Option<crate::color::ChoiceOpen>,
    /// The colour row waiting for a click on the program monitor: the
    /// eyedropper writes the pixel under the pointer back to that parameter.
    pub color_pick: Option<crate::color::PickTarget>,
    /// Whether the program monitor shows the frame's alpha as greyscale
    /// instead of the picture (the matte preview). Session state only.
    pub show_alpha: bool,
    /// The Roto AI (XMem) panel: runtime fields, consent, the verified runtime
    /// and at most one running job. Session state only — never saved.
    pub roto: crate::roto::RotoState,
    /// The model-independent rotoscoping engine panel: backend choice, the model
    /// manager and the runtime report. Session state only.
    pub roto_engine: crate::roto_engine::RotoEngineState,
    /// The keyboard map every shortcut is read through.
    pub keymap: crate::keymap::Keymap,
    /// When the last recovery autosave was written (shown in the status bar).
    pub autosaved_at: Option<Instant>,
    /// Throttles autosave writes.
    last_autosave: Instant,
}

/// The cached program-monitor texture and what it was rendered from.
pub struct Monitor {
    pub texture: egui::TextureHandle,
    /// The same pixels the texture was uploaded from, kept so a workspace can
    /// sample them (the Color workspace's eyedropper).
    pub image: egui::ColorImage,
    pub frame: i64,
    pub revision: u64,
    pub seq: ItemId,
    pub size: (u32, u32),
    /// Whether this texture was rendered with the caption burn-in on, so the
    /// preview shows the styled cues export would ship.
    pub captions: bool,
    /// Whether this texture is the alpha (matte) view rather than the picture.
    pub alpha: bool,
}

/// The cached Source-monitor texture and what it was rendered from.
pub struct SourceMonitor {
    pub texture: egui::TextureHandle,
    pub item: ItemId,
    pub time: Tick,
    pub size: (u32, u32),
}

impl App {
    pub fn new() -> App {
        App::from_parts(Project::new("Untitled"), HashMap::new(), None, "Ready")
    }

    /// Build the app around an editing project (from a `.ffproj` or fresh).
    pub fn from_parts(project: Project, compositions: HashMap<ItemId, Composition>, path: Option<PathBuf>, status: &str) -> App {
        let mut session = Session::default();
        session.project = Arc::new(project);
        let seq = session.project.sequences().next().map(|it| it.id);
        session.state.active_sequence = seq;
        // Premiere-like default: ripple edits move sequence markers too. It is
        // editor state (not saved in the document) and the toolbar can turn it off.
        session.state.ripple_sequence_markers = true;
        let mut app = App {
            session,
            compositions,
            path,
            dirty: false,
            revision: 0,
            sources: None,
            history: EditHistory::new(),
            workspace: Workspace::Edit,
            playhead: Tick::ZERO,
            playing: false,
            last: None,
            zoom: 120.0,
            snap_grid: false,
            tool: Tool::Selection,
            selection: None,
            bin_selection: None,
            seq,
            status: status.to_string(),
            export: ExportState { include_audio: true, ..Default::default() },
            monitor: None,
            source_monitor: None,
            source_playing: false,
            source_last: None,
            source_audio: false,
            source_clock_start: Tick::ZERO,
            effects_item: None,
            selected_effect: None,
            effect_search: String::new(),
            marker_name: String::new(),
            marker_comment: String::new(),
            marker_duration_frames: 0,
            marker_color: filmcraft_project::Label::Green,
            transition_frames: 12,
            transition_align: filmcraft_project::TransitionAlign::CenterAtCut,
            layouts: HashMap::new(),
            layouts_path: None,
            saved_layouts: Vec::new(),
            layout_name_draft: String::new(),
            keymap_path: None,
            shortcuts_open: false,
            shortcut_capture: None,
            project_tab: ProjectTab::Media,
            inspector_tab: InspectorTab::Controls,
            media_search: String::new(),
            media_bin: None,
            new_bin_name: String::new(),
            media_tag_filter: None,
            media_tags_draft: String::new(),
            media_tags_for: None,
            previews: MediaPreviews::new(),
            offline_rows: Vec::new(),
            relink: None,
            marker_list: None,
            speed: None,
            transitions: None,
            captions: None,
            graphics_clip: None,
            graphics_layer: 0,
            text_draft: String::new(),
            text_size: 100.0,
            mask_feather: 10.0,
            mask_opacity: 100.0,
            mask_inverted: false,
            mask_name: String::new(),
            comp_layer: 0,
            player: Player::new(),
            wall_start: None,
            timeline_drag: None,
            color_effect: None,
            color_drafts: crate::color::Drafts::default(),
            effect_drafts: crate::color::Drafts::default(),
            color_choice_open: None,
            color_pick: None,
            show_alpha: false,
            roto: crate::roto::RotoState::default(),
            roto_engine: crate::roto_engine::RotoEngineState::default(),
            keymap: crate::keymap::Keymap::defaults(),
            autosaved_at: None,
            last_autosave: Instant::now(),
        };
        // One scan per project open: opening is where media goes missing, and
        // the badge and the dialog read what it found. Journal-free, so it
        // neither dirties the document nor enters the undo history.
        app.refresh_offline();
        app
    }

    /// Run the engine's missing-media scan and cache the rows the dialog and
    /// the badge read. Called when a project opens and after a relink.
    pub fn refresh_offline(&mut self) {
        let rows = match self.session.execute("media.findMissing", serde_json::json!({})) {
            Ok(value) => value
                .get("missing")
                .and_then(serde_json::Value::as_array)
                .map(|rows| rows.iter().filter_map(crate::relink::MissingRow::from_json).collect())
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        self.offline_rows = rows;
    }

    /// True when any file the project names is missing or offline: the badge
    /// and the media browser's Relink button appear while this is true.
    pub fn has_offline_media(&self) -> bool {
        !self.offline_rows.is_empty()
    }

    /// The whole document (editing project + compositions), for save, export
    /// and the bridge builders.
    pub fn document(&self) -> FrameForgeProject {
        FrameForgeProject { schema: FFPROJ_SCHEMA, project: (*self.session.project).clone(), compositions: self.compositions.clone() }
    }

    /// Run an engine command; on success the document changed (the monitor
    /// and sources rebuild).
    pub fn execute(&mut self, id: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        let top = undo_top(&self.session);
        let result = self.session.execute(id, params).map_err(|e| e.to_string())?;
        self.history.note_project_step(&self.session, top);
        self.mark_dirty();
        Ok(result)
    }

    /// Apply a custom, undoable project edit and keep the combined history in
    /// step. The engine still owns the whole-project snapshot.
    pub fn edit_project<R>(
        &mut self,
        label: &str,
        f: impl FnOnce(&mut Project, &mut EditorState) -> filmcraft_engine::Result<R>,
    ) -> filmcraft_engine::Result<R> {
        let top = undo_top(&self.session);
        let result = self.session.edit(label, f)?;
        self.history.note_project_step(&self.session, top);
        self.mark_dirty();
        Ok(result)
    }

    /// Like [`App::edit_project`], but consecutive calls with the same `key`
    /// share one undo step. A drag applies one edit per frame while the pointer
    /// moves; this is what makes the whole gesture one Ctrl+Z.
    pub fn edit_project_merged<R>(
        &mut self,
        label: &str,
        key: &str,
        f: impl FnOnce(&mut Project, &mut EditorState) -> filmcraft_engine::Result<R>,
    ) -> filmcraft_engine::Result<R> {
        let top = undo_top(&self.session);
        let result = self.session.edit_merged(label, key, f)?;
        self.history.note_project_step(&self.session, top);
        self.mark_dirty();
        Ok(result)
    }

    /// Record a composition edit that has already been applied to
    /// `self.compositions`. On failure the previous state is put back, so the
    /// document and the history can never disagree.
    pub fn record_comp_change(&mut self, item: ItemId, before: Option<Composition>, after: Option<Composition>, gesture: u64) {
        let rollback = before.clone();
        match self.history.record_composition(&mut self.session, item, before, after, gesture) {
            Ok(()) => self.mark_dirty(),
            Err(e) => {
                match rollback {
                    Some(composition) => {
                        self.compositions.insert(item, composition);
                    }
                    None => {
                        self.compositions.remove(&item);
                    }
                }
                self.status = e.to_string();
                self.mark_dirty();
            }
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.revision = self.revision.wrapping_add(1);
        self.sources = None;
    }

    /// The project and the built sources together: the render path needs
    /// both, and this keeps the borrow in one place.
    pub fn with_sources<R>(&mut self, f: impl FnOnce(&Project, &ProjectSources) -> R) -> Option<R> {
        if self.sources.is_none() {
            self.sources = ProjectSources::build_from(&self.session.project, &self.compositions).ok();
        }
        let Some(sources) = &self.sources else { return None };
        Some(f(&self.session.project, sources))
    }

    /// A clone of the built sources, for the audio worker.
    pub fn built_sources(&mut self) -> Option<ProjectSources> {
        if self.sources.is_none() {
            self.sources = ProjectSources::build_from(&self.session.project, &self.compositions).ok();
        }
        self.sources.clone()
    }

    /// Ask the preview workers for the pictures and envelopes a panel is about
    /// to draw. Only the named items are read, only the previews the item can
    /// have, and each one at most once; the answers arrive through
    /// [`MediaPreviews::poll`] on a later frame.
    pub fn request_previews(&mut self, items: &[ItemId]) {
        let wanted: Vec<(ItemId, bool, bool)> = items
            .iter()
            .filter_map(|id| {
                let item = self.session.project.items.get(id)?;
                let ItemKind::Media(clip) = &item.kind else { return None };
                let video = clip.info.video.is_some();
                let audio = clip.info.has_audio();
                self.previews.needs(*id, video, audio).then_some((*id, video, audio))
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let Some(sources) = self.built_sources() else { return };
        for (id, video, audio) in wanted {
            let duration = match self.session.project.items.get(&id).map(|item| &item.kind) {
                Some(ItemKind::Media(clip)) => clip.info.duration,
                _ => continue,
            };
            let Some(source) = sources.source(id) else { continue };
            if video {
                self.previews.request_thumbnail(id, Arc::clone(&source), duration);
            }
            if audio {
                self.previews.request_waveform(id, source, duration);
            }
        }
    }

    pub fn new_project(&mut self) {
        if !self.confirm_discard() {
            return;
        }
        let mut app = App::from_parts(Project::new("Untitled"), HashMap::new(), None, "New project");
        if let Err(e) =
            app.execute("file.newSequence", serde_json::json!({"name": "Main", "width": SEQUENCE_W, "height": SEQUENCE_H, "fps": 24, "video": 2, "audio": 2}))
        {
            app.status = e;
        }
        *self = app;
    }

    pub fn open(&mut self, path: PathBuf) {
        if !self.confirm_discard() {
            return;
        }
        // A newer autosave belongs to this project: offer the work a crash left
        // behind instead of silently discarding it. If the project file itself
        // is unreadable, the autosave is the only good copy and is loaded
        // directly (with the error reported).
        let recovery = frameforge_bridge::autosave::newer_than(&path);
        let loaded = match FrameForgeProject::load(&path) {
            Ok(doc) => (doc, None),
            Err(e) => match recovery.as_ref().and_then(|_| frameforge_bridge::autosave::load(&path).ok()) {
                Some(recovered) => (recovered, Some(e.to_string())),
                None => {
                    self.status = format!("{e}");
                    return;
                }
            },
        };
        let (doc, project_error) = loaded;
        *self = App::from_parts(doc.project, doc.compositions, Some(path.clone()), "Project opened");
        if let Some(why) = project_error {
            self.status = format!("Project file unreadable ({why}); recovered the autosave. Save to keep it.");
            self.dirty = true;
            self.autosaved_at = Some(Instant::now());
            return;
        }
        if recovery.is_none() {
            return;
        }
        let recover = rfd::MessageDialog::new()
            .set_title("Recover unsaved changes?")
            .set_description("A newer autosave exists for this project (it was written after the last save). Recover the unsaved changes?")
            .set_buttons(rfd::MessageButtons::YesNo)
            .set_level(rfd::MessageLevel::Info)
            .show()
            == rfd::MessageDialogResult::Yes;
        if recover {
            match frameforge_bridge::autosave::load(&path) {
                Ok(recovered) => {
                    *self = App::from_parts(recovered.project, recovered.compositions, Some(path), "Recovered autosaved changes — Save to keep them");
                    self.dirty = true;
                    self.autosaved_at = Some(Instant::now());
                }
                Err(e) => self.status = format!("Project opened; the autosave could not be read: {e}"),
            }
        } else if let Err(e) = frameforge_bridge::autosave::clear(&path) {
            self.status = format!("Project opened; the selected autosave could not be removed: {e}");
        } else {
            self.status = "Project opened; the autosave was discarded".to_string();
        }
    }

    pub fn save(&mut self) {
        let Some(path) = self.doc_path_or_pick() else { return };
        match self.document().save(&path) {
            Ok(()) => {
                self.path = Some(path.clone());
                self.dirty = false;
                let _ = frameforge_bridge::autosave::clear(&path);
                self.autosaved_at = None;
                self.last_autosave = Instant::now();
                self.status = "Project saved".to_string();
            }
            Err(e) => self.status = format!("{e}"),
        }
    }

    /// Whether the window's close request must be cancelled. The confirmation
    /// is a parameter so the decision table is testable without a dialog.
    fn close_guard(&mut self, close_requested: bool, confirm: fn(&mut App) -> bool) -> bool {
        close_requested && self.dirty && !confirm(self)
    }

    /// The close-button guard: offer to save, discard, or keep editing. A
    /// clean project closes without a prompt.
    fn confirm_close(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        match rfd::MessageDialog::new()
            .set_title("Unsaved changes")
            .set_description("Save changes before closing?\n\nYes saves the project, No discards it, Cancel keeps editing.")
            .set_buttons(rfd::MessageButtons::YesNoCancel)
            .set_level(rfd::MessageLevel::Warning)
            .show()
        {
            rfd::MessageDialogResult::Yes => {
                self.save();
                // The Save dialog may have been cancelled or the write may
                // have failed; only close once the document is clean.
                !self.dirty
            }
            rfd::MessageDialogResult::No => true,
            _ => false,
        }
    }

    /// The unsaved-changes guard in front of New/Open. A clean project never
    /// prompts.
    fn confirm_discard(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        rfd::MessageDialog::new()
            .set_title("Unsaved changes")
            .set_description("The current project has unsaved changes. Discard them?")
            .set_buttons(rfd::MessageButtons::YesNo)
            .set_level(rfd::MessageLevel::Warning)
            .show()
            == rfd::MessageDialogResult::Yes
    }

    /// Write a recovery autosave at most every 20 s while the document is
    /// dirty. Only saved projects are autosaved (an untitled project has no
    /// stable sidecar path); the unsaved-changes guard covers that case.
    fn maybe_autosave(&mut self) {
        const INTERVAL: Duration = Duration::from_secs(20);
        if !self.dirty {
            return;
        }
        let Some(path) = self.path.clone() else { return };
        if self.last_autosave.elapsed() < INTERVAL {
            return;
        }
        self.last_autosave = Instant::now();
        match frameforge_bridge::autosave::write(&self.document(), &path) {
            Ok(_) => self.autosaved_at = Some(Instant::now()),
            Err(e) => self.status = format!("Autosave failed: {e}"),
        }
    }

    fn doc_path_or_pick(&mut self) -> Option<PathBuf> {
        if let Some(path) = self.path.clone() {
            return Some(path);
        }
        self.pick_save_path()
    }

    fn pick_save_path(&mut self) -> Option<PathBuf> {
        rfd::FileDialog::new().add_filter("FrameForge Pro project", &["ffproj"]).set_file_name("project.ffproj").save_file()
    }

    pub fn save_as(&mut self) {
        let Some(path) = self.pick_save_path() else { return };
        match self.document().save(&path) {
            Ok(()) => {
                self.path = Some(path.clone());
                self.dirty = false;
                let _ = frameforge_bridge::autosave::clear(&path);
                self.autosaved_at = None;
                self.last_autosave = Instant::now();
                self.status = "Project saved".to_string();
            }
            Err(e) => self.status = format!("{e}"),
        }
    }

    /// The active sequence, if the project has one.
    pub fn sequence_id(&self) -> Option<ItemId> {
        self.seq.or_else(|| self.session.project.sequences().next().map(|it| it.id))
    }

    /// The active sequence's project-item name, if any. `Sequence` itself has no
    /// name: the label lives on the owning `ProjectItem`.
    pub fn sequence_name(&self) -> Option<&str> {
        let id = self.sequence_id()?;
        self.session.project.items.get(&id).map(|it| it.name.as_str())
    }

    /// The active sequence, read-only.
    pub fn sequence(&self) -> Option<&filmcraft_project::Sequence> {
        let id = self.sequence_id()?;
        self.session.project.items.get(&id).and_then(|it| it.as_sequence())
    }

    /// The active sequence's frame rate (the project default before one exists).
    pub fn sequence_rate(&self) -> FrameRate {
        self.sequence().map(|s| s.settings.frame_rate).unwrap_or(SEQUENCE_RATE)
    }

    /// The timeline range of one clip in the active sequence.
    pub fn clip_range(&self, clip: ClipId) -> Option<TimeRange> {
        let s = self.sequence()?;
        for track in s.video_tracks.iter().chain(&s.audio_tracks) {
            for item in &track.items {
                if item.id == clip {
                    return Some(TimeRange::new(item.start, item.duration));
                }
            }
        }
        None
    }

    /// The sequence's duration (its last clip's end), or zero.
    pub fn sequence_end(&self) -> Tick {
        self.sequence()
            .map(|s| {
                let mut end = Tick::ZERO;
                for track in s.video_tracks.iter().chain(&s.audio_tracks) {
                    for item in &track.items {
                        end = end.max(item.start + item.duration);
                    }
                }
                end
            })
            .unwrap_or_default()
    }

    /// SMPTE-ish timecode of the playhead at the sequence's rate.
    pub fn timecode(&self) -> String {
        let rate = self.sequence().map(|s| s.settings.frame_rate).unwrap_or(SEQUENCE_RATE);
        let total = rate.frame_at(self.playhead);
        let fps = rate.as_f64().round().max(1.0) as i64;
        format!("{}:{:02}:{:02}:{:02}", total / (fps * 3600), (total / (fps * 60)) % 60, (total / fps) % 60, total % fps)
    }

    /// The selected clip, if the selection still names one.
    pub fn selected_clip(&self) -> Option<(ClipId, ItemId)> {
        let selected = self.selection?;
        let s = self.sequence()?;
        for track in s.video_tracks.iter().chain(&s.audio_tracks) {
            for item in &track.items {
                if item.id == selected {
                    return Some((item.id, item.item));
                }
            }
        }
        None
    }

    /// Delete the selected clip through the engine (undoable), naming the
    /// clip explicitly so no selection state is needed.
    pub fn delete_selected_clip(&mut self) {
        let Some((clip, _)) = self.selected_clip() else { return };
        match self.execute("edit.clear", serde_json::json!({"clips": [clip.0]})) {
            Ok(_) => self.status = "Clip removed".to_string(),
            Err(e) => self.status = e,
        }
        self.selection = None;
    }

    /// Undo / redo through the combined history: project steps are restored by
    /// the engine, composition steps by the snapshot that rides with them.
    pub fn undo(&mut self) {
        match self.history.undo(&mut self.session) {
            Some(undone) => {
                if let Some(step) = undone.step.as_ref() {
                    self.apply_composition_step(step, false);
                }
                self.status = format!("Undo {}", undone.label);
                self.after_history_change();
            }
            None => self.status = "Nothing to undo".to_string(),
        }
    }

    pub fn redo(&mut self) {
        match self.history.redo(&mut self.session) {
            Some(redone) => {
                if let Some(step) = redone.step.as_ref() {
                    self.apply_composition_step(step, true);
                }
                self.status = format!("Redo {}", redone.label);
                self.after_history_change();
            }
            None => self.status = "Nothing to redo".to_string(),
        }
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    fn apply_composition_step(&mut self, step: &CompositionStep, forward: bool) {
        let state = if forward { &step.after } else { &step.before };
        match state {
            Some(composition) => {
                self.compositions.insert(step.item, composition.clone());
            }
            None => {
                self.compositions.remove(&step.item);
            }
        }
    }

    /// A history jump rebuilt the document: invalidate the preview cache and
    /// drop selections that no longer point at something.
    fn after_history_change(&mut self) {
        self.mark_dirty();
        let effect_item = self.selected_clip().map(|(_, item)| item).or(self.effects_item);
        self.selection = None;
        if let Some(item) = self.effects_item
            && !self.session.project.items.contains_key(&item)
        {
            self.effects_item = None;
        }
        let effect_count = effect_item.and_then(|item| self.compositions.get(&item)).map_or(0, |composition| composition.effects.len());
        if self.selected_effect.is_some_and(|index| index >= effect_count) {
            self.selected_effect = None;
        }
    }

    /// Razor every track at the playhead (Add Edit, All Tracks).
    pub fn add_edit_all_tracks(&mut self) {
        match self.execute("sequence.addEditAllTracks", serde_json::json!({"time": self.playhead.0})) {
            Ok(_) => self.status = "Add Edit (all tracks)".to_string(),
            Err(e) => self.status = e,
        }
    }

    /// Adopt the layouts saved at `path` and persist to it from now on. A
    /// missing file is a first start. A file that is not a layouts file this
    /// build reads is moved aside to `<path>.corrupt`, the default layouts
    /// stay, and the status bar says so; a file that cannot be read at all
    /// is left alone and nothing is written over it this session.
    pub fn load_layouts(&mut self, path: PathBuf) {
        match crate::layouts::read(&path) {
            Ok(Some(file)) => {
                self.layouts = file.workspaces;
                self.saved_layouts = file.saved;
            }
            Ok(None) => {}
            Err(crate::layouts::ReadError::Invalid(why)) => {
                let mut kept = path.as_os_str().to_owned();
                kept.push(".corrupt");
                let kept = PathBuf::from(kept);
                self.status = match std::fs::rename(&path, &kept) {
                    Ok(()) => format!("The layouts file could not be used ({why}); using the default layouts. The old file is kept as {}", kept.display()),
                    Err(error) => format!("The layouts file could not be used ({why}); using the default layouts. It could not be moved aside ({error})"),
                };
            }
            Err(crate::layouts::ReadError::Io(why)) => {
                self.status = format!("The layouts file could not be read ({why}); using the default layouts for this session");
                return;
            }
        }
        self.layouts_path = Some(path);
    }

    /// Use the keymap at `path` and save changes there. A file that cannot
    /// be used is renamed `<path>.corrupt` and the defaults are used, with a
    /// notice; one that cannot be read is left alone and not written.
    pub fn load_keymap(&mut self, path: PathBuf) {
        match crate::keymap::read(&path) {
            Ok(Some(map)) => self.keymap = map,
            Ok(None) => {}
            Err(crate::keymap::ReadError::Invalid(why)) => {
                let mut kept = path.as_os_str().to_owned();
                kept.push(".corrupt");
                let kept = PathBuf::from(kept);
                self.status = match std::fs::rename(&path, &kept) {
                    Ok(()) => format!("The keymap file could not be used ({why}); using the default shortcuts. The old file is kept as {}", kept.display()),
                    Err(error) => format!("The keymap file could not be used ({why}); using the default shortcuts. It could not be moved aside ({error})"),
                };
            }
            Err(crate::keymap::ReadError::Io(why)) => {
                self.status = format!("The keymap file could not be read ({why}); using the default shortcuts for this session");
                return;
            }
        }
        self.keymap_path = Some(path);
    }

    /// Write the keymap, if there is a keymap file. A failure is reported.
    pub fn save_keymap(&mut self) {
        let Some(path) = self.keymap_path.clone() else { return };
        if let Err(error) = crate::keymap::write(&path, &self.keymap) {
            self.status = format!("Could not save the shortcuts ({error})");
        }
    }

    /// The chord pressed while the shortcuts window waited for `action`'s:
    /// Escape cancels; a chord another action answers is refused.
    pub(crate) fn finish_shortcut_capture(&mut self, action: crate::keymap::Action, key: egui::Key, held: egui::Modifiers) {
        self.shortcut_capture = None;
        if key == egui::Key::Escape {
            self.status = format!("{} keeps its shortcut", action.label());
            return;
        }
        let mods = crate::keymap::Mods::exact(held);
        let chord = crate::keymap::Binding { action, key, mods }.label();
        match self.keymap.rebind(action, key, mods) {
            Ok(()) => {
                self.status = format!("{} is now {chord}", action.label());
                self.save_keymap();
            }
            Err(other) => self.status = format!("{chord} is already {}; {} keeps its shortcut", other.label(), action.label()),
        }
    }

    /// The shortcuts window's Reset: every default chord back.
    pub(crate) fn reset_shortcuts(&mut self) {
        self.keymap = crate::keymap::Keymap::defaults();
        self.shortcut_capture = None;
        self.status = "Shortcuts reset to the defaults".to_string();
        self.save_keymap();
    }

    /// Write every workspace layout and the named layouts to the layouts
    /// file, if there is one. A failure is reported, never fatal.
    pub fn save_layouts(&mut self) {
        let Some(path) = self.layouts_path.clone() else { return };
        let file = crate::layouts::LayoutFile { workspaces: self.layouts.clone(), saved: self.saved_layouts.clone() };
        if let Err(error) = crate::layouts::write(&path, &file) {
            self.status = format!("Could not save the layouts ({error})");
        }
    }

    /// View > Reset Workspace: the current workspace's default layout.
    pub fn reset_workspace_layout(&mut self) {
        let workspace = self.workspace;
        self.layouts.insert(workspace, crate::dock::Node::default_for(workspace));
        self.status = format!("{} layout reset", workspace.label());
        self.save_layouts();
    }

    /// View > Panels on an open panel: take it out of the current workspace's
    /// layout. The last panel of a workspace stays.
    pub fn close_panel(&mut self, panel: crate::panels::PanelId) {
        let workspace = self.workspace;
        let root = self.layouts.entry(workspace).or_insert_with(|| crate::dock::Node::default_for(workspace));
        match crate::dock::close(root, panel) {
            Some(tree) => {
                *root = tree;
                self.status = crate::panels::closed_status(panel);
                self.save_layouts();
            }
            None => self.status = format!("{} is the last panel in {}; it stays open", panel.title(), workspace.label()),
        }
    }

    /// View > Panels on a closed panel: put it back where the workspace's
    /// default layout has it (T98).
    pub fn reopen_panel(&mut self, panel: crate::panels::PanelId) {
        let workspace = self.workspace;
        let default = crate::dock::Node::default_for(workspace);
        let root = self.layouts.entry(workspace).or_insert_with(|| default.clone());
        if let Some(tree) = crate::dock::reopen(root, &default, panel) {
            *root = tree;
            self.status = format!("{} reopened", panel.title());
            self.save_layouts();
        }
    }

    /// View > Save Layout As: keep the current workspace's layout under
    /// `name`, replacing a layout of the same name for that workspace.
    pub fn save_layout_as(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.status = "Name the layout first".to_string();
            return;
        }
        let workspace = self.workspace;
        let root = self.layouts.entry(workspace).or_insert_with(|| crate::dock::Node::default_for(workspace)).clone();
        let saved = crate::layouts::SavedLayout { name: name.to_string(), workspace, root };
        match self.saved_layouts.iter_mut().find(|other| other.name == name && other.workspace == workspace) {
            Some(other) => *other = saved,
            None => self.saved_layouts.push(saved),
        }
        self.status = format!("Layout \"{name}\" saved");
        self.save_layouts();
    }

    /// View > Load Layout: show the saved layout's workspace with that
    /// layout.
    pub fn load_saved_layout(&mut self, index: usize) {
        let Some(saved) = self.saved_layouts.get(index).cloned() else { return };
        self.layouts.insert(saved.workspace, saved.root);
        self.workspace = saved.workspace;
        self.status = format!("Layout \"{}\" loaded", saved.name);
        self.save_layouts();
    }

    pub(crate) fn toggle_playback(&mut self) {
        if self.sequence().is_some() {
            if self.playing {
                self.stop_playback();
            } else {
                self.playing = true;
                self.last = None;
                self.start_playback();
            }
        }
    }

    /// Switch the timeline tool; a drag in progress is dropped, so a tool
    /// change never finishes a gesture the old tool started.
    pub(crate) fn set_tool(&mut self, tool: Tool) {
        if self.tool != tool {
            self.timeline_drag = None;
        }
        self.tool = tool;
        self.status = match tool {
            Tool::Selection => "Selection tool".to_string(),
            Tool::Razor => "Razor tool: click a clip to cut it".to_string(),
        };
    }

    /// Step the Program playhead by whole sequence frames, clamped to the
    /// sequence. Used by the monitor transport and the arrow keys.
    pub(crate) fn step_playhead(&mut self, frames: i64) {
        let Some(seq) = self.sequence() else { return };
        let rate = seq.settings.frame_rate;
        let frame = rate.frame_at(self.playhead).saturating_add(frames).max(0);
        self.playhead = rate.tick_of(frame).min(self.sequence_end());
    }

    /// Put the playhead on a sequence frame. Used by the QC review list, so a
    /// flagged frame is one click away.
    pub(crate) fn goto_frame(&mut self, frame: i64) {
        let rate = self.sequence_rate();
        self.playhead = rate.tick_of(frame.max(0)).min(self.sequence_end());
        self.status = format!("Reviewing frame {frame}");
    }

    fn start_playback(&mut self) {
        let Some(seq) = self.sequence_id() else { return };
        // Program and Source share one output stream: starting Program takes it.
        if self.source_playing {
            crate::edit::source_stop(self);
        }
        let Some(sources) = self.built_sources() else {
            self.status = "Cannot build media sources".to_string();
            return;
        };
        let project = Arc::clone(&self.session.project);
        let start = self.playhead;
        let end = self.sequence_end();
        if end <= start {
            self.playhead = Tick::ZERO;
            return;
        }
        match self.player.play(project, sources, seq, start, end) {
            Ok(()) => {
                self.wall_start = None;
                self.status = "Playing".to_string();
            }
            Err(why) => {
                // No usable device: wall-clock playback, silently.
                self.wall_start = Some(self.playhead);
                self.status = format!("Playing (silent — {why})");
            }
        }
    }

    pub(crate) fn stop_playback(&mut self) {
        self.player.stop();
        self.playing = false;
        self.last = None;
        self.wall_start = None;
        self.status = "Stopped".to_string();
    }
}

impl Default for App {
    fn default() -> Self {
        App::new()
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.ui_frame(ui);
    }
}

impl App {
    /// One real frame of the application, with no `eframe::Frame`: the trait
    /// method above is a one-line wrapper, so tests can drive this exact path
    /// through `egui::Context::run_ui`.
    pub(crate) fn ui_frame(&mut self, ui: &mut egui::Ui) {
        // A close button or Alt+F4 must not discard a dirty document. eframe
        // delivers the request on this frame; CancelClose keeps the window
        // open, and saving first is offered in the dialog.
        let close_requested = ui.ctx().input(|i| i.viewport().close_requested());
        if self.close_guard(close_requested, App::confirm_close) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }

        // Thumbnails and waveforms are read on background threads; collect what
        // finished and keep repainting while anything is still in flight.
        self.previews.poll();
        if self.previews.is_busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Exports render on a worker thread; the queue advances here so a job
        // finishes and the next starts even while another workspace is open.
        crate::export::poll(self);
        if self.export.is_busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Playback: the audio clock drives the playhead when a stream runs;
        // otherwise the wall clock does.
        if self.playing {
            if self.wall_start.is_some() {
                let now = Instant::now();
                if let Some(last) = self.last.replace(now) {
                    let nanos = i64::try_from(now.duration_since(last).as_nanos()).unwrap_or(i64::MAX / 4);
                    self.playhead += Tick::from_units(nanos.min(i64::MAX / 8), 1_000_000_000);
                }
                let end = self.sequence_end();
                if self.playhead >= end {
                    self.playhead = end;
                    self.stop_playback();
                }
            } else {
                // Where Play started plus what the device has played (T96;
                // position() alone restarted the playhead from zero).
                self.playhead = self.player.clock();
                if self.playhead >= self.sequence_end() || self.player.is_finished() {
                    self.playhead = self.sequence_end();
                    self.stop_playback();
                }
            }
            ui.ctx().request_repaint();
        }

        // Source-monitor playback is a separate, video-only clock; it never
        // moves the Program monitor's playhead.
        crate::edit::source_tick(self);
        if self.source_playing {
            ui.ctx().request_repaint();
        }

        // Shortcuts come from the keymap (T91): Space, undo/redo, delete,
        // add-edit and save are live everywhere; the marker, Source, nudge and
        // transition keys are Edit-workspace only and stand down while a text
        // field has focus (they would otherwise fire while typing). Every fired
        // action runs through the one dispatcher the menus will share.
        // While the shortcuts window waits for a chord (T97), the next key
        // press is that chord and nothing is dispatched.
        if let Some(action) = self.shortcut_capture {
            let chord = ui.ctx().input(|i| {
                i.events.iter().find_map(|event| match event {
                    egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                    _ => None,
                })
            });
            if let Some((key, held)) = chord {
                self.finish_shortcut_capture(action, key, held);
            }
        } else {
            let edit_keys_live = self.workspace == Workspace::Edit && !ui.ctx().egui_wants_keyboard_input();
            let fired = ui.ctx().input(|i| self.keymap.fired_by(i, edit_keys_live));
            for action in fired {
                crate::actions::dispatch(self, action);
            }
        }

        // Recovery autosave (throttled; only for saved, dirty projects).
        self.maybe_autosave();

        // Adopt a finished roto job (its thread never touches the App).
        self.roto.poll();
        // Watch the model manager's download, if one is running, and adopt a
        // finished backend run.
        self.roto_engine.poll();
        self.roto_engine.poll_run();
        // A finished selection paints its mask into the frame-0 canvas; the
        // worker never touches the App.
        if let Some(result) = self.roto_engine.poll_selection() {
            match result {
                Ok(outcome) => {
                    let (width, height) = (outcome.width, outcome.height);
                    // Best effort: the frame is a backdrop for the prompts, and a
                    // frame that will not load must not cost the mask.
                    if let Some(frame) = &outcome.frame {
                        let _ = self.roto.set_frame_image(frame);
                    }
                    if self.roto.set_canvas(&outcome.coverage) {
                        self.status = if outcome.cached {
                            format!("Selection mask reused from the cache ({width}x{height})")
                        } else {
                            format!("Selection mask adopted into the canvas ({width}x{height})")
                        };
                        self.roto.job_error = None;
                    } else {
                        self.roto.job_error =
                            Some(format!("the selection mask is {width}x{height}, which is not the canvas size; set the working size to match and run again"));
                    }
                }
                Err(error) => self.roto.job_error = Some(error),
            }
        }

        let full = ui.max_rect();
        let top = egui::Rect::from_min_size(full.min, egui::vec2(full.width(), TOP_H));
        let status = egui::Rect::from_min_max(egui::pos2(full.min.x, full.max.y - STATUS_H), full.max);
        let body = egui::Rect::from_min_max(egui::pos2(full.min.x, top.max.y), egui::pos2(full.max.x, status.min.y));

        // The panic hook (upstream's rule): a fault in one panel must never
        // close the app or lose the document — catch it, keep the session,
        // say what happened. It is a safety net, not a substitute for the
        // engine crates' never-crash rules.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.top_bar(ui, top);
            match self.workspace {
                // Effects and Color keep a workspace-wide empty state, Effects
                // its undo gesture, and Text its graphic pick; the rest are
                // plain dock layouts (T93).
                Workspace::Effects => crate::effects::show(self, ui, body),
                Workspace::Color => crate::color::show(self, ui, body),
                Workspace::Text => crate::graphics::show(self, ui, body),
                workspace => crate::panels::show_layout(self, ui, workspace, body),
            }
            self.status_bar(ui, status);
            // The Link Media dialog floats over whatever workspace is showing,
            // so a missing file can be reconnected without leaving the edit.
            crate::relink::show(self, ui);
            // The marker list floats the same way: it can stay open while the
            // playhead moves and clips are edited underneath it.
            crate::edit::marker_list_window(self, ui);
            // Speed / Duration edits the selected clip, so it floats over the
            // timeline it changes.
            crate::speed::show(self, ui);
            // The Transition browser applies at the selected edit, so it floats
            // over the timeline the same way.
            crate::transitions::show(self, ui);
            // The Caption editor edits the sequence's captions, which sit on
            // their own tracks beside the timeline.
            crate::captions::show(self, ui);
            // Edit > Keyboard Shortcuts (T97).
            crate::shortcuts::show(self, ui);
        }));
        if result.is_err() {
            self.status = "A UI error occurred. The project is intact — save it now.".to_string();
            self.playing = false;
        }
    }
}

impl App {
    fn top_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        ui.painter().rect_filled(rect, 0.0, ui::BG_APP);
        let menu_band = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), 30.0));
        let tab_band = egui::Rect::from_min_max(egui::pos2(rect.min.x, menu_band.max.y), rect.max);
        ui.painter().rect_filled(menu_band, 0.0, ui::BG_HEADER);
        ui.painter().rect_filled(tab_band, 0.0, ui::BG_APP);
        ui.painter().line_segment([menu_band.left_bottom(), menu_band.right_bottom()], egui::Stroke::new(1.0, ui::LINE_DARK));
        ui.painter().line_segment([tab_band.left_bottom(), tab_band.right_bottom()], egui::Stroke::new(1.0, ui::LINE_DARK));

        let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(menu_band).layout(egui::Layout::left_to_right(egui::Align::Center)));
        bar.add_space(10.0);
        let (logo, _) = bar.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        bar.painter().rect_filled(logo, 3.0, ui::ACCENT);
        bar.painter().text(logo.center(), egui::Align2::CENTER_CENTER, "F", egui::FontId::proportional(12.0), ui::BG_APP);
        bar.add_space(5.0);
        bar.label(egui::RichText::new("FrameForge Pro").size(12.0).strong().color(ui::TEXT_HI));
        bar.add_space(8.0);

        egui::MenuBar::new().ui(&mut bar, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New Project").clicked() {
                    self.new_project();
                    ui.close();
                }
                if ui.button("Open Project...").clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("FrameForge Pro project", &["ffproj"]).pick_file()
                {
                    self.open(path);
                    ui.close();
                }
                if ui.button("Save").clicked() {
                    self.save();
                    ui.close();
                }
                if ui.button("Save As...").clicked() {
                    self.save_as();
                    ui.close();
                }
                ui.separator();
                if ui.button("Export Workspace").clicked() {
                    self.workspace = Workspace::Export;
                    ui.close();
                }
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    ui.close();
                }
            });

            let edit = ui.menu_button("Edit", |ui| {
                if ui.add_enabled(self.can_undo(), egui::Button::new("Undo")).clicked() {
                    self.undo();
                    ui.close();
                }
                if ui.add_enabled(self.can_redo(), egui::Button::new("Redo")).clicked() {
                    self.redo();
                    ui.close();
                }
                ui.separator();
                if ui.button("Add Edit on All Tracks").clicked() {
                    self.add_edit_all_tracks();
                    ui.close();
                }
                if ui.button("Delete").clicked() {
                    self.delete_selected_clip();
                    ui.close();
                }
                if ui.button("Ripple Delete").clicked() {
                    crate::edit::ripple_delete_selected(self);
                    ui.close();
                }
                ui.separator();
                let shortcuts = ui.button("Keyboard Shortcuts...");
                ui.interact(shortcuts.rect, egui::Id::new("ff-edit-shortcuts"), egui::Sense::hover());
                if shortcuts.clicked() {
                    self.shortcuts_open = true;
                    ui.close();
                }
            });
            ui.interact(edit.response.rect, egui::Id::new("ff-menu-edit"), egui::Sense::hover());

            ui.menu_button("Clip", |ui| {
                if ui.button("Roll Left").clicked() {
                    crate::edit::roll_selected(self, -1);
                    ui.close();
                }
                if ui.button("Roll Right").clicked() {
                    crate::edit::roll_selected(self, 1);
                    ui.close();
                }
                if ui.button("Slip Left").clicked() {
                    crate::edit::slip_selected(self, -1);
                    ui.close();
                }
                if ui.button("Slip Right").clicked() {
                    crate::edit::slip_selected(self, 1);
                    ui.close();
                }
                if ui.button("Slide Left").clicked() {
                    crate::edit::slide_selected(self, -1);
                    ui.close();
                }
                if ui.button("Slide Right").clicked() {
                    crate::edit::slide_selected(self, 1);
                    ui.close();
                }
                ui.separator();
                if ui.add_enabled(self.selection.is_some(), egui::Button::new("Speed/Duration...")).clicked() {
                    crate::speed::open(self);
                    ui.close();
                }
                if ui.add_enabled(self.selection.is_some(), egui::Button::new("Transitions...")).clicked() {
                    crate::transitions::open(self);
                    ui.close();
                }
                ui.separator();
                if ui.button("Apply Video Dissolve").clicked() {
                    crate::edit::apply_dissolve(self, true);
                    ui.close();
                }
                if ui.button("Apply Audio Crossfade").clicked() {
                    crate::edit::apply_dissolve(self, false);
                    ui.close();
                }
                if ui.button("Update Transition").clicked() {
                    crate::edit::update_transition(self);
                    ui.close();
                }
            });

            ui.menu_button("Sequence", |ui| {
                if ui.button("Add Marker").clicked() {
                    crate::edit::add_marker(self);
                    ui.close();
                }
                if ui.button("Previous Marker").clicked() {
                    crate::edit::go_marker(self, false);
                    ui.close();
                }
                if ui.button("Next Marker").clicked() {
                    crate::edit::go_marker(self, true);
                    ui.close();
                }
                if ui.button("Clear Marker").clicked() {
                    crate::edit::clear_marker(self);
                    ui.close();
                }
                ui.separator();
                if ui.button("Mark In").clicked() {
                    crate::edit::program_mark(self, true);
                    ui.close();
                }
                if ui.button("Mark Out").clicked() {
                    crate::edit::program_mark(self, false);
                    ui.close();
                }
                if ui.button("Clear In/Out").clicked() {
                    crate::edit::program_clear_in_out(self);
                    ui.close();
                }
                if ui.button("Lift In/Out").clicked() {
                    crate::edit::lift_in_out(self);
                    ui.close();
                }
                if ui.button("Extract In/Out").clicked() {
                    crate::edit::extract_in_out(self);
                    ui.close();
                }
                ui.separator();
                if ui.button("Export Markers as CSV...").clicked() {
                    crate::edit::export_markers_csv(self);
                    ui.close();
                }
            });

            ui.menu_button("Graphics", |ui| {
                if ui.button("Text & Graphics Workspace").clicked() {
                    self.workspace = Workspace::Text;
                    ui.close();
                }
                if ui.button("New Text Layer").clicked() {
                    self.workspace = Workspace::Text;
                    self.status = "Use New Text in the Text & Graphics workspace".to_string();
                    ui.close();
                }
                if ui.button("Masking Workspace").clicked() {
                    self.workspace = Workspace::Masking;
                    ui.close();
                }
                if ui.button("Compositing Workspace").clicked() {
                    self.workspace = Workspace::Compositing;
                    ui.close();
                }
            });

            let view = ui.menu_button("View", |ui| {
                for workspace in Workspace::ALL {
                    if ui.selectable_label(self.workspace == workspace, workspace.label()).clicked() {
                        self.workspace = workspace;
                        ui.close();
                    }
                }
                // Layouts (T94). The hover-sense ids name the items for tests
                // without taking their clicks.
                ui.separator();
                let reset = ui.button("Reset Workspace");
                ui.interact(reset.rect, egui::Id::new("ff-view-reset-layout"), egui::Sense::hover());
                if reset.clicked() {
                    self.reset_workspace_layout();
                    ui.close();
                }
                ui.horizontal(|ui| {
                    let field = ui.add(egui::TextEdit::singleline(&mut self.layout_name_draft).hint_text("Layout name").desired_width(140.0));
                    ui.interact(field.rect, egui::Id::new("ff-view-layout-name"), egui::Sense::hover());
                    let save = ui.button("Save Layout As");
                    ui.interact(save.rect, egui::Id::new("ff-view-save-layout"), egui::Sense::hover());
                    if save.clicked() {
                        let name = self.layout_name_draft.clone();
                        self.save_layout_as(&name);
                        ui.close();
                    }
                });
                let here: Vec<(usize, String)> = self
                    .saved_layouts
                    .iter()
                    .enumerate()
                    .filter(|(_, saved)| saved.workspace == self.workspace)
                    .map(|(index, saved)| (index, saved.name.clone()))
                    .collect();
                ui.menu_button("Load Layout", |ui| {
                    if here.is_empty() {
                        ui.label(ui::hint("No saved layouts for this workspace"));
                    }
                    for (index, name) in here {
                        let load = ui.button(&name);
                        ui.interact(load.rect, egui::Id::new(format!("ff-view-load-layout-{index}")), egui::Sense::hover());
                        if load.clicked() {
                            self.load_saved_layout(index);
                            ui.close();
                        }
                    }
                });
                // Panels (T98): this workspace's panels, ticked when open; a
                // click closes an open one or reopens a closed one. The last
                // open panel cannot be closed.
                ui.separator();
                ui.label(ui::hint("Panels"));
                let workspace = self.workspace;
                let open = self.layouts.get(&workspace).map(|root| root.panels()).unwrap_or_else(|| crate::dock::Node::default_for(workspace).panels());
                for panel in crate::dock::Node::default_for(workspace).panels() {
                    let shown = open.contains(&panel);
                    let last = shown && open.len() < 2;
                    let item = ui.add_enabled_ui(!last, |ui| ui.selectable_label(shown, panel.title())).inner;
                    ui.interact(item.rect, egui::Id::new(format!("ff-view-panel-{}", panel.key())), egui::Sense::hover());
                    if item.clicked() {
                        if shown {
                            self.close_panel(panel);
                        } else {
                            self.reopen_panel(panel);
                        }
                        ui.close();
                    }
                }
            });
            ui.interact(view.response.rect, egui::Id::new("ff-menu-view"), egui::Sense::hover());

            ui.menu_button("Help", |ui| {
                if ui.button("About FrameForge Pro").clicked() {
                    self.status = "FrameForge Pro - FilmCraft editing + EffectCraft compositing".to_string();
                    ui.close();
                }
                if ui.button("Roto AI Status").clicked() {
                    self.workspace = Workspace::Masking;
                    ui.close();
                }
            });
        });

        let project_name = self.path.as_ref().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("Untitled.ffproj");
        bar.painter().text(
            egui::pos2(menu_band.right() - 10.0, menu_band.center().y),
            egui::Align2::RIGHT_CENTER,
            project_name,
            egui::FontId::proportional(10.0),
            ui::TEXT_LO,
        );

        let mut strip = ui.new_child(egui::UiBuilder::new().max_rect(tab_band).layout(egui::Layout::left_to_right(egui::Align::Center)));
        strip.add_space(8.0);
        for workspace in [
            Workspace::Edit,
            Workspace::Effects,
            Workspace::Color,
            Workspace::Audio,
            Workspace::Compositing,
            Workspace::Text,
            Workspace::Masking,
            Workspace::Export,
        ] {
            let selected = self.workspace == workspace;
            let width = ui::text_width(&strip, workspace.label(), 11.0) + 22.0;
            let response = strip.add_sized([width, 30.0], egui::Button::new(ui::tab_label(workspace.label(), selected)).frame(false));
            // The tab paints as a button, then a stable-id interaction over the
            // same rect gives tests a named target (the label is localised, so
            // the id is the enum label's lowercase form).
            let tab = strip.interact(response.rect, egui::Id::new(format!("ff-ws-{}", workspace.label().to_lowercase())), egui::Sense::click());
            if response.clicked() || tab.clicked() {
                self.workspace = workspace;
            }
            if selected {
                strip.painter().rect_filled(
                    egui::Rect::from_min_size(
                        egui::pos2(response.rect.left() + 6.0, tab_band.bottom() - 2.0),
                        egui::vec2((response.rect.width() - 12.0).max(8.0), 2.0),
                    ),
                    0.0,
                    ui::ACCENT,
                );
            }
        }

        let custom =
            egui::Rect::from_min_max(egui::pos2(tab_band.right() - 124.0, tab_band.top() + 4.0), egui::pos2(tab_band.right() - 8.0, tab_band.bottom() - 4.0));
        let mut right = ui.new_child(egui::UiBuilder::new().max_rect(custom).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if right
            .add_sized(
                [custom.width(), custom.height()],
                egui::Button::new(egui::RichText::new("Custom Text").size(11.0).strong().color(ui::BG_APP)).fill(ui::ACCENT),
            )
            .clicked()
        {
            self.workspace = Workspace::Text;
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        ui.painter().rect_filled(rect, 0.0, ui::BG_HEADER);
        ui.painter().line_segment([rect.left_top(), rect.right_top()], egui::Stroke::new(1.0, ui::LINE_DARK));
        let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
        bar.add_space(8.0);
        let dot = if self.dirty { ui::WARN } else { ui::ACCENT };
        ui::dot(&mut bar, dot);
        bar.add_space(3.0);
        bar.label(egui::RichText::new(&self.status).size(10.0).color(ui::TEXT_MID));
        bar.separator();
        bar.label(egui::RichText::new(format!("{}{}", if self.dirty { "* " } else { "" }, self.session.project.name)).size(10.0).color(ui::TEXT_LO));
        if let Some(at) = self.autosaved_at {
            bar.separator();
            bar.label(egui::RichText::new(format!("Autosaved {}s ago", at.elapsed().as_secs())).size(10.0).color(ui::TEXT_OFF));
        }
        let (width, height, rate) =
            self.sequence().map(|s| (s.settings.width, s.settings.height, s.settings.frame_rate.as_f64())).unwrap_or((SEQUENCE_W, SEQUENCE_H, 24.0));
        bar.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(8.0);
            ui::badge(ui, "Rec.709", ui::TEXT_LO);
            ui.add_space(2.0);
            ui::badge(ui, &format!("{rate:.3} fps"), ui::TEXT_LO);
            ui.add_space(2.0);
            ui::badge(ui, &format!("{width} x {height}"), ui::TEXT_LO);
            ui.add_space(2.0);
            ui.label(egui::RichText::new(self.timecode()).size(10.0).color(ui::ACCENT_HI));
        });
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use frameforge_bridge::Composition;

    use super::*;

    fn refuse_discard(_: &mut App) -> bool {
        false
    }

    fn allow_discard(_: &mut App) -> bool {
        true
    }

    #[test]
    fn close_guard_blocks_only_a_dirty_project_when_discard_is_denied() {
        let mut app = App::from_parts(Project::new("Untitled"), HashMap::new(), None, "test");
        app.dirty = false;
        assert!(!app.close_guard(true, refuse_discard), "a clean project closes without a prompt");

        app.dirty = true;
        assert!(!app.close_guard(false, refuse_discard), "no close request, no prompt");
        assert!(!app.close_guard(true, allow_discard), "discarding lets the close through");
        assert!(app.close_guard(true, refuse_discard), "keeping the project cancels the close");
    }

    #[test]
    fn ctrl_z_after_a_composition_edit_leaves_the_timeline_edit_alone() {
        let mut app = App::from_parts(Project::new("Untitled"), HashMap::new(), None, "test");
        app.edit_project("Timeline", |project, _| {
            project.name = "timeline one".to_string();
            Ok(())
        })
        .unwrap();

        let item = ItemId(1);
        let composition = Composition::default();
        app.compositions.insert(item, composition.clone());
        app.record_comp_change(item, None, Some(composition), 1);

        app.undo();
        assert!(!app.compositions.contains_key(&item), "the composition edit is undone");
        assert_eq!(app.session.project.name, "timeline one", "the timeline edit is untouched");

        app.undo();
        assert_eq!(app.session.project.name, "Untitled", "the timeline edit is undone");
        assert!(!app.can_undo());

        app.redo();
        assert_eq!(app.session.project.name, "timeline one");
        app.redo();
        assert!(app.compositions.contains_key(&item), "redo restores the composition");
        assert!(!app.can_redo());
    }
}
