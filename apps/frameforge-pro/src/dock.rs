//! The dock: a binary tree of splits whose leaves are panels.
//!
//! [`layout`] turns a tree and a body rect into one rect per panel plus one
//! [`Splitter`] per split; the caller draws the panels and then hands the
//! splitters to [`interact`], which turns a drag on a splitter's 6 pt band
//! into a new ratio on that split. Panels never see the tree, and the tree
//! never draws a panel.
//!
//! Each split's ratio is clamped at layout time so neither side falls below
//! the minimum size of what it holds ([`crate::panels::PanelId::min_size`],
//! summed along the split axis). Splitters carry stable ids,
//! `ff-dock-split-{path}`, where the path is `r` for the root and one `a`
//! (left/top) or `b` (right/bottom) per level below it.
//!
//! Every workspace has its own tree ([`Node::default_for`], T93).
//!
//! v1 scope (T92): splits only, docked only. Tabs, tab drops, floating
//! windows and saved layouts are later steps.

use egui::{Rect, Vec2, pos2, vec2};

use crate::app::Workspace;
use crate::panels::PanelId;

/// The width of a splitter's grab band, centred on its edge.
const GRAB: f32 = 6.0;

/// Which way a split divides its rect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// `a` on the left, `b` on the right; the splitter is vertical.
    Row,
    /// `a` on top, `b` below; the splitter is horizontal.
    Column,
}

/// A dock tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    /// Two children sharing a rect; `ratio` is `a`'s share of it.
    Split { axis: Axis, ratio: f32, a: Box<Node>, b: Box<Node> },
    /// One panel filling its rect.
    Leaf(PanelId),
}

fn split(axis: Axis, ratio: f32, a: Node, b: Node) -> Node {
    Node::Split { axis, ratio, a: Box::new(a), b: Box::new(b) }
}

impl Node {
    /// The Editing workspace's default layout: a media column (Source over
    /// the media bin) on the left, Program over the timeline in the centre,
    /// the inspector on the right. At 1600x816 it reproduces the old fixed
    /// layout: a 320 pt column, a 340 pt inspector and a 250 pt timeline.
    pub fn editing() -> Node {
        split(
            Axis::Row,
            0.2,
            split(Axis::Column, 0.46, Node::Leaf(PanelId::SourceMonitor), Node::Leaf(PanelId::MediaBin)),
            split(
                Axis::Row,
                0.734_375,
                split(Axis::Column, 0.693_627, Node::Leaf(PanelId::ProgramMonitor), Node::Leaf(PanelId::Timeline)),
                Node::Leaf(PanelId::Inspector),
            ),
        )
    }

    /// A workspace's default layout. Each reproduces the workspace's old
    /// fixed layout at 1600x816.
    pub fn default_for(workspace: Workspace) -> Node {
        use PanelId as P;
        let leaf = Node::Leaf;
        match workspace {
            Workspace::Edit => Node::editing(),
            // A 300 pt effect list beside the parameters.
            Workspace::Effects => split(Axis::Row, 0.1875, leaf(P::EffectList), leaf(P::EffectControls)),
            // A 380 pt monitor beside the effect stack.
            Workspace::Color => split(Axis::Row, 0.2375, leaf(P::ColorMonitor), leaf(P::ColorStack)),
            Workspace::Audio => leaf(P::AudioMixer),
            // 320 pt media, the monitor, a 400 pt layer list.
            Workspace::Compositing => split(Axis::Row, 0.2, leaf(P::CompMedia), split(Axis::Row, 0.6875, leaf(P::ProgramMonitor), leaf(P::CompLayers))),
            // A 300 pt list, the monitor, a 380 pt inspector.
            Workspace::Text => {
                split(Axis::Row, 0.1875, leaf(P::GraphicsList), split(Axis::Row, 0.707_692_3, leaf(P::ProgramMonitor), leaf(P::GraphicsInspector)))
            }
            // 320 pt tools, the canvas, a 380 pt inspector.
            Workspace::Masking => split(Axis::Row, 0.2, leaf(P::MaskTools), split(Axis::Row, 0.703_125, leaf(P::MaskCanvas), leaf(P::MaskInspector))),
            Workspace::Export => leaf(P::Export),
        }
    }

