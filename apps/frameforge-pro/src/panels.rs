//! The panel registry: every panel a dock layout can place, its minimum size,
//! and the one function that draws it into the rect the dock gives it.
//!
//! A panel is a provider, not a layout: it draws inside its rect, finds its
//! own clip or item, and never decides where it sits. T92 moved the Editing
//! workspace's five panels here; T93 moved the other seven workspaces'.

use crate::app::{App, Workspace};

/// A panel the dock can place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelId {
    // Editing
    SourceMonitor,
    MediaBin,
    ProgramMonitor,
    Timeline,
    Inspector,
    // Effects
    EffectList,
    EffectControls,
    // Color
    ColorMonitor,
    ColorStack,
    // Audio
    AudioMixer,
    // Compositing
    CompMedia,
    CompLayers,
    // Text & Graphics
    GraphicsList,
    GraphicsInspector,
    // Masking
    MaskTools,
    MaskCanvas,
    MaskInspector,
    // Export
    Export,
}

impl PanelId {
    /// Every panel, in registry order.
    pub const ALL: [PanelId; 18] = [
        PanelId::SourceMonitor,
        PanelId::MediaBin,
        PanelId::ProgramMonitor,
        PanelId::Timeline,
        PanelId::Inspector,
        PanelId::EffectList,
        PanelId::EffectControls,
        PanelId::ColorMonitor,
        PanelId::ColorStack,
        PanelId::AudioMixer,
        PanelId::CompMedia,
        PanelId::CompLayers,
        PanelId::GraphicsList,
        PanelId::GraphicsInspector,
        PanelId::MaskTools,
        PanelId::MaskCanvas,
        PanelId::MaskInspector,
        PanelId::Export,
    ];

    /// The panel's stable name in `layouts.json`. Never rename one.
    pub fn key(self) -> &'static str {
        match self {
            PanelId::SourceMonitor => "source-monitor",
            PanelId::MediaBin => "media-bin",
            PanelId::ProgramMonitor => "program-monitor",
            PanelId::Timeline => "timeline",
            PanelId::Inspector => "inspector",
            PanelId::EffectList => "effect-list",
            PanelId::EffectControls => "effect-controls",
            PanelId::ColorMonitor => "color-monitor",
            PanelId::ColorStack => "color-stack",
            PanelId::AudioMixer => "audio-mixer",
            PanelId::CompMedia => "comp-media",
            PanelId::CompLayers => "comp-layers",
            PanelId::GraphicsList => "graphics-list",
            PanelId::GraphicsInspector => "graphics-inspector",
            PanelId::MaskTools => "mask-tools",
            PanelId::MaskCanvas => "mask-canvas",
            PanelId::MaskInspector => "mask-inspector",
            PanelId::Export => "export",
        }
    }

    /// The panel's name on its dock tab.
    pub fn title(self) -> &'static str {
        match self {
            PanelId::SourceMonitor => "Source",
            PanelId::MediaBin => "Project",
            PanelId::ProgramMonitor => "Program",
            PanelId::Timeline => "Timeline",
            PanelId::Inspector => "Inspector",
            PanelId::EffectList => "Effects",
            PanelId::EffectControls => "Effect Controls",
            PanelId::ColorMonitor => "Program",
            PanelId::ColorStack => "Color",
            PanelId::AudioMixer => "Audio Mixer",
            PanelId::CompMedia => "Media",
            PanelId::CompLayers => "Layers",
            PanelId::GraphicsList => "Graphics",
            PanelId::GraphicsInspector => "Graphic",
            PanelId::MaskTools => "Mask Tools",
            PanelId::MaskCanvas => "Canvas",
            PanelId::MaskInspector => "Mask",
            PanelId::Export => "Export",
        }
    }

    /// The panel a `layouts.json` name stands for.
    pub fn from_key(key: &str) -> Option<PanelId> {
        PanelId::ALL.into_iter().find(|panel| panel.key() == key)
    }

    /// The smallest area the panel is laid out in, its 22 pt tab strip
    /// included; a splitter stops here.
    /// The floors are the old fixed layouts' clamps.
    pub fn min_size(self) -> egui::Vec2 {
        let (w, h) = match self {
            PanelId::SourceMonitor => (260.0, 210.0),
            PanelId::MediaBin => (260.0, 160.0),
            PanelId::ProgramMonitor | PanelId::MaskCanvas => (320.0, 260.0),
            PanelId::Timeline => (320.0, 180.0),
            PanelId::Inspector | PanelId::CompMedia | PanelId::MaskTools => (260.0, 200.0),
            PanelId::EffectList => (220.0, 200.0),
            PanelId::EffectControls | PanelId::CompLayers => (300.0, 200.0),
            PanelId::ColorMonitor => (280.0, 200.0),
            PanelId::ColorStack | PanelId::AudioMixer | PanelId::Export => (320.0, 200.0),
            PanelId::GraphicsList => (240.0, 200.0),
            PanelId::GraphicsInspector | PanelId::MaskInspector => (280.0, 200.0),
        };
        egui::vec2(w, h)
    }
}

