//! Read-only mini flowchart / jump topology preview for the「流程」tab.
//!
//! The visual editor edits one node at a time, so users lose sight of the whole
//! execution topology: branches, `on_error` fallbacks, `[JumpBack]` loops and
//! dangling references. This module builds a deterministic layered graph from a
//! [`FlowWorkspace`] task and paints it with a compact, non-editable
//! [`egui::Painter`] renderer.
//!
//! Design constraints:
//! - Only stable `NodeDraft` / `NextTarget` methods are used, so the graph keeps
//!   working while recognition/action editors are extended elsewhere.
//! - Arrowheads are painted geometrically instead of using Unicode arrow glyphs:
//!   the embedded CJK font subset has no arrow coverage, and missing glyphs would
//!   render as tofu boxes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};

use crate::flow::{DiagnosticLevel, FlowDiagnostic, FlowWorkspace, NextTarget};
use crate::theme;

/// Logical node width in canvas units.
pub const NODE_W: f32 = 164.0;
/// Logical node height in canvas units.
pub const NODE_H: f32 = 54.0;
/// Horizontal gap between two layers.
pub const COL_GAP: f32 = 54.0;
/// Vertical gap between two rows inside one layer.
pub const ROW_GAP: f32 = 22.0;
/// Canvas padding on every side.
pub const PADDING: f32 = 24.0;

/// Extra vertical gap that separates the orphan band from the main flow.
const ORPHAN_GAP: f32 = 46.0;
/// Extra top padding so back-edge arcs never clip above the entry layer.
const BACK_PAD_TOP: f32 = 42.0;
/// Extra bottom padding for the same reason (breathing room below the arcs).
const BACK_PAD_BOTTOM: f32 = 18.0;
const MIN_ZOOM: f32 = 0.35;
const MAX_ZOOM: f32 = 2.2;
const ZOOM_STEP: f32 = 1.15;

/// How one edge leaves its source node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeKind {
    /// Plain `next` edge that advances to a later layer.
    Next,
    /// `on_error` fallback edge.
    OnError,
    /// `[JumpBack]` loop edge.
    JumpBack,
    /// Edge that points backwards or to itself, i.e. an explicit pipeline cycle.
    CycleBack,
}

impl EdgeKind {
    fn is_back_edge(self) -> bool {
        matches!(self, Self::JumpBack | Self::CycleBack)
    }
}

/// Visual severity of one node, resolved once while building the graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeStatus {
    Normal,
    MissingTemplate,
    Warning,
    Error,
    Disabled,
    MissingTarget,
}

/// One drawable node of the mini flowchart.
#[derive(Debug, Clone)]
pub struct GraphNode {
    /// Pipeline node key.
    pub name: String,
    /// Human title (`doc` when present, otherwise `name`).
    pub title: String,
    /// Compact `recognition → action` signature.
    pub subtitle: String,
    pub is_entry: bool,
    pub is_orphan: bool,
    /// Placeholder for a referenced node that does not exist in the workspace.
    pub is_missing_def: bool,
    pub status: NodeStatus,
    pub diagnostic_notes: Vec<String>,
    /// Column index (BFS depth from the entry).
    pub layer: usize,
    /// Row index inside the layer.
    pub row: usize,
    /// Logical canvas rectangle (unscaled).
    pub rect: Rect,
    /// Outgoing `next` target count (used by tooltips and priority badges).
    pub next_count: usize,
    /// Outgoing `on_error` target count (used by tooltips).
    pub on_error_count: usize,
}

/// One directed connection between two [`GraphNode`]s.
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub from: usize,
    pub to: usize,
    pub kind: EdgeKind,
    /// 1-based priority inside the source node's `next` / `on_error` list.
    pub order_index: usize,
    pub is_self_loop: bool,
}

/// Fully laid-out preview of a single task.
#[derive(Debug, Clone)]
pub struct TaskGraph {
    pub task_name: String,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    pub canvas_size: egui::Vec2,
    pub reachable_count: usize,
    pub orphan_count: usize,
    pub cycle_edge_count: usize,
    pub missing_ref_count: usize,
}

impl TaskGraph {
    fn empty() -> Self {
        Self {
            task_name: String::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            canvas_size: Vec2::new(PADDING * 2.0, PADDING * 2.0),
            reachable_count: 0,
            orphan_count: 0,
            cycle_edge_count: 0,
            missing_ref_count: 0,
        }
    }
}

/// Collects nodes while the graph is discovered, keeping BFS order stable.
struct GraphBuilder<'a> {
    ws: &'a FlowWorkspace,
    diagnostics: &'a [FlowDiagnostic],
    image_root: &'a Path,
    entry: String,
    nodes: Vec<GraphNode>,
    index: BTreeMap<String, usize>,
}

