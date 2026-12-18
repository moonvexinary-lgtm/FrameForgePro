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
//! Every dock area (a panel, or a group of panels stacked as tabs) has a
//! [`TAB_H`] tab strip along its top; the panel draws below it. A tab is
//! `ff-dock-tab-{panel key}`: a click brings it forward, and a drag drops it
//! on another area - its middle (or its tab strip) stacks it there as a tab,
//! its outer quarter on a side splits that side ([`zone_at`],
//! [`move_panel`], T95). Docked only: there are no floating windows.
//!
//! Every tab but the last panel of a workspace has a close button,
//! `ff-dock-close-{panel key}`; [`close`] takes the panel out of the tree
//! and [`reopen`] puts it back where the workspace's default layout has it
//! (T98).

use egui::{Pos2, Rect, Vec2, pos2, vec2};

use crate::app::Workspace;
use crate::panels::PanelId;

/// The width of a splitter's grab band, centred on its edge.
const GRAB: f32 = 6.0;

/// The height of the tab strip along the top of every dock area. Panel
/// minimum sizes include it.
pub const TAB_H: f32 = 22.0;

/// The width of a tab's close button, at its right end.
const CLOSE_W: f32 = 14.0;

/// The share of an area's width or height, from each side, that drops a tab
/// as a split on that side; nearer the middle it stacks as a tab.
const EDGE_BAND: f32 = 0.25;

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
    /// Two or more panels stacked in one rect; `active` is the one shown.
    Tabs { tabs: Vec<PanelId>, active: usize },
}

/// Where in a dock area a dragged tab would land.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// Stack it as a tab of the area.
    Center,
    /// Split the area and put the panel on that side.
    Left,
    Right,
    Top,
    Bottom,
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
            Node::Tabs { tabs, .. } => tabs.iter().fold(Vec2::ZERO, |min, panel| min.max(panel.min_size())),
            Node::Split { axis, a, b, .. } => {
                let (a, b) = (a.min_size(), b.min_size());
                match axis {
                    Axis::Row => vec2(a.x + b.x, a.y.max(b.y)),
                    Axis::Column => vec2(a.x.max(b.x), a.y + b.y),
                }
            }
        }
    }

    /// Every panel in the tree, in tree order.
    pub fn panels(&self) -> Vec<PanelId> {
        match self {
            Node::Leaf(panel) => vec![*panel],
            Node::Tabs { tabs, .. } => tabs.clone(),
            Node::Split { a, b, .. } => {
                let mut panels = a.panels();
                panels.extend(b.panels());
                panels
            }
        }
    }

    /// Whether this subtree holds `panel`.
    pub fn holds(&self, panel: PanelId) -> bool {
        match self {
            Node::Leaf(p) => *p == panel,
            Node::Tabs { tabs, .. } => tabs.contains(&panel),
            Node::Split { a, b, .. } => a.holds(panel) || b.holds(panel),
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

/// One dock area as laid out this frame: a leaf or a tab group.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// The area's node path (`r`, `ra`, ...).
    pub path: String,
    /// The whole area, tab strip included.
    pub rect: Rect,
    pub tabs: Vec<PanelId>,
    pub active: usize,
}

/// A laid-out tree: the shown panel of every area in tree order (the order
/// they are drawn) with its whole area rect, every area, then every
/// splitter, inner splits before the splits that contain them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub panels: Vec<(PanelId, Rect)>,
    pub areas: Vec<Area>,
    pub splitters: Vec<Splitter>,
}