/// Draw `panel` into `rect`.
pub fn show(app: &mut App, ui: &mut egui::Ui, panel: PanelId, rect: egui::Rect) {
    match panel {
        PanelId::SourceMonitor => crate::edit::source_monitor_panel(app, ui, rect),
        PanelId::MediaBin => crate::edit::project_panel(app, ui, rect),
        PanelId::ProgramMonitor => {
            let _ = crate::edit::monitor_panel(app, ui, rect);
        }
        PanelId::Timeline => crate::edit::timeline_panel(app, ui, rect),
        PanelId::Inspector => crate::edit::inspector_panel(app, ui, rect),
        PanelId::EffectList => crate::effects::effect_list_panel(app, ui, rect),
        PanelId::EffectControls => crate::effects::parameters_panel(app, ui, rect),
        PanelId::ColorMonitor => crate::color::monitor_panel(app, ui, rect),
        PanelId::ColorStack => crate::color::stack(app, ui, rect),
        PanelId::AudioMixer => crate::mixer::show(app, ui, rect),
        PanelId::CompMedia => crate::compositing::media_panel(app, ui, rect),
        PanelId::CompLayers => crate::compositing::layers_panel(app, ui, rect),
        PanelId::GraphicsList => crate::graphics::list_panel(app, ui, rect),
        PanelId::GraphicsInspector => crate::graphics::inspector_panel(app, ui, rect),
        PanelId::MaskTools => crate::masking::tools_panel(app, ui, rect),
        PanelId::MaskCanvas => crate::masking::canvas_panel(app, ui, rect),
        PanelId::MaskInspector => crate::masking::inspector_panel(app, ui, rect),
        PanelId::Export => crate::export::show(app, ui, rect),
    }
}

/// Lay `workspace` out on its dock tree in `body`: draw every panel, then
/// register the splitters above them. The tree is made from the workspace's
/// default the first time it is shown and kept for the session.
pub fn show_layout(app: &mut App, ui: &mut egui::Ui, workspace: Workspace, body: egui::Rect) {
    let root = app.layouts.entry(workspace).or_insert_with(|| crate::dock::Node::default_for(workspace));
    let layout = crate::dock::layout(root, body);
    for (panel, area) in &layout.panels {
        show(app, ui, *panel, crate::dock::content_rect(*area));
    }
    let done = app.layouts.get_mut(&workspace).map(|root| crate::dock::interact(ui, root, &layout)).unwrap_or_default();
    if let Some(panel) = done.closed {
        app.status = closed_status(panel);
    }
    // One finished splitter drag, tab click, tab drop or closed panel is one
    // write of `layouts.json` (T94, T95, T98).
    if done.changed {
        app.save_layouts();
    }
}

/// The status line after `panel` is closed.
pub fn closed_status(panel: PanelId) -> String {
    format!("{} closed; View > Panels reopens it", panel.title())
}