impl GraphBuilder<'_> {
    fn describe(&self, name: &str, layer: usize) -> GraphNode {
        let Some(draft) = self.ws.node(name) else {
            return GraphNode {
                name: name.to_owned(),
                title: name.to_owned(),
                subtitle: "断链：目标节点不存在".to_owned(),
                is_entry: name == self.entry,
                is_orphan: false,
                is_missing_def: true,
                status: NodeStatus::MissingTarget,
                diagnostic_notes: vec![format!("引用的目标节点「{name}」不在 pipeline 中")],
                layer,
                row: 0,
                rect: Rect::NOTHING,
                next_count: 0,
                on_error_count: 0,
            };
        };

        let mut notes: Vec<String> = Vec::new();
        let mut has_error = false;
        let mut has_warning = false;
        for diag in self.diagnostics {
            if diag.node_name.as_deref() != Some(name) {
                continue;
            }
            if !notes.contains(&diag.message) {
                notes.push(diag.message.clone());
            }
            if diag.level == DiagnosticLevel::Error {
                has_error = true;
            } else {
                has_warning = true;
            }
        }

        let missing_templates: Vec<String> = draft
            .referenced_templates()
            .into_iter()
            .filter(|tpl| !self.image_root.join(tpl).is_file())
            .collect();
        for tpl in &missing_templates {
            let note = format!("缺少模板图：{tpl}");
            if !notes.contains(&note) {
                notes.push(note);
            }
        }

        let status = if has_error {
            NodeStatus::Error
        } else if !missing_templates.is_empty() {
            NodeStatus::MissingTemplate
        } else if has_warning {
            NodeStatus::Warning
        } else if !draft.enabled {
            NodeStatus::Disabled
        } else {
            NodeStatus::Normal
        };

        GraphNode {
            name: name.to_owned(),
            title: draft.display_title().to_owned(),
            subtitle: format!(
                "{} \u{2192} {}",
                draft.recognition.kind_id(),
                draft.action.kind_id()
            ),
            is_entry: name == self.entry,
            is_orphan: false,
            is_missing_def: false,
            status,
            diagnostic_notes: notes,
            layer,
            row: 0,
            rect: Rect::NOTHING,
            next_count: draft.next.len(),
            on_error_count: draft.on_error.len(),
        }
    }

    /// Returns `(node index, was just created)`.
    fn ensure_node(&mut self, name: &str, layer: usize) -> (usize, bool) {
        if let Some(&idx) = self.index.get(name) {
            return (idx, false);
        }
        let node = self.describe(name, layer);
        let idx = self.nodes.len();
        self.nodes.push(node);
        self.index.insert(name.to_owned(), idx);
        (idx, true)
    }
}

/// Builds the layered, fully positioned graph for `tasks[task_idx]`.
///
/// Invalid task indices produce an empty graph instead of panicking, so the
/// preview stays usable while tasks are created or deleted.
pub fn build_task_graph(
    ws: &FlowWorkspace,
    task_idx: usize,
    diagnostics: &[FlowDiagnostic],
    image_root: &Path,
    include_orphans: bool,
) -> TaskGraph {
    let Some(task) = ws.tasks.get(task_idx) else {
        return TaskGraph::empty();
    };
    let task_name = task.name.clone();
    let entry = task.entry.trim().to_owned();

    let mut builder = GraphBuilder {
        ws,
        diagnostics,
        image_root,
        entry: entry.clone(),
        nodes: Vec::new(),
        index: BTreeMap::new(),
    };

    // Deterministic BFS: `next` targets are visited before `on_error` targets and
    // the first discovery of a node defines its shortest-path layer.
    let mut queue: VecDeque<usize> = VecDeque::new();
    if !entry.is_empty() {
        let (root, _) = builder.ensure_node(&entry, 0);
        queue.push_back(root);
    }
    while let Some(curr) = queue.pop_front() {
        if builder.nodes[curr].is_missing_def {
            continue;
        }
        let name = builder.nodes[curr].name.clone();
        let layer = builder.nodes[curr].layer;
        let Some(draft) = builder.ws.node(&name) else {
            continue;
        };
        let targets: Vec<String> = draft
            .next
            .iter()
            .chain(draft.on_error.iter())
            .filter_map(|target| target.referenced_node().map(str::to_owned))
            .collect();
        for target in targets {
            let (idx, is_new) = builder.ensure_node(&target, layer + 1);
            if is_new && !builder.nodes[idx].is_missing_def {
                queue.push_back(idx);
            }
        }
    }

    if include_orphans {
        for name in ws.task_unlinked_sibling_nodes(task_idx) {
            if builder.index.contains_key(&name) {
                continue;
            }
            let (idx, _) = builder.ensure_node(&name, 0);
            builder.nodes[idx].is_orphan = true;
        }
    }

    let mut edges: Vec<GraphEdge> = Vec::new();
    let mut cycle_edge_count = 0usize;
    let node_count = builder.nodes.len();
    for from in 0..node_count {
        if builder.nodes[from].is_missing_def || builder.nodes[from].is_orphan {
            continue;
        }
        let name = builder.nodes[from].name.clone();
        let Some(draft) = ws.node(&name) else {
            continue;
        };
        link_targets(
            from,
            &draft.next,
            false,
            &builder.nodes,
            &builder.index,
            &mut edges,
            &mut cycle_edge_count,
        );
        link_targets(
            from,
            &draft.on_error,
            true,
            &builder.nodes,
            &builder.index,
            &mut edges,
            &mut cycle_edge_count,
        );
    }

    let reachable_count = builder
        .nodes
        .iter()
        .filter(|node| !node.is_missing_def && !node.is_orphan)
        .count();
    let missing_ref_count = builder
        .nodes
        .iter()
        .filter(|node| node.is_missing_def && !node.is_entry)
        .count();
    let orphan_count = builder.nodes.iter().filter(|node| node.is_orphan).count();

    let mut nodes = builder.nodes;
    let canvas_size = plan_layout(&mut nodes, &edges);

    TaskGraph {
        task_name,
        nodes,
        edges,
        canvas_size,
        reachable_count,
        orphan_count,
        cycle_edge_count,
        missing_ref_count,
    }
}