/// The part of an area below its tab strip, where the panel draws.
pub fn content_rect(area: Rect) -> Rect {
    Rect::from_min_max(pos2(area.min.x, (area.min.y + TAB_H).min(area.max.y)), area.max)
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
        Node::Leaf(panel) => {
            out.panels.push((*panel, rect));
            out.areas.push(Area { path, rect, tabs: vec![*panel], active: 0 });
        }
        Node::Tabs { tabs, active } => {
            let active = (*active).min(tabs.len().saturating_sub(1));
            if let Some(panel) = tabs.get(active) {
                out.panels.push((*panel, rect));
            }
            out.areas.push(Area { path, rect, tabs: tabs.clone(), active });
        }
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

/// Where a tab dropped at `pointer` lands in `area`: `None` outside it,
/// [`Zone::Center`] on its tab strip or in its middle, otherwise the side
/// whose [`EDGE_BAND`] the pointer is in (the nearest side when two are).
pub fn zone_at(area: Rect, pointer: Pos2) -> Option<Zone> {
    if !area.contains(pointer) || area.width() <= 0.0 || area.height() <= 0.0 {
        return None;
    }
    if pointer.y < area.min.y + TAB_H {
        return Some(Zone::Center);
    }
    let fx = (pointer.x - area.min.x) / area.width();
    let fy = (pointer.y - area.min.y) / area.height();
    let sides = [(fx, Zone::Left), (1.0 - fx, Zone::Right), (fy, Zone::Top), (1.0 - fy, Zone::Bottom)];
    let (distance, zone) = sides.into_iter().fold((f32::INFINITY, Zone::Center), |best, side| if side.0 < best.0 { side } else { best });
    Some(if distance < EDGE_BAND { zone } else { Zone::Center })
}

/// `node` without `panel`: a tab group that loses all but one panel becomes
/// a leaf, and a split that loses one side becomes the other. `None` when
/// nothing is left.
fn remove(node: Node, panel: PanelId) -> Option<Node> {
    match node {
        Node::Leaf(p) => (p != panel).then_some(Node::Leaf(p)),
        Node::Tabs { tabs, active } => {
            let shown = tabs.get(active).copied();
            let rest: Vec<PanelId> = tabs.into_iter().filter(|p| *p != panel).collect();
            match rest.len() {
                0 => None,
                1 => Some(Node::Leaf(rest[0])),
                _ => {
                    let active = shown.and_then(|shown| rest.iter().position(|p| *p == shown)).unwrap_or(0);
                    Some(Node::Tabs { tabs: rest, active })
                }
            }
        }
        Node::Split { axis, ratio, a, b } => match (remove(*a, panel), remove(*b, panel)) {
            (Some(a), Some(b)) => Some(split(axis, ratio, a, b)),
            (Some(only), None) | (None, Some(only)) => Some(only),
            (None, None) => None,
        },
    }
}

/// Put `panel` into the area holding `target`, as `zone` says. Returns
/// whether it found the area.
fn insert(node: &mut Node, target: PanelId, panel: PanelId, zone: Zone) -> bool {
    if let Node::Split { a, b, .. } = node {
        return insert(a, target, panel, zone) || insert(b, target, panel, zone);
    }
    if !node.holds(target) {
        return false;
    }
    let area = std::mem::replace(node, Node::Leaf(panel));
    *node = match (zone, area) {
        (Zone::Center, Node::Leaf(existing)) => Node::Tabs { tabs: vec![existing, panel], active: 1 },
        (Zone::Center, Node::Tabs { mut tabs, .. }) => {
            tabs.push(panel);
            let active = tabs.len() - 1;
            Node::Tabs { tabs, active }
        }
        (Zone::Left, area) => split(Axis::Row, 0.5, Node::Leaf(panel), area),
        (Zone::Right, area) => split(Axis::Row, 0.5, area, Node::Leaf(panel)),
        (Zone::Top, area) => split(Axis::Column, 0.5, Node::Leaf(panel), area),
        (Zone::Bottom, area) => split(Axis::Column, 0.5, area, Node::Leaf(panel)),
        (Zone::Center, split_node) => split_node,
    };
    true
}

/// The tree after dropping `panel`'s tab on the area showing `target` in
/// `zone`, or `None` when the drop changes nothing: a lone panel dropped on
/// its own area, or a tab dropped in the middle of the group it is already
/// in.
pub fn move_panel(root: &Node, panel: PanelId, target: PanelId, zone: Zone) -> Option<Node> {
    let own_area = target == panel || area_of(root, target).is_some_and(|area| area.holds(panel));
    if own_area {
        let alone = area_of(root, panel).is_some_and(|area| matches!(area, Node::Leaf(_)));
        if alone || zone == Zone::Center {
            return None;
        }
    }
    let mut tree = remove(root.clone(), panel)?;
    // Dropping on an edge of the panel's own group splits what is left of
    // that group, so aim at a panel that stayed in it.
    let anchor = if target == panel { area_of(root, panel).and_then(|area| first_other(area, panel))? } else { target };
    insert(&mut tree, anchor, panel, zone).then_some(tree)
}

/// The leaf or tab group holding `panel`.
fn area_of(node: &Node, panel: PanelId) -> Option<&Node> {
    match node {
        Node::Split { a, b, .. } => area_of(a, panel).or_else(|| area_of(b, panel)),
        area => area.holds(panel).then_some(area),
    }
}

/// The tree without `panel`, or `None` when it is not in the tree or is the
/// only panel left: a workspace always shows at least one panel.
pub fn close(root: &Node, panel: PanelId) -> Option<Node> {
    if !root.holds(panel) || root.panels().len() < 2 {
        return None;
    }
    remove(root.clone(), panel)
}

/// The tree with `panel` back where `default` has it, or `None` when it is
/// already open or `default` does not hold it.
///
/// Walking up from the panel's place in `default`, the first split whose
/// other side still has an open panel decides: the smallest subtree of
/// `root` holding every open panel of that side is split again on that
/// split's axis and ratio, with `panel` on its default side. With nothing
/// else moved, reopening panels in any order rebuilds `default`.
pub fn reopen(root: &Node, default: &Node, panel: PanelId) -> Option<Node> {
    if root.holds(panel) {
        return None;
    }
    let place = path_to(default, panel, "r".to_string())?;
    for depth in (1..place.len()).rev() {
        let (ancestor, step) = (&place[..depth], place.as_bytes()[depth]);
        let Some(Node::Split { axis, ratio, a, b }) = at_path(default, ancestor) else { continue };
        let other = if step == b'a' { b } else { a };
        let open: Vec<PanelId> = other.panels().into_iter().filter(|p| root.holds(*p)).collect();
        if open.is_empty() {
            continue;
        }
        let mut tree = root.clone();
        let target = smallest_holding(&tree, &open, "r".to_string());
        let node = tree.at_path_mut(&target)?;
        let existing = std::mem::replace(node, Node::Leaf(panel));
        *node = if step == b'a' { split(*axis, *ratio, Node::Leaf(panel), existing) } else { split(*axis, *ratio, existing, Node::Leaf(panel)) };
        return Some(tree);
    }
    None
}

/// The node path of the area holding `panel`.
fn path_to(node: &Node, panel: PanelId, path: String) -> Option<String> {
    match node {
        Node::Split { a, b, .. } => path_to(a, panel, format!("{path}a")).or_else(|| path_to(b, panel, format!("{path}b"))),
        area => area.holds(panel).then_some(path),
    }
}

/// The node at a node path, read-only.
fn at_path<'a>(root: &'a Node, path: &str) -> Option<&'a Node> {
    let mut node = root;
    for step in path.strip_prefix('r')?.chars() {
        node = match (node, step) {
            (Node::Split { a, .. }, 'a') => a,
            (Node::Split { b, .. }, 'b') => b,
            _ => return None,
        };
    }
    Some(node)
}