    /// The smallest rect this subtree can be laid out in without a panel
    /// falling below its minimum.
    pub fn min_size(&self) -> Vec2 {
        match self {
            Node::Leaf(panel) => panel.min_size(),
            Node::Split { axis, a, b, .. } => {
                let (a, b) = (a.min_size(), b.min_size());
                match axis {
                    Axis::Row => vec2(a.x + b.x, a.y.max(b.y)),
                    Axis::Column => vec2(a.x.max(b.x), a.y + b.y),
                }
            }
        }
    }

    /// The node at a splitter path (`r`, `ra`, `rba`, ...).
    fn at_path_mut(&mut self, path: &str) -> Option<&mut Node> {
        let mut node = self;
        for step in path.strip_prefix('r')?.chars() {
            node = match (node, step) {
                (Node::Split { a, .. }, 'a') => a.as_mut(),
                (Node::Split { b, .. }, 'b') => b.as_mut(),
                _ => return None,
            };
        }
        Some(node)
    }
}

/// One split's draggable edge, as laid out this frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Splitter {
    /// The split's path; the splitter's id is `ff-dock-split-{path}`.
    pub path: String,
    pub axis: Axis,
    /// The whole rect the split divides.
    pub span: Rect,
    /// The x (Row) or y (Column) of the edge between the two sides.
    pub edge: f32,
    /// The minimum extent of each side along the split axis.
    pub min_a: f32,
    pub min_b: f32,
}

/// A laid-out tree: panels in tree order (the order they are drawn), then
/// every splitter, inner splits before the splits that contain them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub panels: Vec<(PanelId, Rect)>,
    pub splitters: Vec<Splitter>,
}

/// The `a` side's extent: `extent * ratio` rounded to a whole point and kept
/// inside both minimums. When the minimums do not both fit, the extent is
/// shared in proportion to them.
fn side_a(extent: f32, ratio: f32, min_a: f32, min_b: f32) -> f32 {
    if min_a + min_b > extent {
        let total = min_a + min_b;
        return if total > 0.0 { (extent * min_a / total).round() } else { (extent * 0.5).round() };
    }
    (extent * ratio).round().clamp(min_a, extent - min_b)
}

/// Lay `root` out in `rect`.
pub fn layout(root: &Node, rect: Rect) -> Layout {
    let mut out = Layout::default();
    place(root, rect, "r".to_string(), &mut out);
    out
}

fn place(node: &Node, rect: Rect, path: String, out: &mut Layout) {
    match node {
        Node::Leaf(panel) => out.panels.push((*panel, rect)),
        Node::Split { axis, ratio, a, b } => {
            let (ma, mb) = (a.min_size(), b.min_size());
            let (first, second, edge, min_a, min_b) = match axis {
                Axis::Row => {
                    let x = rect.min.x + side_a(rect.width(), *ratio, ma.x, mb.x);
                    (Rect::from_min_max(rect.min, pos2(x, rect.max.y)), Rect::from_min_max(pos2(x, rect.min.y), rect.max), x, ma.x, mb.x)
                }
                Axis::Column => {
                    let y = rect.min.y + side_a(rect.height(), *ratio, ma.y, mb.y);
                    (Rect::from_min_max(rect.min, pos2(rect.max.x, y)), Rect::from_min_max(pos2(rect.min.x, y), rect.max), y, ma.y, mb.y)
                }
            };
            place(a, first, format!("{path}a"), out);
            place(b, second, format!("{path}b"), out);
            out.splitters.push(Splitter { path, axis: *axis, span: rect, edge, min_a, min_b });
        }
    }
}

/// The ratio a splitter takes when its edge is dragged to `pointer` (an x for
/// a Row split, a y for a Column split), kept inside both minimums.
fn ratio_at(splitter: &Splitter, pointer: f32) -> f32 {
    let (start, extent) = match splitter.axis {
        Axis::Row => (splitter.span.min.x, splitter.span.width()),
        Axis::Column => (splitter.span.min.y, splitter.span.height()),
    };
    if extent <= 0.0 {
        return 0.5;
    }
    side_a(extent, (pointer - start) / extent, splitter.min_a, splitter.min_b) / extent
}