fn link_targets(
    from: usize,
    targets: &[NextTarget],
    on_error: bool,
    nodes: &[GraphNode],
    index: &BTreeMap<String, usize>,
    edges: &mut Vec<GraphEdge>,
    cycle_edge_count: &mut usize,
) {
    for (pos, target) in targets.iter().enumerate() {
        let Some(name) = target.referenced_node() else {
            continue;
        };
        let Some(&to) = index.get(name) else {
            continue;
        };
        let is_self_loop = from == to;
        let kind = if target.is_jump_back() {
            EdgeKind::JumpBack
        } else if on_error {
            EdgeKind::OnError
        } else if is_self_loop || nodes[to].layer <= nodes[from].layer {
            EdgeKind::CycleBack
        } else {
            EdgeKind::Next
        };
        if kind == EdgeKind::CycleBack {
            *cycle_edge_count += 1;
        }
        edges.push(GraphEdge {
            from,
            to,
            kind,
            order_index: pos + 1,
            is_self_loop,
        });
    }
}

/// Assigns `layer`/`row`/`rect` and returns the logical canvas size.
fn plan_layout(nodes: &mut [GraphNode], edges: &[GraphEdge]) -> Vec2 {
    let max_layer = nodes
        .iter()
        .filter(|node| !node.is_orphan)
        .map(|node| node.layer)
        .max();
    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); max_layer.map_or(0, |layer| layer + 1)];
    for (idx, node) in nodes.iter().enumerate() {
        if node.is_orphan {
            continue;
        }
        if let Some(bucket) = buckets.get_mut(node.layer) {
            bucket.push(idx);
        }
    }

    // One forward barycenter pass: order every layer by the mean position of its
    // predecessors, keeping discovery order as the tie-breaker.
    for layer in 1..buckets.len() {
        let prev: BTreeMap<usize, f32> = buckets[layer - 1]
            .iter()
            .enumerate()
            .map(|(pos, &idx)| (idx, pos as f32))
            .collect();
        let mut scored: Vec<(f32, usize)> = Vec::with_capacity(buckets[layer].len());
        for &idx in &buckets[layer] {
            let mut sum = 0.0f32;
            let mut count = 0usize;
            for edge in edges {
                if edge.to != idx {
                    continue;
                }
                if let Some(&pos) = prev.get(&edge.from) {
                    sum += pos;
                    count += 1;
                }
            }
            let key = if count == 0 {
                f32::MAX
            } else {
                sum / count as f32
            };
            scored.push((key, idx));
        }
        scored.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        buckets[layer] = scored.into_iter().map(|(_, idx)| idx).collect();
    }

    let has_back_edges = edges
        .iter()
        .any(|edge| edge.kind.is_back_edge() || edge.is_self_loop);
    let top_pad = if has_back_edges { BACK_PAD_TOP } else { 0.0 };
    let bottom_pad = if has_back_edges { BACK_PAD_BOTTOM } else { 0.0 };
    let y_of = |row: usize| PADDING + top_pad + row as f32 * (NODE_H + ROW_GAP);
    let main_rows = buckets.iter().map(Vec::len).max().unwrap_or(0);

    for (layer, members) in buckets.iter().enumerate() {
        for (row, &idx) in members.iter().enumerate() {
            nodes[idx].row = row;
            nodes[idx].rect = Rect::from_min_size(
                Pos2::new(PADDING + layer as f32 * (NODE_W + COL_GAP), y_of(row)),
                Vec2::new(NODE_W, NODE_H),
            );
        }
    }

    let orphans: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.is_orphan)
        .map(|(idx, _)| idx)
        .collect();
    let orphan_y = if main_rows > 0 {
        y_of(main_rows) + ORPHAN_GAP
    } else {
        y_of(0)
    };
    for (col, &idx) in orphans.iter().enumerate() {
        nodes[idx].layer = col;
        nodes[idx].row = main_rows;
        nodes[idx].rect = Rect::from_min_size(
            Pos2::new(PADDING + col as f32 * (NODE_W + COL_GAP), orphan_y),
            Vec2::new(NODE_W, NODE_H),
        );
    }

    let cols = buckets.len().max(orphans.len()).max(1);
    let width = PADDING * 2.0 + cols as f32 * NODE_W + cols.saturating_sub(1) as f32 * COL_GAP;
    let bottom = if !orphans.is_empty() {
        orphan_y + NODE_H
    } else if main_rows > 0 {
        y_of(main_rows - 1) + NODE_H
    } else {
        PADDING + top_pad
    };
    let height = bottom + PADDING + bottom_pad;
    Vec2::new(width.max(PADDING * 2.0), height.max(PADDING * 2.0))
}

/// View state of the mini flowchart widget.
#[derive(Debug, Clone)]
pub struct MiniFlowchartState {
    pub zoom: f32,
    pub show_orphans: bool,
}

impl Default for MiniFlowchartState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            show_orphans: true,
        }
    }
}

