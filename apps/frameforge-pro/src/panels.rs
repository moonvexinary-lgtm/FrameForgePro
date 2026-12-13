//! The panel registry: every panel a dock layout can place, its minimum size,
//! and the one function that draws it into the rect the dock gives it.
//!
//! A panel is a provider, not a layout: it draws inside its rect and never
//! decides where it sits. The registry grows as each workspace moves onto the
//! dock (T92 moved the Editing workspace's five panels).

use crate::app::App;

/// A panel the dock can place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelId {
    SourceMonitor,
    MediaBin,
    ProgramMonitor,
    Timeline,
    Inspector,
}

impl PanelId {
    /// The smallest rect the panel is laid out in; a splitter stops here.
    /// The floors are the old fixed layout's clamps (a 260 pt media column,
    /// a 210 pt Source monitor, a 260 pt Program monitor, a 180 pt timeline).
    pub fn min_size(self) -> egui::Vec2 {
        match self {
            PanelId::SourceMonitor => egui::vec2(260.0, 210.0),
            PanelId::MediaBin => egui::vec2(260.0, 160.0),
            PanelId::ProgramMonitor => egui::vec2(320.0, 260.0),
            PanelId::Timeline => egui::vec2(320.0, 180.0),
            PanelId::Inspector => egui::vec2(260.0, 200.0),
        }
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
    }
}