/// The path of the smallest subtree holding every panel in `panels`.
fn smallest_holding(node: &Node, panels: &[PanelId], path: String) -> String {
    if let Node::Split { a, b, .. } = node {
        if panels.iter().all(|p| a.holds(*p)) {
            return smallest_holding(a, panels, format!("{path}a"));
        }
        if panels.iter().all(|p| b.holds(*p)) {
            return smallest_holding(b, panels, format!("{path}b"));
        }
    }
    path
}

fn first_other(area: &Node, panel: PanelId) -> Option<PanelId> {
    match area {
        Node::Tabs { tabs, .. } => tabs.iter().copied().find(|p| *p != panel),
        _ => None,
    }
}

/// Paint every area's tab strip, register its tabs, register every splitter,
/// and apply this frame's splitter drags, tab clicks and tab drops to
/// `root`. Call after the panels are drawn, so the splitter bands sit above
/// the panel edges they overlap. Returns whether the tree changed in a way
/// worth persisting: a finished splitter drag, a tab brought forward, a tab
/// dropped somewhere new, or a panel closed (named in the result).
pub fn interact(ui: &mut egui::Ui, root: &mut Node, layout: &Layout) -> Interaction {
    let mut changed = false;
    let mut dropped: Option<(PanelId, Pos2)> = None;
    let mut closing: Option<PanelId> = None;
    let closable = layout.areas.iter().map(|area| area.tabs.len()).sum::<usize>() > 1;
    for area in &layout.areas {
        let strip = Rect::from_min_max(area.rect.min, pos2(area.rect.max.x, (area.rect.min.y + TAB_H).min(area.rect.max.y)));
        ui.painter().rect_filled(strip, 0.0, crate::ui::BG_HEADER);
        ui.painter().hline(strip.x_range(), strip.max.y - 0.5, egui::Stroke::new(1.0, crate::ui::LINE_DARK));
        let mut x = strip.min.x;
        for (index, panel) in area.tabs.iter().enumerate() {
            let active = index == area.active;
            let font = egui::FontId::proportional(11.0);
            let colour = if active { crate::ui::TEXT_HI } else { crate::ui::TEXT_LO };
            let galley = ui.painter().layout_no_wrap(panel.title().to_string(), font, colour);
            let extra = if closable { CLOSE_W } else { 0.0 };
            let width = (galley.size().x + 20.0 + extra).min((strip.max.x - x).max(0.0));
            let tab = Rect::from_min_max(pos2(x, strip.min.y), pos2(x + width, strip.max.y));
            x += width;
            if active {
                ui.painter().rect_filled(tab, 0.0, crate::ui::BG_PANEL);
                ui.painter().hline(tab.x_range(), tab.min.y + 1.0, egui::Stroke::new(2.0, crate::ui::ACCENT));
            }
            ui.painter().galley(pos2(tab.min.x + 10.0, tab.center().y - galley.size().y / 2.0), galley, colour);
            let response = ui.interact(tab, egui::Id::new(format!("ff-dock-tab-{}", panel.key())), egui::Sense::click_and_drag());
            if response.clicked()
                && !active
                && let Some(Node::Tabs { active: shown, .. }) = root.at_path_mut(&area.path)
            {
                *shown = index;
                changed = true;
            }
            if response.dragged()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                paint_drop_target(ui, layout, pointer);
            }
            if response.drag_stopped()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                dropped = Some((*panel, pointer));
            }
            // Registered after the tab, so the button takes its own clicks.
            if closable && tab.width() > CLOSE_W + 6.0 {
                let button = Rect::from_center_size(pos2(tab.max.x - 4.0 - CLOSE_W / 2.0, tab.center().y), vec2(CLOSE_W, CLOSE_W));
                let close = ui.interact(button, egui::Id::new(format!("ff-dock-close-{}", panel.key())), egui::Sense::click());
                let glyph = if close.hovered() { crate::ui::TEXT_HI } else { crate::ui::TEXT_LO };
                if close.hovered() {
                    ui.painter().rect_filled(button, 2.0, crate::ui::ACCENT_DIM);
                }
                let r = 3.5;
                let c = button.center();
                let stroke = egui::Stroke::new(1.2, glyph);
                ui.painter().line_segment([c + vec2(-r, -r), c + vec2(r, r)], stroke);
                ui.painter().line_segment([c + vec2(-r, r), c + vec2(r, -r)], stroke);
                if close.on_hover_text(format!("Close {}", panel.title())).clicked() {
                    closing = Some(*panel);
                }
            }
        }
    }
    for splitter in &layout.splitters {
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
        changed |= response.drag_stopped();
    }
    if let Some((panel, pointer)) = dropped
        && let Some((target, zone)) = drop_target(layout, pointer)
        && let Some(tree) = move_panel(root, panel, target, zone)
    {
        *root = tree;
        changed = true;
    }
    let closed = closing.and_then(|panel| close(root, panel).map(|tree| (panel, tree)));
    if let Some((_, tree)) = &closed {
        *root = tree.clone();
        changed = true;
    }
    Interaction { changed, closed: closed.map(|(panel, _)| panel) }
}