/// Paints the read-only flowchart and returns the clicked node name, if any.
///
/// `expanded_nodes` highlights the node currently expanded in the visual editor.
/// The widget never mutates the workspace: callers receive a node name and
/// decide what to do with the selection.
pub fn render_mini_flowchart(
    ui: &mut egui::Ui,
    graph: &TaskGraph,
    state: &mut MiniFlowchartState,
    expanded_nodes: &BTreeSet<String>,
    max_height: f32,
) -> Option<String> {
    if summary_bar(ui, graph, state) {
        let avail_w = (ui.available_width() - 12.0).max(120.0);
        let avail_h = (max_height - 12.0).max(120.0);
        let fit_w = avail_w / graph.canvas_size.x.max(1.0);
        let fit_h = avail_h / graph.canvas_size.y.max(1.0);
        state.zoom = fit_w.min(fit_h).clamp(MIN_ZOOM, 1.2);
    }

    if graph.nodes.is_empty() {
        ui.label(
            egui::RichText::new("当前任务还没有可分层的节点，先在下方添加步骤。")
                .size(12.0)
                .color(theme::tertiary_label()),
        );
        return None;
    }

    let zoom = state.zoom;
    let show_orphans = state.show_orphans;
    let mut clicked: Option<String> = None;

    egui::ScrollArea::both()
        .id_salt("maa5771-mini-flowchart")
        .auto_shrink([false, false])
        .max_height(max_height.max(160.0))
        .show(ui, |ui| {
            let (canvas_rect, _canvas_resp) =
                ui.allocate_exact_size(graph.canvas_size * zoom, egui::Sense::click());
            let painter = ui.painter_at(canvas_rect);
            painter.rect_filled(
                canvas_rect,
                egui::CornerRadius::same(12),
                theme::surface_muted().gamma_multiply(if theme::is_dark() { 0.65 } else { 0.45 }),
            );

            let node_rect = |node: &GraphNode| {
                Rect::from_min_size(
                    canvas_rect.min + node.rect.min.to_vec2() * zoom,
                    node.rect.size() * zoom,
                )
            };
            let visible = |node: &GraphNode| show_orphans || !node.is_orphan;

            for edge in &graph.edges {
                let (Some(from), Some(to)) = (graph.nodes.get(edge.from), graph.nodes.get(edge.to))
                else {
                    continue;
                };
                if !visible(from) || !visible(to) {
                    continue;
                }
                let from_rect = node_rect(from);
                let to_rect = node_rect(to);
                let color = edge_color(edge.kind);
                let source_anchor = Pos2::new(from_rect.right(), from_rect.center().y);
                if edge.kind.is_back_edge() || edge.is_self_loop {
                    paint_back_edge(&painter, edge, from_rect, to_rect, color);
                } else {
                    paint_flow_edge(&painter, from_rect, to_rect, color, edge.kind);
                }
                if from.next_count > 1 && edge.kind == EdgeKind::Next {
                    paint_badge(
                        &painter,
                        source_anchor
                            + Vec2::new(13.0, -11.0 - 13.0 * (edge.order_index - 1) as f32),
                        edge.order_index,
                    );
                }
            }

            for (idx, node) in graph.nodes.iter().enumerate() {
                if !visible(node) {
                    continue;
                }
                let rect = node_rect(node);
                let response = ui.interact(
                    rect,
                    ui.id().with(("maa5771-graph-node", idx)),
                    egui::Sense::click(),
                );
                paint_node(
                    &painter,
                    node,
                    rect,
                    response.hovered(),
                    expanded_nodes.contains(&node.name),
                );
                if response.hovered() && !node.is_missing_def {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let response = response.on_hover_ui(|ui| node_tooltip(ui, node));
                if response.clicked() && !node.is_missing_def {
                    clicked = Some(node.name.clone());
                }
            }
        });

    clicked
}

/// Compact toolbar. Returns `true` when the user asked to fit the canvas.
fn summary_bar(ui: &mut egui::Ui, graph: &TaskGraph, state: &mut MiniFlowchartState) -> bool {
    let mut fit_requested = false;
    ui.horizontal_wrapped(|ui| {
        summary_pill(
            ui,
            &format!("节点 {}", graph.reachable_count),
            theme::blue(),
        );
        summary_pill(
            ui,
            &format!("循环 {}", graph.cycle_edge_count),
            if graph.cycle_edge_count > 0 {
                theme::red()
            } else {
                theme::tertiary_label()
            },
        );
        summary_pill(
            ui,
            &format!("断链 {}", graph.missing_ref_count),
            if graph.missing_ref_count > 0 {
                theme::orange()
            } else {
                theme::tertiary_label()
            },
        );
        summary_pill(
            ui,
            &format!("孤立 {}", graph.orphan_count),
            if graph.orphan_count > 0 {
                theme::purple()
            } else {
                theme::tertiary_label()
            },
        );
        ui.add_space(4.0);
        edge_legend(ui, EdgeKind::Next, "next 实线");
        edge_legend(ui, EdgeKind::OnError, "on_error 虚线");
        edge_legend(ui, EdgeKind::JumpBack, "jump_back / 循环 回弧");
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new("孤立节点")
                .size(11.0)
                .color(theme::secondary_label()),
        );
        theme::switch(ui, &mut state.show_orphans);
        ui.add_space(8.0);
        if ui
            .add(egui::Button::new("-").min_size(Vec2::new(24.0, 22.0)))
            .on_hover_text("缩小画布")
            .clicked()
        {
            state.zoom = (state.zoom / ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
        }
        if ui
            .add(egui::Button::new("100%").min_size(Vec2::new(42.0, 22.0)))
            .on_hover_text("恢复 1:1 缩放")
            .clicked()
        {
            state.zoom = 1.0;
        }
        if ui
            .add(egui::Button::new("适应").min_size(Vec2::new(38.0, 22.0)))
            .on_hover_text("缩放到完整可见")
            .clicked()
        {
            fit_requested = true;
        }
        if ui
            .add(egui::Button::new("+").min_size(Vec2::new(24.0, 22.0)))
            .on_hover_text("放大画布")
            .clicked()
        {
            state.zoom = (state.zoom * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM);
        }
        ui.label(
            egui::RichText::new(format!("{:.0}%", state.zoom * 100.0))
                .size(10.5)
                .color(theme::tertiary_label()),
        );
    });
    fit_requested
}

fn summary_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(11.0).color(color).strong());
        });
}