/// The rect a splitter can be grabbed in: `GRAB` points centred on its edge.
fn grab_rect(splitter: &Splitter) -> Rect {
    let half = GRAB / 2.0;
    match splitter.axis {
        Axis::Row => Rect::from_min_max(pos2(splitter.edge - half, splitter.span.min.y), pos2(splitter.edge + half, splitter.span.max.y)),
        Axis::Column => Rect::from_min_max(pos2(splitter.span.min.x, splitter.edge - half), pos2(splitter.span.max.x, splitter.edge + half)),
    }
}

/// Register every splitter of this frame's layout and apply a drag to the
/// split it belongs to. Call after the panels are drawn, so a splitter's band
/// sits above the panel edges it overlaps. Returns whether a splitter drag
/// finished this frame (the moment to persist the layout).
pub fn interact(ui: &mut egui::Ui, root: &mut Node, splitters: &[Splitter]) -> bool {
    let mut released = false;
    for splitter in splitters {
        let rect = grab_rect(splitter);
        let id = egui::Id::new(format!("ff-dock-split-{}", splitter.path));
        let cursor = match splitter.axis {
            Axis::Row => egui::CursorIcon::ResizeHorizontal,
            Axis::Column => egui::CursorIcon::ResizeVertical,
        };
        let response = ui.interact(rect, id, egui::Sense::click_and_drag()).on_hover_cursor(cursor);
        if response.hovered() || response.dragged() {
            ui.painter().rect_filled(rect, 0.0, crate::ui::ACCENT_DIM);
        }
        if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let pointer = match splitter.axis {
                Axis::Row => pos.x,
                Axis::Column => pos.y,
            };
            if let Some(Node::Split { ratio, .. }) = root.at_path_mut(&splitter.path) {
                *ratio = ratio_at(splitter, pointer);
            }
        }
        released |= response.drag_stopped();
    }
    released
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(0.0, 60.0), vec2(w, h))
    }

    fn rect_of(layout: &Layout, panel: PanelId) -> Rect {
        layout.panels.iter().find(|(p, _)| *p == panel).map(|(_, r)| *r).expect("the panel is laid out")
    }

    #[test]
    fn the_editing_default_reproduces_the_old_fixed_layout_at_1600_wide() {
        // 1600x900 window minus the 60 pt top bar and 24 pt status bar.
        let layout = layout(&Node::editing(), body(1600.0, 816.0));
        let order: Vec<PanelId> = layout.panels.iter().map(|(p, _)| *p).collect();
        assert_eq!(order, vec![PanelId::SourceMonitor, PanelId::MediaBin, PanelId::ProgramMonitor, PanelId::Timeline, PanelId::Inspector]);
        assert_eq!(rect_of(&layout, PanelId::MediaBin).width(), 320.0, "the old 320 pt media column");
        assert_eq!(rect_of(&layout, PanelId::Inspector).width(), 340.0, "the old 340 pt inspector");
        assert_eq!(rect_of(&layout, PanelId::Timeline).height(), 250.0, "the old 250 pt timeline");
        assert_eq!(rect_of(&layout, PanelId::SourceMonitor).height(), 375.0, "46% of the column, rounded");
        let paths: Vec<&str> = layout.splitters.iter().map(|s| s.path.as_str()).collect();
        assert_eq!(paths, vec!["ra", "rba", "rb", "r"], "inner splits first, the root last");
    }

    #[test]
    fn panels_tile_the_body_with_no_gap_or_overlap() {
        for (w, h) in [(1600.0, 816.0), (1280.0, 636.0), (2560.0, 1356.0)] {
            let rect = body(w, h);
            let layout = layout(&Node::editing(), rect);
            let area: f32 = layout.panels.iter().map(|(_, r)| r.area()).sum();
            assert!((area - rect.area()).abs() < 1.0, "the panels cover {area} of {} at {w}x{h}", rect.area());
            for (i, (_, a)) in layout.panels.iter().enumerate() {
                for (_, b) in &layout.panels[i + 1..] {
                    assert!(a.intersect(*b).area() <= 0.0, "{a:?} overlaps {b:?} at {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn no_panel_falls_below_its_minimum_at_1280_by_720() {
        // 1280x720 window minus the bars; the ratios are pushed to extremes.
        let mut root = Node::editing();
        for path in ["r", "ra", "rb", "rba"] {
            if let Some(Node::Split { ratio, .. }) = root.at_path_mut(path) {
                *ratio = 0.01;
            }
        }
        let layout = layout(&root, body(1280.0, 636.0));
        for (panel, rect) in &layout.panels {
            let min = panel.min_size();
            assert!(rect.width() >= min.x && rect.height() >= min.y, "{panel:?} is {:?}, below {min:?}", rect.size());
        }
    }

    #[test]
    fn a_dragged_ratio_is_clamped_to_both_sides_minimums() {
        let layout = layout(&Node::editing(), body(1600.0, 816.0));
        let root = layout.splitters.iter().find(|s| s.path == "r").expect("the root splitter");
        assert_eq!(ratio_at(root, 400.0), 0.25);
        assert!((ratio_at(root, -50.0) * 1600.0 - 260.0).abs() < 0.01, "the media column's 260 pt floor");
        // The right side needs Program/Timeline (320) plus the inspector (260).
        assert!((ratio_at(root, 1590.0) * 1600.0 - (1600.0 - 580.0)).abs() < 0.01, "the right side's 580 pt floor");
    }

    #[test]
    fn every_workspace_default_reproduces_its_old_widths_and_fits_1280_by_720() {
        let wide = body(1600.0, 816.0);
        let widths = |ws: Workspace| -> Vec<(PanelId, f32)> { layout(&Node::default_for(ws), wide).panels.iter().map(|(p, r)| (*p, r.width())).collect() };
        assert_eq!(widths(Workspace::Effects), vec![(PanelId::EffectList, 300.0), (PanelId::EffectControls, 1300.0)]);
        assert_eq!(widths(Workspace::Color), vec![(PanelId::ColorMonitor, 380.0), (PanelId::ColorStack, 1220.0)]);
        assert_eq!(widths(Workspace::Compositing), vec![(PanelId::CompMedia, 320.0), (PanelId::ProgramMonitor, 880.0), (PanelId::CompLayers, 400.0)]);
        assert_eq!(widths(Workspace::Text), vec![(PanelId::GraphicsList, 300.0), (PanelId::ProgramMonitor, 920.0), (PanelId::GraphicsInspector, 380.0)]);
        assert_eq!(widths(Workspace::Masking), vec![(PanelId::MaskTools, 320.0), (PanelId::MaskCanvas, 900.0), (PanelId::MaskInspector, 380.0)]);
        assert_eq!(widths(Workspace::Audio), vec![(PanelId::AudioMixer, 1600.0)]);
        assert_eq!(widths(Workspace::Export), vec![(PanelId::Export, 1600.0)]);

        let small = body(1280.0, 636.0);
        for ws in [
            Workspace::Edit,
            Workspace::Effects,
            Workspace::Color,
            Workspace::Audio,
            Workspace::Compositing,
            Workspace::Text,
            Workspace::Masking,
            Workspace::Export,
        ] {
            for (panel, rect) in layout(&Node::default_for(ws), small).panels {
                let min = panel.min_size();
                assert!(rect.width() >= min.x && rect.height() >= min.y, "{ws:?}: {panel:?} is {:?}, below {min:?}", rect.size());
            }
        }
    }

    #[test]
    fn paths_reach_the_split_they_name() {
        let mut root = Node::editing();
        assert!(matches!(root.at_path_mut("rba"), Some(Node::Split { axis: Axis::Column, .. })));
        assert!(matches!(root.at_path_mut("rbb"), Some(Node::Leaf(PanelId::Inspector))));
        assert!(root.at_path_mut("rbbb").is_none(), "a leaf has no children");
        assert!(root.at_path_mut("x").is_none(), "a path starts at the root");
    }
}