/// What [`interact`] did to the tree this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Interaction {
    /// The tree changed in a way worth saving.
    pub changed: bool,
    /// The panel whose close button was clicked, now out of the tree.
    pub closed: Option<PanelId>,
}

/// The area under `pointer` (by the panel it shows) and the zone in it.
fn drop_target(layout: &Layout, pointer: Pos2) -> Option<(PanelId, Zone)> {
    layout.areas.iter().find_map(|area| {
        let zone = zone_at(area.rect, pointer)?;
        Some((*area.tabs.get(area.active)?, zone))
    })
}

/// While a tab is dragged, shade where it would land, above the panels.
fn paint_drop_target(ui: &egui::Ui, layout: &Layout, pointer: Pos2) {
    let Some(area) = layout.areas.iter().find(|area| area.rect.contains(pointer)) else { return };
    let Some(zone) = zone_at(area.rect, pointer) else { return };
    let r = area.rect;
    let shade = match zone {
        Zone::Center => r,
        Zone::Left => Rect::from_min_max(r.min, pos2(r.center().x, r.max.y)),
        Zone::Right => Rect::from_min_max(pos2(r.center().x, r.min.y), r.max),
        Zone::Top => Rect::from_min_max(r.min, pos2(r.max.x, r.center().y)),
        Zone::Bottom => Rect::from_min_max(pos2(r.min.x, r.center().y), r.max),
    };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("ff-dock-drop")));
    painter.rect_filled(shade, 0.0, crate::ui::ACCENT.gamma_multiply(0.25));
    painter.rect_stroke(shade, 0.0, egui::Stroke::new(1.0, crate::ui::ACCENT), egui::StrokeKind::Inside);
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
    fn a_drop_zone_is_the_nearest_edge_band_or_the_middle() {
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        assert_eq!(zone_at(area, pos2(200.0, 150.0)), Some(Zone::Center));
        assert_eq!(zone_at(area, pos2(200.0, 10.0)), Some(Zone::Center), "the tab strip stacks");
        assert_eq!(zone_at(area, pos2(20.0, 150.0)), Some(Zone::Left));
        assert_eq!(zone_at(area, pos2(390.0, 150.0)), Some(Zone::Right));
        assert_eq!(zone_at(area, pos2(200.0, 50.0)), Some(Zone::Top));
        assert_eq!(zone_at(area, pos2(200.0, 290.0)), Some(Zone::Bottom));
        assert_eq!(zone_at(area, pos2(30.0, 280.0)), Some(Zone::Bottom), "the nearer of two bands");
        assert_eq!(zone_at(area, pos2(500.0, 150.0)), None);
    }

    #[test]
    fn moving_a_panel_stacks_splits_and_collapses() {
        use PanelId as P;
        let root = Node::editing();
        // Stack the inspector on the media bin: its column closes.
        let stacked = move_panel(&root, P::Inspector, P::MediaBin, Zone::Center).expect("a move");
        assert_eq!(
            stacked,
            split(
                Axis::Row,
                0.2,
                split(Axis::Column, 0.46, Node::Leaf(P::SourceMonitor), Node::Tabs { tabs: vec![P::MediaBin, P::Inspector], active: 1 }),
                split(Axis::Column, 0.693_627, Node::Leaf(P::ProgramMonitor), Node::Leaf(P::Timeline)),
            )
        );
        // Split it back out of its group, to the group's right.
        let back = move_panel(&stacked, P::Inspector, P::Inspector, Zone::Right).expect("a split of its own group");
        assert_eq!(
            back,
            split(
                Axis::Row,
                0.2,
                split(Axis::Column, 0.46, Node::Leaf(P::SourceMonitor), split(Axis::Row, 0.5, Node::Leaf(P::MediaBin), Node::Leaf(P::Inspector))),
                split(Axis::Column, 0.693_627, Node::Leaf(P::ProgramMonitor), Node::Leaf(P::Timeline)),
            )
        );
        assert_eq!(move_panel(&root, P::Timeline, P::Timeline, Zone::Left), None, "a lone panel on its own edge");
        assert_eq!(move_panel(&stacked, P::Inspector, P::MediaBin, Zone::Center), None, "into the group it is in");
    }

    #[test]
    fn a_tab_group_lays_out_its_active_panel_and_one_area() {
        use PanelId as P;
        let root = split(Axis::Row, 0.5, Node::Tabs { tabs: vec![P::MediaBin, P::Inspector], active: 1 }, Node::Leaf(P::Timeline));
        let layout = layout(&root, body(1600.0, 816.0));
        let shown: Vec<PanelId> = layout.panels.iter().map(|(p, _)| *p).collect();
        assert_eq!(shown, vec![P::Inspector, P::Timeline], "only the active tab draws");
        assert_eq!(layout.areas.len(), 2);
        assert_eq!(layout.areas[0].tabs, vec![P::MediaBin, P::Inspector]);
        assert_eq!(root.min_size().y, 200.0, "the tallest minimum of the group and its neighbour");
        assert_eq!(content_rect(layout.areas[1].rect).min.y, layout.areas[1].rect.min.y + TAB_H);
    }

    #[test]
    fn paths_reach_the_split_they_name() {
        let mut root = Node::editing();
        assert!(matches!(root.at_path_mut("rba"), Some(Node::Split { axis: Axis::Column, .. })));
        assert!(matches!(root.at_path_mut("rbb"), Some(Node::Leaf(PanelId::Inspector))));
        assert!(root.at_path_mut("rbbb").is_none(), "a leaf has no children");
        assert!(root.at_path_mut("x").is_none(), "a path starts at the root");
    }

    #[test]
    fn closing_every_panel_but_one_and_reopening_them_in_any_order_rebuilds_each_default() {
        for workspace in Workspace::ALL {
            let default = Node::default_for(workspace);
            let panels = default.panels();
            let orders = [panels.clone(), panels.iter().rev().copied().collect::<Vec<_>>()];
            for order in orders {
                let mut tree = default.clone();
                for panel in &order[1..] {
                    tree = close(&tree, *panel).expect("an open panel that is not the last closes");
                }
                assert_eq!(tree.panels(), vec![order[0]], "{workspace:?}: one panel is left");
                assert!(close(&tree, order[0]).is_none(), "{workspace:?}: the last panel stays");
                for panel in order[1..].iter().rev() {
                    tree = reopen(&tree, &default, *panel).expect("a closed panel reopens");
                }
                assert_eq!(tree, default, "{workspace:?}: reopening in reverse of closing rebuilt the default");
            }
        }
    }

    #[test]
    fn reopen_refuses_an_open_panel_or_one_the_workspace_does_not_have() {
        let default = Node::editing();
        assert!(reopen(&default, &default, PanelId::Timeline).is_none(), "already open");
        assert!(reopen(&default, &default, PanelId::Export).is_none(), "not an Editing panel");
        assert!(close(&default, PanelId::Export).is_none(), "nothing to close");
    }
}