fn edge_legend(ui: &mut egui::Ui, kind: EdgeKind, label: &str) {
    let color = edge_color(kind);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(26.0, 12.0), egui::Sense::hover());
    let painter = ui.painter().clone();
    let y = rect.center().y;
    match kind {
        EdgeKind::Next => {
            painter.line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                Stroke::new(1.6, color),
            );
        }
        EdgeKind::OnError => {
            let path = [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)];
            for shape in egui::Shape::dashed_line(&path, Stroke::new(1.4, color), 4.0, 3.0) {
                painter.add(shape);
            }
        }
        _ => {
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                [
                    Pos2::new(rect.left(), rect.bottom()),
                    Pos2::new(rect.left() + 5.0, rect.top() - 4.0),
                    Pos2::new(rect.right() - 5.0, rect.top() - 4.0),
                    Pos2::new(rect.right(), rect.bottom()),
                ],
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.4, color),
            ));
        }
    }
    ui.label(
        egui::RichText::new(label)
            .size(10.5)
            .color(theme::secondary_label()),
    );
}

fn edge_color(kind: EdgeKind) -> Color32 {
    match kind {
        EdgeKind::Next => theme::blue(),
        EdgeKind::OnError => theme::orange(),
        EdgeKind::JumpBack => theme::gold(),
        EdgeKind::CycleBack => theme::red(),
    }
}

fn status_color(status: NodeStatus) -> Color32 {
    match status {
        NodeStatus::Normal => theme::blue(),
        NodeStatus::MissingTemplate => theme::orange(),
        NodeStatus::Warning => theme::gold(),
        NodeStatus::Error | NodeStatus::MissingTarget => theme::red(),
        NodeStatus::Disabled => theme::tertiary_label(),
    }
}

fn status_label(status: NodeStatus) -> &'static str {
    match status {
        NodeStatus::Normal => "正常",
        NodeStatus::MissingTemplate => "缺模板",
        NodeStatus::Warning => "待补齐",
        NodeStatus::Error => "错误",
        NodeStatus::Disabled => "已禁用",
        NodeStatus::MissingTarget => "断链",
    }
}

/// Draws a `next` / `on_error` edge.
fn paint_flow_edge(
    painter: &egui::Painter,
    from_rect: Rect,
    to_rect: Rect,
    color: Color32,
    kind: EdgeKind,
) {
    let start = Pos2::new(from_rect.right(), from_rect.center().y);
    let tip = Pos2::new(to_rect.left(), to_rect.center().y);
    let bend = ((tip.x - start.x).abs() * 0.5).max(28.0);
    let points = [
        start,
        Pos2::new(start.x + bend, start.y),
        Pos2::new(tip.x - bend, tip.y),
        tip,
    ];
    match kind {
        EdgeKind::OnError => {
            let polyline = cubic_polyline(points, 20);
            for shape in egui::Shape::dashed_line(&polyline, Stroke::new(1.4, color), 6.0, 4.0) {
                painter.add(shape);
            }
            let approach = polyline
                .get(polyline.len().saturating_sub(3))
                .copied()
                .unwrap_or(start);
            paint_arrow_head(painter, tip, approach, color, 6.5);
        }
        _ => {
            painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                points,
                false,
                Color32::TRANSPARENT,
                Stroke::new(1.6, color),
            ));
            paint_arrow_head(painter, tip, cubic_point(points, 0.9), color, 7.0);
        }
    }
}

/// Draws a `[JumpBack]` / cycle arc that lifts above the nodes.
fn paint_back_edge(
    painter: &egui::Painter,
    edge: &GraphEdge,
    from_rect: Rect,
    to_rect: Rect,
    color: Color32,
) {
    let points = if edge.is_self_loop {
        [
            Pos2::new(from_rect.right(), from_rect.center().y - 8.0),
            Pos2::new(from_rect.right() + 32.0, from_rect.center().y - 16.0),
            Pos2::new(from_rect.right() + 24.0, from_rect.top() - 28.0),
            Pos2::new(from_rect.center().x + 16.0, from_rect.top()),
        ]
    } else {
        let start = Pos2::new(from_rect.center().x, from_rect.top());
        let tip = Pos2::new(to_rect.center().x, to_rect.top());
        let distance = (tip - start).length().max(40.0);
        let lift = (20.0 + distance * 0.16).clamp(24.0, 50.0);
        [
            start,
            Pos2::new(start.x, start.y - lift),
            Pos2::new(tip.x, tip.y - lift),
            tip,
        ]
    };
    painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
        points,
        false,
        Color32::TRANSPARENT,
        Stroke::new(1.5, color),
    ));
    paint_arrow_head(painter, points[3], cubic_point(points, 0.92), color, 7.0);
}

fn paint_arrow_head(painter: &egui::Painter, tip: Pos2, from: Pos2, color: Color32, size: f32) {
    let dir = tip - from;
    if dir.length_sq() < 0.01 {
        return;
    }
    let dir = dir.normalized();
    if !dir.x.is_finite() || !dir.y.is_finite() {
        return;
    }
    let normal = Vec2::new(-dir.y, dir.x);
    let base = tip - dir * size;
    painter.add(egui::Shape::convex_polygon(
        vec![
            tip,
            base + normal * (size * 0.5),
            base - normal * (size * 0.5),
        ],
        color,
        Stroke::NONE,
    ));
}

fn paint_badge(painter: &egui::Painter, center: Pos2, index: usize) {
    let radius = 8.0;
    painter.circle_filled(center, radius, theme::surface());
    painter.circle_stroke(center, radius, Stroke::new(1.0, theme::control_border()));
    painter.text(
        center,
        Align2::CENTER_CENTER,
        index.to_string(),
        FontId::proportional(9.5),
        theme::secondary_label(),
    );
}

fn paint_node(
    painter: &egui::Painter,
    node: &GraphNode,
    rect: Rect,
    hovered: bool,
    expanded: bool,
) {
    let accent = status_color(node.status);
    let radius = egui::CornerRadius::same(10);
    painter.rect_filled(rect, radius, theme::surface());

    let stroke = if hovered || expanded {
        Stroke::new(1.8, accent)
    } else {
        Stroke::new(1.0, theme::control_border())
    };
    if node.is_missing_def || node.is_orphan {
        let perimeter = vec![
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
            rect.left_top(),
        ];
        for shape in egui::Shape::dashed_line(&perimeter, stroke, 5.0, 3.5) {
            painter.add(shape);
        }
    } else {
        painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
    }

    if rect.height() >= 22.0 {
        let stripe = Rect::from_min_size(
            rect.min + Vec2::new(1.0, 1.0),
            Vec2::new(4.0, (rect.height() - 2.0).max(2.0)),
        );
        painter.rect_filled(
            stripe,
            egui::CornerRadius {
                nw: 9,
                ne: 0,
                sw: 9,
                se: 0,
            },
            accent,
        );
    }

    let text_painter = painter.with_clip_rect(rect.shrink(1.0));
    let show_entry_pill = node.is_entry && rect.width() >= 96.0 && rect.height() >= 30.0;
    let pill_width = if show_entry_pill { 34.0 } else { 0.0 };
    if show_entry_pill {
        let pill = Rect::from_min_size(
            Pos2::new(rect.right() - 8.0 - 30.0, rect.top() + 6.0),
            Vec2::new(30.0, 14.0),
        );
        painter.rect_filled(
            pill,
            egui::CornerRadius::same(7),
            theme::blue().gamma_multiply(0.18),
        );
        text_painter.text(
            pill.center(),
            Align2::CENTER_CENTER,
            "入口",
            FontId::proportional(9.5),
            theme::blue(),
        );
    }

    let title_color = if node.status == NodeStatus::Disabled {
        theme::tertiary_label()
    } else {
        theme::label()
    };
    let title_max = (rect.width() - 18.0 - pill_width).max(16.0);
    let title_galley = truncated_galley(
        &text_painter,
        &node.title,
        FontId::proportional(12.0),
        title_max,
        title_color,
    );
    let title_height = title_galley.size().y;
    text_painter.galley(rect.min + Vec2::new(10.0, 7.0), title_galley, title_color);

    if rect.height() >= 34.0 {
        let detail = if node.status == NodeStatus::Normal {
            node.subtitle.clone()
        } else {
            format!("{} · {}", status_label(node.status), node.subtitle)
        };
        let detail_color = if node.status == NodeStatus::Normal {
            theme::secondary_label()
        } else {
            accent
        };
        let detail_galley = truncated_galley(
            &text_painter,
            &detail,
            FontId::proportional(10.0),
            (rect.width() - 18.0).max(16.0),
            detail_color,
        );
        let detail_y = (rect.top() + 8.0 + title_height + 3.0)
            .min(rect.bottom() - detail_galley.size().y - 4.0);
        text_painter.galley(
            Pos2::new(rect.left() + 10.0, detail_y),
            detail_galley,
            detail_color,
        );
    }
}

fn node_tooltip(ui: &mut egui::Ui, node: &GraphNode) {
    ui.label(
        egui::RichText::new(&node.name)
            .strong()
            .size(12.0)
            .color(theme::label()),
    );
    if node.title != node.name {
        ui.label(
            egui::RichText::new(&node.title)
                .size(11.5)
                .color(theme::secondary_label()),
        );
    }
    ui.label(
        egui::RichText::new(&node.subtitle)
            .size(11.0)
            .color(theme::secondary_label()),
    );
    ui.label(
        egui::RichText::new(format!(
            "next {} · on_error {}",
            node.next_count, node.on_error_count
        ))
        .size(11.0)
        .color(theme::tertiary_label()),
    );
    ui.label(
        egui::RichText::new(status_label(node.status))
            .size(11.0)
            .color(status_color(node.status)),
    );
    if node.is_entry {
        ui.label(
            egui::RichText::new("任务入口节点")
                .size(10.5)
                .color(theme::blue()),
        );
    }
    if node.is_orphan {
        ui.label(
            egui::RichText::new("孤立节点：未连入入口流程")
                .size(10.5)
                .color(theme::purple()),
        );
    }
    for note in &node.diagnostic_notes {
        ui.label(egui::RichText::new(note).size(10.5).color(theme::orange()));
    }
}

/// Lays `text` out on a single line, eliding with `...` when it is too wide.
fn truncated_galley(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    max_width: f32,
    color: Color32,
) -> Arc<egui::Galley> {
    let full = painter.layout_no_wrap(text.to_owned(), font.clone(), color);
    if full.size().x <= max_width {
        return full;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut low = 0usize;
    let mut high = chars.len();
    while low < high {
        let mid = (low + high).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push_str("...");
        if painter
            .layout_no_wrap(candidate, font.clone(), color)
            .size()
            .x
            <= max_width
        {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut elided: String = chars[..low].iter().collect();
    elided.push_str("...");
    painter.layout_no_wrap(elided, font, color)
}

fn cubic_point(points: [Pos2; 4], t: f32) -> Pos2 {
    let mt = 1.0 - t;
    let a = mt * mt * mt;
    let b = 3.0 * mt * mt * t;
    let c = 3.0 * mt * t * t;
    let d = t * t * t;
    Pos2::new(
        a * points[0].x + b * points[1].x + c * points[2].x + d * points[3].x,
        a * points[0].y + b * points[1].y + c * points[2].y + d * points[3].y,
    )
}

fn cubic_polyline(points: [Pos2; 4], segments: usize) -> Vec<Pos2> {
    let segments = segments.max(2);
    (0..=segments)
        .map(|step| cubic_point(points, step as f32 / segments as f32))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maa5771-graph-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("pipeline")).expect("mkdir pipeline");
        dir
    }

    fn load_ws(tag: &str, entry: &str, pipeline: Value) -> (PathBuf, FlowWorkspace) {
        let dir = temp_dir(tag);
        let iface = json!({
            "group": [{"name": "custom", "label": "自定义"}],
            "task": [{"name": "t1", "entry": entry, "group": ["custom"]}],
        });
        fs::write(
            dir.join("interface.json"),
            serde_json::to_string_pretty(&iface).expect("iface json"),
        )
        .expect("write iface");
        fs::write(
            dir.join("pipeline/starter.json"),
            serde_json::to_string_pretty(&pipeline).expect("pipeline json"),
        )
        .expect("write pipeline");
        let ws = FlowWorkspace::load(&dir.join("interface.json"), &dir.join("pipeline"))
            .expect("load workspace");
        (dir, ws)
    }

    fn plain_step(next: Value) -> Value {
        json!({
            "recognition": {"type": "DirectHit"},
            "action": {"type": "DoNothing"},
            "next": next,
        })
    }

    fn node_by_name<'a>(graph: &'a TaskGraph, name: &str) -> &'a GraphNode {
        graph
            .nodes
            .iter()
            .find(|node| node.name == name)
            .unwrap_or_else(|| panic!("node {name} missing"))
    }

    #[test]
    fn invalid_task_index_yields_empty_graph() {
        let (dir, ws) = load_ws("invalid", "A", json!({"A": plain_step(json!([]))}));
        let graph = build_task_graph(&ws, 7, &[], &dir, true);
        assert!(graph.nodes.is_empty());
        assert!(graph.edges.is_empty());
        assert_eq!(graph.task_name, "");
        assert_eq!(graph.reachable_count, 0);
        assert_eq!(graph.missing_ref_count, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linear_chain_assigns_layers_and_next_edges() {
        let (dir, ws) = load_ws(
            "linear",
            "A",
            json!({
                "A": plain_step(json!(["B"])),
                "B": plain_step(json!(["C"])),
                "C": plain_step(json!([])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, true);
        assert_eq!(graph.nodes.len(), 3);
        assert_eq!(node_by_name(&graph, "A").layer, 0);
        assert_eq!(node_by_name(&graph, "B").layer, 1);
        assert_eq!(node_by_name(&graph, "C").layer, 2);
        assert!(node_by_name(&graph, "A").is_entry);
        assert!(graph.edges.iter().all(|edge| edge.kind == EdgeKind::Next));
        assert_eq!(graph.cycle_edge_count, 0);
        assert_eq!(graph.reachable_count, 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn branch_with_on_error_classifies_edges_and_order() {
        let (dir, ws) = load_ws(
            "branch",
            "A",
            json!({
                "A": {
                    "recognition": {"type": "DirectHit"},
                    "action": {"type": "DoNothing"},
                    "next": ["B", "C"],
                    "on_error": ["D"],
                },
                "B": plain_step(json!([])),
                "C": plain_step(json!([])),
                "D": plain_step(json!([])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, false);
        let from_a: Vec<&GraphEdge> = graph
            .edges
            .iter()
            .filter(|edge| graph.nodes[edge.from].name == "A")
            .collect();
        assert_eq!(from_a.len(), 3);
        let to_b = from_a
            .iter()
            .find(|edge| graph.nodes[edge.to].name == "B")
            .expect("B edge");
        assert_eq!(to_b.kind, EdgeKind::Next);
        assert_eq!(to_b.order_index, 1);
        let to_c = from_a
            .iter()
            .find(|edge| graph.nodes[edge.to].name == "C")
            .expect("C edge");
        assert_eq!(to_c.kind, EdgeKind::Next);
        assert_eq!(to_c.order_index, 2);
        let to_d = from_a
            .iter()
            .find(|edge| graph.nodes[edge.to].name == "D")
            .expect("D edge");
        assert_eq!(to_d.kind, EdgeKind::OnError);
        assert_eq!(to_d.order_index, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cycle_is_detected_and_traversal_terminates() {
        let (dir, ws) = load_ws(
            "cycle",
            "A",
            json!({
                "A": plain_step(json!(["B"])),
                "B": plain_step(json!(["A"])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, false);
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.cycle_edge_count, 1);
        let back = graph
            .edges
            .iter()
            .find(|edge| edge.kind == EdgeKind::CycleBack)
            .expect("cycle edge");
        assert_eq!(graph.nodes[back.from].name, "B");
        assert_eq!(graph.nodes[back.to].name, "A");
        assert!(graph.canvas_size.x > 0.0 && graph.canvas_size.y > 0.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_loop_is_flagged_and_stays_inside_canvas() {
        let (dir, ws) = load_ws("selfloop", "A", json!({"A": plain_step(json!(["A"]))}));
        let graph = build_task_graph(&ws, 0, &[], &dir, false);
        assert_eq!(graph.nodes.len(), 1);
        let edge = graph.edges.first().expect("self loop edge");
        assert!(edge.is_self_loop);
        let rect = graph.nodes[0].rect;
        assert!(rect.width() > 0.0 && rect.height() > 0.0);
        assert!(rect.max.x <= graph.canvas_size.x);
        assert!(rect.max.y <= graph.canvas_size.y);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn jump_back_targets_are_classified_as_jump_back() {
        let (dir, ws) = load_ws(
            "jumpback",
            "A",
            json!({
                "A": plain_step(json!(["[JumpBack]B"])),
                "B": plain_step(json!([])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, false);
        let edge = graph.edges.first().expect("jump back edge");
        assert_eq!(edge.kind, EdgeKind::JumpBack);
        assert_eq!(graph.cycle_edge_count, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_reference_creates_placeholder_node() {
        let (dir, ws) = load_ws("missing", "A", json!({"A": plain_step(json!(["Ghost"]))}));
        let graph = build_task_graph(&ws, 0, &[], &dir, false);
        assert_eq!(graph.nodes.len(), 2);
        let ghost = node_by_name(&graph, "Ghost");
        assert!(ghost.is_missing_def);
        assert_eq!(ghost.status, NodeStatus::MissingTarget);
        assert_eq!(graph.missing_ref_count, 1);
        assert_eq!(graph.reachable_count, 1);
        assert_eq!(graph.edges.len(), 1);
        assert_eq!(graph.edges[0].kind, EdgeKind::Next);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn orphan_siblings_follow_include_flag() {
        let (dir, ws) = load_ws(
            "orphans",
            "A",
            json!({
                "A": plain_step(json!([])),
                "Loose": plain_step(json!([])),
            }),
        );
        let without = build_task_graph(&ws, 0, &[], &dir, false);
        assert_eq!(without.nodes.len(), 1);
        assert_eq!(without.orphan_count, 0);

        let with = build_task_graph(&ws, 0, &[], &dir, true);
        assert_eq!(with.orphan_count, 1);
        assert_eq!(with.reachable_count, 1);
        let loose = node_by_name(&with, "Loose");
        assert!(loose.is_orphan);
        assert!(loose.rect.min.y > node_by_name(&with, "A").rect.max.y);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_template_toggles_status() {
        let (dir, ws) = load_ws(
            "template",
            "A",
            json!({
                "A": {
                    "recognition": {
                        "type": "TemplateMatch",
                        "param": {"template": "btn/ok.png"},
                    },
                    "action": {"type": "DoNothing"},
                },
            }),
        );
        let absent = build_task_graph(&ws, 0, &[], &dir, false);
        let node = node_by_name(&absent, "A");
        assert_eq!(node.status, NodeStatus::MissingTemplate);
        assert!(
            node.diagnostic_notes
                .iter()
                .any(|note| note.contains("btn/ok.png"))
        );

        let image_root = dir.join("image");
        fs::create_dir_all(image_root.join("btn")).expect("mkdir image");
        fs::write(image_root.join("btn/ok.png"), b"png").expect("write template");
        let present = build_task_graph(&ws, 0, &[], &image_root, false);
        assert_eq!(node_by_name(&present, "A").status, NodeStatus::Normal);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn render_paints_headlessly_and_reports_no_click() {
        let (dir, ws) = load_ws(
            "render",
            "A",
            json!({
                "A": {
                    "recognition": {"type": "DirectHit"},
                    "action": {"type": "DoNothing"},
                    "next": ["B", "C", "A", "[JumpBack]B"],
                    "on_error": ["Ghost"],
                },
                "B": {
                    "recognition": {
                        "type": "TemplateMatch",
                        "param": {"template": "btn/ok.png"},
                    },
                    "action": {"type": "Click"},
                    "next": ["C"],
                    "enabled": false,
                },
                "C": plain_step(json!(["A"])),
                "Loose": plain_step(json!([])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, true);
        assert_eq!(graph.missing_ref_count, 1);
        assert_eq!(graph.orphan_count, 1);

        let ctx = egui::Context::default();
        let mut state = MiniFlowchartState::default();
        let expanded: BTreeSet<String> = ["A".to_owned()].into_iter().collect();
        let mut painted_shapes = 0usize;
        for (zoom, show_orphans) in [(1.0f32, true), (MIN_ZOOM, false), (MAX_ZOOM, true)] {
            state.zoom = zoom;
            state.show_orphans = show_orphans;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0))),
                    ..Default::default()
                },
                |ui| {
                    let picked = render_mini_flowchart(ui, &graph, &mut state, &expanded, 360.0);
                    assert!(
                        picked.is_none(),
                        "pointer-free input must not select a node"
                    );
                },
            );
            painted_shapes = output.shapes.len();
        }
        assert!(painted_shapes > 0, "flowchart painted no shapes");

        let empty = build_task_graph(&ws, 9, &[], &dir, true);
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0))),
                ..Default::default()
            },
            |ui| {
                assert!(render_mini_flowchart(ui, &empty, &mut state, &expanded, 360.0).is_none());
            },
        );
        assert!(!output.shapes.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_node_rect_is_positive_and_inside_canvas() {
        let (dir, ws) = load_ws(
            "geometry",
            "A",
            json!({
                "A": {
                    "recognition": {"type": "DirectHit"},
                    "action": {"type": "DoNothing"},
                    "next": ["B", "C", "A"],
                    "on_error": ["D"],
                },
                "B": plain_step(json!(["E"])),
                "C": plain_step(json!(["E"])),
                "D": plain_step(json!([])),
                "E": plain_step(json!(["A"])),
                "Loose": plain_step(json!([])),
            }),
        );
        let graph = build_task_graph(&ws, 0, &[], &dir, true);
        assert!(!graph.nodes.is_empty());
        let mut positions = BTreeSet::new();
        for node in &graph.nodes {
            let rect = node.rect;
            assert!(rect.width() > 0.0, "{} has no width", node.name);
            assert!(rect.height() > 0.0, "{} has no height", node.name);
            assert!(rect.min.x >= 0.0, "{} x negative", node.name);
            assert!(rect.min.y >= 0.0, "{} y negative", node.name);
            assert!(
                rect.max.x <= graph.canvas_size.x + 0.01,
                "{} overflows canvas width",
                node.name
            );
            assert!(
                rect.max.y <= graph.canvas_size.y + 0.01,
                "{} overflows canvas height",
                node.name
            );
            assert!(
                positions.insert((rect.min.x.to_bits(), rect.min.y.to_bits())),
                "{} overlaps another node",
                node.name
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
