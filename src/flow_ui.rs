//! Visual「流程」tab renderer backed by `crate::flow::FlowWorkspace`.
//!
//! Emits high-level `FlowUiAction` intents back to `Maa5771App` so file I/O,
//! resource reloading, Cropper round-trips, and single-task test runs stay
//! coordinated in one place.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use eframe::egui::{self, Align, Color32, CursorIcon, Layout, Rect, RichText, Sense, Stroke, Vec2};

use crate::engine::{ActionTestResult, LogLevel, RecognitionTestResult};
use crate::flow::{
    ActionDraft, COMMON_KEYS, DiagnosticLevel, FlowHistory, FlowTemplateKind, FlowWorkspace,
    NextTarget, NodeDraft, OptionCaseDraft, OptionDraft, OptionInputDraft, OptionKindDraft,
    POINT_METHODS, RecognitionDraft, ReorderOutcome, StepPreset, TargetDraft, vk_label,
};
use crate::flow_graph::MiniFlowchartState;
use crate::theme;

#[derive(Debug, Clone, Copy, Default)]
pub struct FlowRuntimeContext {
    pub busy: bool,
    pub connected: bool,
    pub runtime_ready: bool,
    pub has_cached_frame: bool,
}

#[derive(Debug, Clone)]
pub enum FlowUiAction {
    SaveAndReload,
    ReloadFromDisk,
    TryRunTask {
        task_name: String,
        label: String,
        entry: String,
    },
    JumpToCropper {
        node_name: String,
        step_label: String,
        suggested_rel_path: String,
        threshold: f32,
    },
    JumpToCropperColor {
        node_name: String,
        step_label: String,
        method: i32,
        lower: Vec<i32>,
        upper: Vec<i32>,
    },
    TestNodeRecognition {
        node_name: String,
        label: String,
        reco_type: String,
        reco_param_json: String,
        use_live_screencap: bool,
        request_draw: bool,
    },
    TestNodeAction {
        node_name: String,
        label: String,
        action_type: String,
        action_param_json: String,
        box_rect: [i32; 4],
        reco_detail_json: String,
    },
    OpenPipelineDir,
    OpenOcrModelDir {
        subdir: String,
    },
    Toast(LogLevel, String),
}

pub struct FlowUiState {
    pub workspace: Option<FlowWorkspace>,
    pub load_error: Option<String>,
    pub selected_task_idx: usize,
    pub expanded_nodes: BTreeSet<String>,
    pub show_new_flow_form: bool,
    pub new_flow_label: String,
    pub new_flow_desc: String,
    pub new_flow_group: String,
    pub new_flow_preset: FlowTemplateKind,
    pub auto_link_new_step: bool,
    pub show_task_meta: bool,
    pub show_unlinked_siblings: bool,
    pub confirm_delete_task: bool,
    pub delete_task_with_nodes: bool,
    pub rename_target_node: Option<String>,
    pub rename_buffer: String,
    pub raw_json_node: Option<String>,
    pub raw_json_buffer: String,
    pub raw_json_error: Option<String>,
    pub pending_add_next: BTreeMap<String, String>,
    pub pending_add_error: BTreeMap<String, String>,
    pub pending_vk_input: BTreeMap<String, String>,
    pub history: FlowHistory,
    pub show_flowchart: bool,
    pub flowchart_state: MiniFlowchartState,
    pub scroll_to_node: Option<String>,
    pub show_options_panel: bool,
    pub selected_option_name: Option<String>,
    pub option_editor_draft: Option<OptionDraft>,
    pub option_editor_error: Option<String>,
    pub new_option_name: String,
    pub dragging_step_node: Option<String>,
    pub reco_test_results: BTreeMap<String, RecognitionTestResult>,
    pub reco_test_textures: BTreeMap<String, egui::TextureHandle>,
    pub action_test_results: BTreeMap<String, ActionTestResult>,
    pub pending_reco_test_nodes: BTreeSet<String>,
    pub pending_action_test_nodes: BTreeSet<String>,
    pub expanded_test_json_nodes: BTreeSet<String>,
    pub expanded_advanced_nodes: BTreeSet<String>,
    pub test_request_draw: bool,
    option_quick_state: OptionQuickState,
    sub_recognition_buffers: BTreeMap<String, String>,
    action_json_buffers: BTreeMap<String, String>,
    drag_drop_target: Option<(String, bool)>,
}

#[derive(Default)]
struct OptionQuickState {
    case_idx: usize,
    node: String,
    field: String,
    value: String,
}

impl Default for FlowUiState {
    fn default() -> Self {
        Self {
            workspace: None,
            load_error: None,
            selected_task_idx: 0,
            expanded_nodes: BTreeSet::new(),
            show_new_flow_form: false,
            new_flow_label: String::new(),
            new_flow_desc: String::new(),
            new_flow_group: "custom".to_owned(),
            new_flow_preset: FlowTemplateKind::SequentialClick,
            auto_link_new_step: true,
            show_task_meta: false,
            show_unlinked_siblings: false,
            confirm_delete_task: false,
            delete_task_with_nodes: true,
            rename_target_node: None,
            rename_buffer: String::new(),
            raw_json_node: None,
            raw_json_buffer: String::new(),
            raw_json_error: None,
            pending_add_next: BTreeMap::new(),
            pending_add_error: BTreeMap::new(),
            pending_vk_input: BTreeMap::new(),
            history: FlowHistory::new(),
            show_flowchart: false,
            flowchart_state: MiniFlowchartState::default(),
            scroll_to_node: None,
            show_options_panel: false,
            selected_option_name: None,
            option_editor_draft: None,
            option_editor_error: None,
            new_option_name: String::new(),
            dragging_step_node: None,
            reco_test_results: BTreeMap::new(),
            reco_test_textures: BTreeMap::new(),
            action_test_results: BTreeMap::new(),
            pending_reco_test_nodes: BTreeSet::new(),
            pending_action_test_nodes: BTreeSet::new(),
            expanded_test_json_nodes: BTreeSet::new(),
            expanded_advanced_nodes: BTreeSet::new(),
            test_request_draw: false,
            option_quick_state: OptionQuickState::default(),
            sub_recognition_buffers: BTreeMap::new(),
            action_json_buffers: BTreeMap::new(),
            drag_drop_target: None,
        }
    }
}

impl FlowUiState {
    pub fn reload(&mut self, interface_path: &Path, pipeline_dir: &Path) {
        let prev_task_name = self
            .workspace
            .as_ref()
            .and_then(|ws| ws.tasks.get(self.selected_task_idx))
            .map(|t| t.name.clone());

        match FlowWorkspace::load(interface_path, pipeline_dir) {
            Ok(ws) => {
                let next_idx = prev_task_name
                    .and_then(|name| ws.tasks.iter().position(|t| t.name == name))
                    .unwrap_or(0)
                    .min(ws.tasks.len().saturating_sub(1));
                self.selected_task_idx = next_idx;
                self.workspace = Some(ws);
                self.load_error = None;
                self.confirm_delete_task = false;
                self.rename_target_node = None;
                self.raw_json_node = None;
                self.raw_json_error = None;
                self.clear_runtime_test_state();
            }
            Err(err) => {
                self.workspace = None;
                self.load_error = Some(err);
            }
        }
    }

    pub fn select_task_by_name(&mut self, name: &str) {
        if let Some(ws) = &self.workspace
            && let Some(idx) = ws.tasks.iter().position(|t| t.name == name)
        {
            self.selected_task_idx = idx;
            self.history.break_coalesce();
            self.confirm_delete_task = false;
            self.show_new_flow_form = false;
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.workspace.as_ref().is_some_and(FlowWorkspace::is_dirty)
    }

    pub fn push_undo_snapshot(&mut self) {
        if let Some(ws) = &self.workspace {
            self.history.record_discrete(ws);
        }
    }

    fn restore_history(&mut self, redo: bool) -> bool {
        let Some(current) = self.workspace.take() else {
            return false;
        };
        let restored = if redo {
            self.history.redo(&current)
        } else {
            self.history.undo(&current)
        };
        if let Some(ws) = restored {
            self.workspace = Some(ws);
            self.selected_task_idx = self.workspace.as_ref().map_or(0, |ws| {
                self.selected_task_idx.min(ws.tasks.len().saturating_sub(1))
            });
            self.rename_target_node = None;
            self.raw_json_node = None;
            self.raw_json_error = None;
            self.option_editor_draft = None;
            self.option_editor_error = None;
            self.dragging_step_node = None;
            self.drag_drop_target = None;
            true
        } else {
            self.workspace = Some(current);
            false
        }
    }

    pub fn clear_runtime_test_state(&mut self) {
        self.history.clear();
        self.reco_test_results.clear();
        self.reco_test_textures.clear();
        self.action_test_results.clear();
        self.pending_reco_test_nodes.clear();
        self.pending_action_test_nodes.clear();
        self.expanded_test_json_nodes.clear();
        self.dragging_step_node = None;
        self.option_editor_draft = None;
        self.option_editor_error = None;
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_flow_tab(
    ui: &mut egui::Ui,
    state: &mut FlowUiState,
    mascot: &egui::TextureHandle,
    image_root: &Path,
    bundle_root: &Path,
    existing_images: &[String],
    runtime: FlowRuntimeContext,
) -> Vec<FlowUiAction> {
    let FlowRuntimeContext {
        busy,
        connected,
        runtime_ready: _,
        has_cached_frame: _,
    } = runtime;
    let mut actions = Vec::new();
    ui.add_space(4.0);

    let (mut undo_requested, mut redo_requested) = (false, false);
    if !ui.ctx().egui_wants_keyboard_input() {
        ui.ctx().input(|input| {
            if input.modifiers.command {
                undo_requested = input.key_pressed(egui::Key::Z) && !input.modifiers.shift;
                redo_requested = input.key_pressed(egui::Key::Y)
                    || (input.key_pressed(egui::Key::Z) && input.modifiers.shift);
            }
        });
    }

    let is_dirty = state.is_dirty();

    // Hero banner card.
    page_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new("可视化流程编辑器 · ProjectInterface V2")
                            .size(11.5)
                            .color(theme::gold())
                            .strong(),
                    );
                    if is_dirty {
                        status_pill(ui, "有未保存修改", theme::orange());
                    } else {
                        status_pill(ui, "与磁盘同步", theme::green());
                    }
                });
                ui.label(RichText::new("流程与步骤设计").size(22.0).strong());
                ui.label(
                    RichText::new(
                        "直接在软件内新建、编排和试跑流程；保存后自动写入标准 interface.json 与 pipeline/*.json 并热重载。",
                    )
                    .size(12.0)
                    .color(theme::secondary_label()),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    let undo_text = if state.history.undo_len() > 0 {
                        format!("撤销 ({})", state.history.undo_len())
                    } else {
                        "撤销".to_owned()
                    };
                    let redo_text = if state.history.redo_len() > 0 {
                        format!("重做 ({})", state.history.redo_len())
                    } else {
                        "重做".to_owned()
                    };
                    if ui
                        .add_enabled(!busy && state.history.can_undo(), theme::secondary_button(undo_text))
                        .clicked()
                    {
                        undo_requested = true;
                    }
                    if ui
                        .add_enabled(!busy && state.history.can_redo(), theme::secondary_button(redo_text))
                        .clicked()
                    {
                        redo_requested = true;
                    }
                    let save_btn = if is_dirty {
                        theme::primary_button("保存并重载")
                    } else {
                        theme::secondary_button("保存并重载")
                    };
                    if ui
                        .add_enabled(!busy && state.workspace.is_some(), save_btn)
                        .clicked()
                    {
                        state.history.break_coalesce();
                        actions.push(FlowUiAction::SaveAndReload);
                    }

                    if ui
                        .add_enabled(
                            !busy,
                            theme::secondary_button(if is_dirty {
                                "放弃更改并重载"
                            } else {
                                "重新扫描文件"
                            }),
                        )
                        .clicked()
                    {
                        actions.push(FlowUiAction::ReloadFromDisk);
                    }

                    if let Some(ws) = &state.workspace
                        && let Some(task) = ws.tasks.get(state.selected_task_idx)
                    {
                        let can_try = !busy && connected && !task.entry.trim().is_empty();
                        let try_resp = ui
                            .add_enabled(can_try, theme::secondary_button("试跑当前流程"))
                            .on_disabled_hover_text(if !connected {
                                "请先在「运行」页连接游戏窗口"
                            } else {
                                "等待当前任务结束后再试跑"
                            });
                        if try_resp.clicked() {
                            actions.push(FlowUiAction::TryRunTask {
                                task_name: task.name.clone(),
                                label: task.display_name().to_owned(),
                                entry: task.entry.clone(),
                            });
                        }
                    }

                    if ui.add(theme::secondary_button("打开 pipeline 目录")).clicked() {
                        actions.push(FlowUiAction::OpenPipelineDir);
                    }
                });
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Image::new(mascot).fit_to_exact_size(Vec2::splat(78.0)));
            });
        });
    });

    ui.add_space(12.0);

    if let Some(err) = &state.load_error {
        page_card(ui, |ui| {
            ui.label(
                RichText::new("无法加载流程工作区")
                    .size(15.5)
                    .strong()
                    .color(theme::red()),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(err)
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            ui.add_space(8.0);
            if ui.add(theme::primary_button("重试加载")).clicked() {
                actions.push(FlowUiAction::ReloadFromDisk);
            }
        });
        return actions;
    }

    if (undo_requested || redo_requested) && state.restore_history(redo_requested) {
        actions.push(FlowUiAction::Toast(
            LogLevel::Info,
            if redo_requested {
                "已重做"
            } else {
                "已撤销"
            }
            .to_owned(),
        ));
    }

    let Some(mut ws) = state.workspace.take() else {
        page_card(ui, |ui| {
            ui.label(RichText::new("正在初始化流程工作区…").color(theme::secondary_label()));
        });
        return actions;
    };

    render_flow_workspace_body(
        ui,
        &mut ws,
        state,
        &mut actions,
        image_root,
        bundle_root,
        existing_images,
        busy,
        runtime,
    );
    state.workspace = Some(ws);
    actions
}

#[allow(clippy::too_many_arguments)]
fn render_flow_workspace_body(
    ui: &mut egui::Ui,
    ws: &mut FlowWorkspace,
    state: &mut FlowUiState,
    actions: &mut Vec<FlowUiAction>,
    image_root: &Path,
    bundle_root: &Path,
    existing_images: &[String],
    busy: bool,
    runtime: FlowRuntimeContext,
) {
    if ws.selected_clamp(&mut state.selected_task_idx) {
        state.confirm_delete_task = false;
    }

    // -----------------------------------------------------------------------
    // Card 1: Task selector + New Flow Wizard + Task Metadata
    // -----------------------------------------------------------------------
    page_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("流程列表").size(16.0).strong());
            status_pill(ui, &format!("共 {} 条流程", ws.tasks.len()), theme::blue());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let new_label = if state.show_new_flow_form {
                    "收起新建面板"
                } else {
                    "+ 新建流程"
                };
                if ui
                    .add_enabled(!busy, theme::primary_button(new_label))
                    .clicked()
                {
                    state.show_new_flow_form = !state.show_new_flow_form;
                    state.history.break_coalesce();
                    state.confirm_delete_task = false;
                }
            });
        });

        ui.add_space(8.0);

        // Wrapped clickable flow chips.
        if ws.tasks.is_empty() {
            ui.label(
                RichText::new("还没有任何流程，点击右上角「+ 新建流程」开始设计。")
                    .size(12.5)
                    .color(theme::secondary_label()),
            );
        } else {
            ui.horizontal_wrapped(|ui| {
                let task_cards: Vec<(usize, String, usize, usize)> = ws
                    .tasks
                    .iter()
                    .enumerate()
                    .map(|(i, t)| {
                        let steps = ws.task_reachable_nodes(i);
                        let missing = steps
                            .iter()
                            .filter_map(|n| ws.node(n))
                            .flat_map(NodeDraft::referenced_templates)
                            .filter(|rel| !image_root.join(rel).is_file())
                            .count();
                        (i, t.display_name().to_owned(), steps.len(), missing)
                    })
                    .collect();

                for (idx, label, step_count, missing) in task_cards {
                    let selected = idx == state.selected_task_idx;
                    let text = if missing > 0 {
                        format!("{label} ({step_count}步 · 缺{missing}图)")
                    } else {
                        format!("{label} ({step_count}步)")
                    };
                    let btn = if selected {
                        egui::Button::new(RichText::new(text).color(Color32::WHITE).strong())
                            .fill(theme::blue())
                            .stroke(Stroke::NONE)
                            .corner_radius(10.0)
                    } else if missing > 0 {
                        egui::Button::new(RichText::new(text).color(theme::orange()))
                            .fill(theme::orange().gamma_multiply(0.10))
                            .stroke(Stroke::new(1.0, theme::orange().gamma_multiply(0.45)))
                            .corner_radius(10.0)
                    } else {
                        egui::Button::new(RichText::new(text).color(theme::label()))
                            .fill(theme::surface_muted())
                            .stroke(Stroke::new(1.0, theme::separator()))
                            .corner_radius(10.0)
                    };
                    if ui.add(btn).clicked() {
                        if !selected {
                            state.history.break_coalesce();
                        }
                        state.selected_task_idx = idx;
                        state.dragging_step_node = None;
                        state.drag_drop_target = None;
                        state.confirm_delete_task = false;
                    }
                }
            });
        }

        // Inline New Flow Wizard.
        if state.show_new_flow_form {
            ui.add_space(10.0);
            page_subtle_card(ui, |ui| {
                ui.label(RichText::new("新建流程向导").size(14.5).strong());
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("流程名称").color(theme::secondary_label()));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.new_flow_label)
                            .hint_text("例如：活动刷关 / 每日领奖 / 爬塔自动点")
                            .desired_width(260.0),
                    );

                    ui.label(RichText::new("分组").color(theme::secondary_label()));
                    let current_group_label = ws
                        .groups
                        .iter()
                        .find(|g| g.name == state.new_flow_group)
                        .map(|g| g.label.clone())
                        .unwrap_or_else(|| {
                            if state.new_flow_group == "custom" {
                                "自定义流程（自动创建）".to_owned()
                            } else {
                                state.new_flow_group.clone()
                            }
                        });
                    egui::ComboBox::from_id_salt("flow-new-group")
                        .selected_text(current_group_label)
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut state.new_flow_group,
                                "custom".to_owned(),
                                "自定义流程",
                            );
                            for g in &ws.groups {
                                if g.name != "custom" {
                                    ui.selectable_value(
                                        &mut state.new_flow_group,
                                        g.name.clone(),
                                        &g.label,
                                    );
                                }
                            }
                        });
                });

                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("流程说明").color(theme::secondary_label()));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.new_flow_desc)
                            .hint_text("可选：记录适用场景或前置界面")
                            .desired_width(420.0),
                    );
                });

                ui.add_space(6.0);
                ui.label(
                    RichText::new("起步模板")
                        .size(12.0)
                        .color(theme::secondary_label()),
                );
                ui.horizontal_wrapped(|ui| {
                    for preset in FlowTemplateKind::ALL {
                        let chosen = state.new_flow_preset == preset;
                        if ui
                            .selectable_label(chosen, preset.label())
                            .on_hover_text(preset.description())
                            .clicked()
                        {
                            state.new_flow_preset = preset;
                        }
                    }
                });
                ui.label(
                    RichText::new(state.new_flow_preset.description())
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!busy, theme::primary_button("确认创建"))
                        .clicked()
                    {
                        let before = ws.clone();
                        match ws.create_task(
                            &state.new_flow_label,
                            &state.new_flow_desc,
                            &state.new_flow_group,
                            state.new_flow_preset,
                        ) {
                            Ok(new_idx) => {
                                state.history.record_discrete(&before);
                                state.history.break_coalesce();
                                state.selected_task_idx = new_idx;
                                state.show_new_flow_form = false;
                                if let Some(entry) =
                                    ws.tasks.get(new_idx).map(|t| t.entry.clone())
                                {
                                    state.expanded_nodes.insert(entry);
                                }
                                let created_name = state.new_flow_label.trim().to_owned();
                                state.new_flow_label.clear();
                                state.new_flow_desc.clear();
                                actions.push(FlowUiAction::Toast(
                                    LogLevel::Success,
                                    format!(
                                        "已创建流程「{created_name}」，点击「保存并重载」即可在运行页使用"
                                    ),
                                ));
                            }
                            Err(err) => {
                                actions.push(FlowUiAction::Toast(LogLevel::Warning, err));
                            }
                        }
                    }
                    if ui.add(theme::secondary_button("取消")).clicked() {
                        state.show_new_flow_form = false;
                    }
                });
            });
        }

        // Selected task quick actions + collapsible metadata.
        if let Some(task_idx) =
            (state.selected_task_idx < ws.tasks.len()).then_some(state.selected_task_idx)
        {
            ui.add_space(10.0);
            let entry_file = ws
                .node_file_path(&ws.tasks[task_idx].entry)
                .unwrap_or("未绑定文件")
                .to_owned();
            let all_nodes = ws.all_node_names();

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("当前：{}", ws.tasks[task_idx].display_name()))
                        .size(14.0)
                        .strong(),
                );
                status_pill(ui, &format!("文件 {entry_file}"), theme::tertiary_label());

                let meta_lbl = if state.show_task_meta {
                    "收起流程属性"
                } else {
                    "编辑流程属性"
                };
                if ui.add(theme::secondary_button(meta_lbl)).clicked() {
                    state.show_task_meta = !state.show_task_meta;
                    state.history.break_coalesce();
                }
                if ui
                    .add_enabled(!busy, theme::secondary_button("复制流程"))
                    .clicked()
                {
                    let before = ws.clone();
                    match ws.duplicate_task(task_idx) {
                        Ok(copy_idx) => {
                            state.history.record_discrete(&before);
                            state.history.break_coalesce();
                            state.selected_task_idx = copy_idx;
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Success,
                                "已复制流程副本（独立节点，互不影响）".to_owned(),
                            ));
                        }
                        Err(err) => actions.push(FlowUiAction::Toast(LogLevel::Error, err)),
                    }
                }
                if ui
                    .add_enabled(!busy, theme::small_danger_button("删除流程"))
                    .clicked()
                {
                    state.confirm_delete_task = !state.confirm_delete_task;
                }
            });

            if state.confirm_delete_task {
                ui.add_space(6.0);
                page_subtle_card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "确认删除流程「{}」？",
                                ws.tasks[task_idx].display_name()
                            ))
                            .color(theme::red())
                            .strong(),
                        );
                        ui.checkbox(
                            &mut state.delete_task_with_nodes,
                            "同时删除仅属于该流程的步骤节点",
                        );
                        if ui.add(theme::small_danger_button("确认删除")).clicked() {
                            let before = ws.clone();
                            let del_nodes = state.delete_task_with_nodes;
                            match ws.delete_task(task_idx, del_nodes) {
                                Ok(()) => {
                                    state.history.record_discrete(&before);
                                    state.history.break_coalesce();
                                    state.confirm_delete_task = false;
                                    ws.selected_clamp(&mut state.selected_task_idx);
                                    actions.push(FlowUiAction::Toast(
                                        LogLevel::Warning,
                                        "已移除流程，点击「保存并重载」生效".to_owned(),
                                    ));
                                }
                                Err(err) => actions.push(FlowUiAction::Toast(LogLevel::Error, err)),
                            }
                        }
                        if ui.add(theme::secondary_button("取消")).clicked() {
                            state.confirm_delete_task = false;
                        }
                    });
                });
            }

            if state.show_task_meta && state.selected_task_idx < ws.tasks.len() {
                let tidx = state.selected_task_idx;
                ui.add_space(8.0);
                page_subtle_card(ui, |ui| {
                    let before = ws.clone();
                    let mut iface_changed = false;
                    let groups_snapshot = ws.groups.clone();
                    let task = &mut ws.tasks[tidx];

                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("显示名称").color(theme::secondary_label()));
                        if ui
                            .add(egui::TextEdit::singleline(&mut task.label).desired_width(220.0))
                            .changed()
                        {
                            iface_changed = true;
                        }

                        ui.label(RichText::new("任务 ID").color(theme::secondary_label()));
                        ui.label(
                            RichText::new(&task.name)
                                .monospace()
                                .size(11.5)
                                .color(theme::tertiary_label()),
                        );

                        if ui
                            .checkbox(&mut task.default_check, "默认勾选运行")
                            .changed()
                        {
                            iface_changed = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("任务说明").color(theme::secondary_label()));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut task.description)
                                    .desired_width(440.0),
                            )
                            .changed()
                        {
                            iface_changed = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("入口步骤").color(theme::secondary_label()));
                        egui::ComboBox::from_id_salt(("flow-task-entry", tidx))
                            .selected_text(&task.entry)
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for node_name in &all_nodes {
                                    if ui
                                        .selectable_value(
                                            &mut task.entry,
                                            node_name.clone(),
                                            node_name,
                                        )
                                        .changed()
                                    {
                                        iface_changed = true;
                                    }
                                }
                            });

                        ui.label(RichText::new("分组").color(theme::secondary_label()));
                        let curr_grp = task.group.first().cloned().unwrap_or_default();
                        let curr_lbl = groups_snapshot
                            .iter()
                            .find(|g| g.name == curr_grp)
                            .map(|g| g.label.clone())
                            .unwrap_or_else(|| {
                                if curr_grp.is_empty() {
                                    "未分组".to_owned()
                                } else {
                                    curr_grp.clone()
                                }
                            });
                        let mut picked_grp = curr_grp;
                        egui::ComboBox::from_id_salt(("flow-task-group", tidx))
                            .selected_text(curr_lbl)
                            .width(160.0)
                            .show_ui(ui, |ui| {
                                for g in &groups_snapshot {
                                    if ui
                                        .selectable_value(&mut picked_grp, g.name.clone(), &g.label)
                                        .changed()
                                    {
                                        task.group = vec![picked_grp.clone()];
                                        iface_changed = true;
                                    }
                                }
                            });
                    });

                    if iface_changed {
                        ws.interface_dirty = true;
                        state
                            .history
                            .record_coalesced(&format!("task:{tidx}"), &before);
                    }
                });
            }
        }
    });

    if state.selected_task_idx >= ws.tasks.len() {
        return;
    }

    let task_idx = state.selected_task_idx;
    let reachable_nodes = ws.task_reachable_nodes(task_idx);
    let unlinked_nodes = ws.task_unlinked_sibling_nodes(task_idx);
    let diagnostics = ws.validate_task(task_idx, image_root, bundle_root);

    // -----------------------------------------------------------------------
    // Card 2: Health check / Diagnostics banner
    // -----------------------------------------------------------------------
    ui.add_space(12.0);
    page_card(ui, |ui| {
        if diagnostics.is_empty() {
            ui.horizontal_wrapped(|ui| {
                status_pill(ui, "校验通过", theme::green());
                ui.label(
                    RichText::new(format!(
                        "共 {} 个可执行步骤，所有跳转节点与模板图片均已就绪。",
                        reachable_nodes.len()
                    ))
                    .size(12.5)
                    .color(theme::secondary_label()),
                );
            });
        } else {
            let err_cnt = diagnostics
                .iter()
                .filter(|d| d.level == DiagnosticLevel::Error)
                .count();
            let warn_cnt = diagnostics.len() - err_cnt;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("流程检查提示").size(14.5).strong());
                if err_cnt > 0 {
                    status_pill(ui, &format!("{err_cnt} 项错误"), theme::red());
                }
                if warn_cnt > 0 {
                    status_pill(ui, &format!("{warn_cnt} 项待补齐"), theme::orange());
                }
            });
            ui.add_space(4.0);
            for diag in diagnostics.iter().take(6) {
                let color = match diag.level {
                    DiagnosticLevel::Error => theme::red(),
                    DiagnosticLevel::Warning => theme::orange(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("• {}", diag.message))
                            .size(12.0)
                            .color(color),
                    );
                    if (diag.message.contains("model/ocr") || diag.message.contains("OCR"))
                        && ui.small_button("打开 OCR 模型目录").clicked()
                    {
                        actions.push(FlowUiAction::OpenOcrModelDir {
                            subdir: String::new(),
                        });
                    }
                    if let (Some(node_name), Some(tpl)) = (&diag.node_name, &diag.missing_template)
                    {
                        let step_label = ws
                            .node(node_name)
                            .map(|n| n.display_title().to_owned())
                            .unwrap_or_else(|| node_name.clone());
                        let threshold = ws
                            .node(node_name)
                            .and_then(|n| match &n.recognition {
                                RecognitionDraft::TemplateMatch { threshold, .. } => {
                                    Some(*threshold as f32)
                                }
                                _ => None,
                            })
                            .unwrap_or(0.80);
                        if ui.small_button("去取图并回填 →").clicked() {
                            actions.push(FlowUiAction::JumpToCropper {
                                node_name: node_name.clone(),
                                step_label,
                                suggested_rel_path: tpl.clone(),
                                threshold,
                            });
                        }
                    }
                });
            }
            if diagnostics.len() > 6 {
                ui.label(
                    RichText::new(format!(
                        "… 另有 {} 条提示，请展开对应步骤查看",
                        diagnostics.len() - 6
                    ))
                    .size(11.5)
                    .color(theme::tertiary_label()),
                );
            }
        }
    });

    if state.show_flowchart {
        ui.add_space(12.0);
        page_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("流程预览图").size(16.0).strong());
                ui.label(
                    RichText::new("只读拓扑预览；点击节点可展开并定位步骤")
                        .size(11.5)
                        .color(theme::secondary_label()),
                );
            });
            ui.add_space(6.0);
            page_subtle_card(ui, |ui| {
                let graph = crate::flow_graph::build_task_graph(
                    ws,
                    task_idx,
                    &diagnostics,
                    image_root,
                    state.flowchart_state.show_orphans,
                );
                if let Some(clicked_node) = crate::flow_graph::render_mini_flowchart(
                    ui,
                    &graph,
                    &mut state.flowchart_state,
                    &state.expanded_nodes,
                    280.0,
                ) {
                    if ws.node(&clicked_node).is_some() {
                        state.expanded_nodes.insert(clicked_node.clone());
                        state.scroll_to_node = Some(clicked_node);
                    } else {
                        actions.push(FlowUiAction::Toast(
                            LogLevel::Warning,
                            format!("节点「{clicked_node}」尚未定义，请检查断链或新建该步骤"),
                        ));
                    }
                }
            });
        });
    }

    if state.show_options_panel {
        ui.add_space(12.0);
        render_options_panel(ui, ws, state, actions, task_idx, &reachable_nodes);
    }

    // -----------------------------------------------------------------------
    // Card 3: Step toolbar + Visual step cards
    // -----------------------------------------------------------------------
    ui.add_space(12.0);
    page_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("步骤编排").size(16.0).strong());
            status_pill(ui, &format!("{} 步", reachable_nodes.len()), theme::blue());
            ui.checkbox(&mut state.auto_link_new_step, "添加时自动串联到末步");
            if ui.add(theme::secondary_button("流程预览图")).clicked() {
                state.show_flowchart = !state.show_flowchart;
                state.history.break_coalesce();
            }
            let option_count = ws.task_options(task_idx).len();
            let option_label = if option_count > 0 {
                format!("选项配置 ({option_count})")
            } else {
                "选项配置".to_owned()
            };
            if ui.add(theme::secondary_button(option_label)).clicked() {
                state.show_options_panel = !state.show_options_panel;
                state.history.break_coalesce();
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let anchor_node = reachable_nodes.last().cloned();
            for preset in [
                StepPreset::TemplateClick,
                StepPreset::OcrClick,
                StepPreset::WaitDelay,
                StepPreset::PressKey,
                StepPreset::StopTask,
            ] {
                if ui
                    .add_enabled(!busy, theme::secondary_button(preset.button_label()))
                    .clicked()
                {
                    let before = ws.clone();
                    match ws.add_step_to_task(
                        task_idx,
                        preset,
                        anchor_node.as_deref(),
                        state.auto_link_new_step,
                    ) {
                        Ok(new_name) => {
                            state.history.record_discrete(&before);
                            state.history.break_coalesce();
                            state.expanded_nodes.insert(new_name.clone());
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Success,
                                format!("已添加步骤 {new_name}"),
                            ));
                        }
                        Err(err) => actions.push(FlowUiAction::Toast(LogLevel::Error, err)),
                    }
                }
            }
        });

        ui.add_space(10.0);

        let all_node_names = ws.all_node_names();
        let entry_name = ws.tasks[task_idx].entry.clone();
        let mut node_ops: Vec<DeferredNodeOp> = Vec::new();

        if reachable_nodes.is_empty() {
            page_subtle_card(ui, |ui| {
                ui.label(
                    RichText::new("该流程尚未连接任何有效步骤，请点击上方按钮添加第一步。")
                        .color(theme::secondary_label()),
                );
            });
        } else {
            let total_steps = reachable_nodes.len();
            let mut drop_rects: Vec<(String, Rect)> = Vec::new();
            for (step_idx, node_name) in reachable_nodes.iter().enumerate() {
                let rect = render_step_card(
                    ui,
                    ws,
                    state,
                    actions,
                    &mut node_ops,
                    node_name,
                    Some((step_idx, total_steps)),
                    *node_name == entry_name,
                    &reachable_nodes,
                    &all_node_names,
                    image_root,
                    existing_images,
                    busy,
                    runtime,
                );
                drop_rects.push((node_name.clone(), rect));
                ui.add_space(8.0);
            }
            if let Some(dragged) = state.dragging_step_node.as_deref() {
                if let Some(dragged_idx) = reachable_nodes.iter().position(|n| n == dragged)
                    && let Some(pointer) = ui.ctx().pointer_latest_pos()
                {
                    let mut target = None;
                    for (idx, (name, rect)) in drop_rects.iter().enumerate() {
                        if idx != dragged_idx && rect.expand2(Vec2::splat(6.0)).contains(pointer) {
                            target = Some((name.clone(), idx > dragged_idx));
                            break;
                        }
                    }
                    state.drag_drop_target = target;
                } else {
                    state.drag_drop_target = None;
                }
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            if let Some((target, after)) = &state.drag_drop_target
                && let Some((_, rect)) = drop_rects.iter().find(|(name, _)| name == target)
            {
                let y = if *after { rect.bottom() } else { rect.top() };
                ui.painter().line_segment(
                    [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                    Stroke::new(3.0, theme::blue()),
                );
            }
            let released = ui.input(|i| i.pointer.any_released());
            if released || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                if released && let Some(dragged) = state.dragging_step_node.take() {
                    let dragged_idx = reachable_nodes.iter().position(|n| n == &dragged);
                    let target_idx = state
                        .drag_drop_target
                        .as_ref()
                        .and_then(|(name, _)| reachable_nodes.iter().position(|n| n == name));
                    if let (Some(from), Some(to)) = (dragged_idx, target_idx) {
                        let before = ws.clone();
                        let mut moved = false;
                        for _ in 0..from.abs_diff(to) {
                            let outcome = ws.move_step_in_task(task_idx, &dragged, from > to);
                            if outcome == ReorderOutcome::NoOp {
                                break;
                            }
                            moved = true;
                        }
                        if moved {
                            state.history.record_discrete(&before);
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Success,
                                format!("步骤 {dragged} 已移动到第 {} 步", to + 1),
                            ));
                        }
                    }
                }
                state.dragging_step_node = None;
                state.drag_drop_target = None;
            }
        }

        // Optional unlinked sibling nodes drawer (same pipeline file, not reachable from entry).
        if !unlinked_nodes.is_empty() {
            ui.add_space(4.0);
            if ui
                .small_button(format!(
                    "{} 同文件未连接步骤 ({})",
                    if state.show_unlinked_siblings {
                        "收起"
                    } else {
                        "展开"
                    },
                    unlinked_nodes.len()
                ))
                .clicked()
            {
                state.show_unlinked_siblings = !state.show_unlinked_siblings;
                state.history.break_coalesce();
            }
            if state.show_unlinked_siblings {
                ui.add_space(6.0);
                for node_name in &unlinked_nodes {
                    render_step_card(
                        ui,
                        ws,
                        state,
                        actions,
                        &mut node_ops,
                        node_name,
                        None,
                        false,
                        &reachable_nodes,
                        &all_node_names,
                        image_root,
                        existing_images,
                        busy,
                        runtime,
                    );
                    ui.add_space(6.0);
                }
            }
        }

        // Apply deferred structural operations safely outside iteration.
        for op in node_ops {
            let before = ws.clone();
            match op {
                DeferredNodeOp::Move { name, up } => {
                    match ws.move_step_in_task(task_idx, &name, up) {
                        ReorderOutcome::SwappedChain => {
                            state.history.record_discrete(&before);
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Info,
                                "已调换步骤执行顺序".to_owned(),
                            ));
                        }
                        ReorderOutcome::ReorderedFileOnly => {
                            state.history.record_discrete(&before);
                            actions.push(FlowUiAction::Toast(
                            LogLevel::Info,
                            "该步骤含多分支，已调整文件排列顺序；如需改变识别优先级请在步骤内调整「下一步」列表".to_owned(),
                        ));
                        }
                        ReorderOutcome::NoOp => {}
                    }
                }
                DeferredNodeOp::Duplicate(name) => match ws.duplicate_node(&name, false) {
                    Ok(copy) => {
                        state.history.record_discrete(&before);
                        state.history.break_coalesce();
                        state.expanded_nodes.insert(copy.clone());
                        actions.push(FlowUiAction::Toast(
                            LogLevel::Success,
                            format!("已复制步骤 → {copy}"),
                        ));
                    }
                    Err(err) => actions.push(FlowUiAction::Toast(LogLevel::Error, err)),
                },
                DeferredNodeOp::Delete(name) => {
                    ws.delete_node(&name);
                    state.history.record_discrete(&before);
                    state.history.break_coalesce();
                    state.expanded_nodes.remove(&name);
                    if state.raw_json_node.as_deref() == Some(name.as_str()) {
                        state.raw_json_node = None;
                    }
                    actions.push(FlowUiAction::Toast(
                        LogLevel::Warning,
                        format!("已删除步骤 {name}"),
                    ));
                }
                DeferredNodeOp::SetAsEntry(name) => {
                    ws.tasks[task_idx].entry = name.clone();
                    ws.interface_dirty = true;
                    state.history.record_discrete(&before);
                    actions.push(FlowUiAction::Toast(
                        LogLevel::Info,
                        format!("已将 {name} 设为当前流程入口"),
                    ));
                }
                DeferredNodeOp::Rename { old_name, new_name } => {
                    match ws.rename_node(&old_name, &new_name) {
                        Ok(()) => {
                            state.history.record_discrete(&before);
                            state.history.break_coalesce();
                            let new_trimmed = new_name.trim().to_owned();
                            if state.expanded_nodes.remove(&old_name) {
                                state.expanded_nodes.insert(new_trimmed.clone());
                            }
                            if state.raw_json_node.as_deref() == Some(old_name.as_str()) {
                                state.raw_json_node = Some(new_trimmed.clone());
                            }
                            state.rename_target_node = None;
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Success,
                                format!("节点已重命名为 {new_trimmed}（所有引用已同步更新）"),
                            ));
                        }
                        Err(err) => actions.push(FlowUiAction::Toast(LogLevel::Error, err)),
                    }
                }
            }
        }
    });
}

enum DeferredNodeOp {
    Move { name: String, up: bool },
    Duplicate(String),
    Delete(String),
    SetAsEntry(String),
    Rename { old_name: String, new_name: String },
}

#[allow(clippy::too_many_arguments)]
fn render_step_card(
    ui: &mut egui::Ui,
    ws: &mut FlowWorkspace,
    state: &mut FlowUiState,
    actions: &mut Vec<FlowUiAction>,
    ops: &mut Vec<DeferredNodeOp>,
    node_name: &str,
    step_pos: Option<(usize, usize)>,
    is_entry: bool,
    reachable_nodes: &[String],
    all_node_names: &[String],
    image_root: &Path,
    existing_images: &[String],
    busy: bool,
    runtime: FlowRuntimeContext,
) -> Rect {
    let Some(snapshot) = ws.node(node_name).cloned() else {
        return Rect::NOTHING;
    };

    let expanded = state.expanded_nodes.contains(node_name);
    let missing_templates: Vec<String> = snapshot
        .referenced_templates()
        .into_iter()
        .filter(|rel| !image_root.join(rel).is_file())
        .collect();
    let next_label = if snapshot.next.is_empty() {
        "结束".to_owned()
    } else if snapshot.next.len() == 1 {
        let tgt = snapshot.next[0].display_text();
        let friendly = snapshot.next[0]
            .referenced_node()
            .and_then(|n| reachable_nodes.iter().position(|x| x == n))
            .map(|i| format!("#{}", i + 1))
            .unwrap_or(tgt);
        format!("→ {friendly}")
    } else {
        format!("→ {} 个分支", snapshot.next.len())
    };

    let card = page_subtle_card(ui, |ui| {
        // Header row (always visible).
        ui.horizontal_wrapped(|ui| {
            if step_pos.is_some() {
                let (grip_rect, grip_resp) =
                    ui.allocate_exact_size(Vec2::new(16.0, 20.0), Sense::click_and_drag());
                let grip_color = if state.dragging_step_node.as_deref() == Some(node_name) {
                    theme::blue()
                } else {
                    theme::tertiary_label()
                };
                for row in 0..3 {
                    for col in 0..2 {
                        ui.painter().circle_filled(
                            grip_rect.min
                                + Vec2::new(5.0 + col as f32 * 6.0, 4.0 + row as f32 * 6.0),
                            1.4,
                            grip_color,
                        );
                    }
                }
                grip_resp
                    .clone()
                    .on_hover_text("按住上下拖动调整顺序")
                    .on_hover_cursor(
                        if grip_resp.dragged()
                            || state.dragging_step_node.as_deref() == Some(node_name)
                        {
                            CursorIcon::Grabbing
                        } else {
                            CursorIcon::Grab
                        },
                    );
                if grip_resp.drag_started() && !busy {
                    state.dragging_step_node = Some(node_name.to_owned());
                    state.drag_drop_target = None;
                }
            }
            if let Some((idx, _)) = step_pos {
                status_pill(
                    ui,
                    &format!("#{}", idx + 1),
                    if is_entry {
                        theme::gold()
                    } else {
                        theme::blue()
                    },
                );
            } else {
                status_pill(ui, "未连接", theme::tertiary_label());
            }
            if is_entry {
                status_pill(ui, "入口", theme::gold());
            }

            let title_color = if snapshot.enabled {
                theme::label()
            } else {
                theme::tertiary_label()
            };
            ui.label(
                RichText::new(snapshot.display_title())
                    .size(13.5)
                    .strong()
                    .color(title_color),
            );
            ui.label(
                RichText::new(snapshot.summary_zh())
                    .size(11.5)
                    .color(theme::secondary_label()),
            );
            if !missing_templates.is_empty() {
                status_pill(ui, "缺图", theme::orange());
            }
            ui.label(
                RichText::new(&next_label)
                    .size(11.5)
                    .color(theme::tertiary_label()),
            );

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let toggle_lbl = if expanded { "收起" } else { "编辑" };
                if ui.add(theme::secondary_button(toggle_lbl)).clicked() {
                    if expanded {
                        state.expanded_nodes.remove(node_name);
                    } else {
                        state.expanded_nodes.insert(node_name.to_owned());
                    }
                }
                if ui
                    .add_enabled(!busy, theme::small_danger_button("删"))
                    .on_hover_text("删除此步骤")
                    .clicked()
                {
                    ops.push(DeferredNodeOp::Delete(node_name.to_owned()));
                }
                if ui
                    .add_enabled(!busy, theme::secondary_button("复制"))
                    .on_hover_text("复制此步骤")
                    .clicked()
                {
                    ops.push(DeferredNodeOp::Duplicate(node_name.to_owned()));
                }
                if let Some((idx, total)) = step_pos {
                    if ui
                        .add_enabled(
                            !busy && idx + 1 < total,
                            egui::Button::new("↓").min_size(Vec2::new(26.0, 24.0)),
                        )
                        .on_hover_text("下移步骤")
                        .clicked()
                    {
                        ops.push(DeferredNodeOp::Move {
                            name: node_name.to_owned(),
                            up: false,
                        });
                    }
                    if ui
                        .add_enabled(
                            !busy && idx > 0,
                            egui::Button::new("↑").min_size(Vec2::new(26.0, 24.0)),
                        )
                        .on_hover_text("上移步骤")
                        .clicked()
                    {
                        ops.push(DeferredNodeOp::Move {
                            name: node_name.to_owned(),
                            up: true,
                        });
                    }
                }
            });
        });

        if !expanded {
            return;
        }
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // Read-only node title lookup map for friendly branch labels.
        let title_map: BTreeMap<String, String> = all_node_names
            .iter()
            .filter_map(|n| {
                ws.node(n)
                    .map(|d| (n.clone(), d.display_title().to_owned()))
            })
            .collect();

        let before = ws.clone();
        let before_val = snapshot.to_value();
        let mut structural_changed = false;
        let mut reco_kind_switch = None;
        let mut action_kind_switch = None;

        // 1. Identity & basic flags.
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("步骤说明").color(theme::secondary_label()));
            if let Some(node) = ws.node_mut_quiet(node_name) {
                ui.add(
                    egui::TextEdit::singleline(&mut node.doc)
                        .hint_text("给这一步起个好懂的中文名")
                        .desired_width(240.0),
                );
                if ui.checkbox(&mut node.enabled, "启用").changed() {
                    node.explicit_enabled = true;
                }
                ui.checkbox(&mut node.inverse, "反向识别")
                    .on_hover_text("勾选后表示「没找到目标」才算命中");
            }
            if !is_entry && ui.small_button("设为入口").clicked() {
                ops.push(DeferredNodeOp::SetAsEntry(node_name.to_owned()));
            }
        });

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("节点 ID").color(theme::secondary_label()));
            let renaming_this = state.rename_target_node.as_deref() == Some(node_name);
            if renaming_this {
                ui.add(
                    egui::TextEdit::singleline(&mut state.rename_buffer)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(220.0),
                );
                if ui.small_button("确认改名").clicked() {
                    ops.push(DeferredNodeOp::Rename {
                        old_name: node_name.to_owned(),
                        new_name: state.rename_buffer.clone(),
                    });
                }
                if ui.small_button("取消").clicked() {
                    state.rename_target_node = None;
                }
            } else {
                ui.label(
                    RichText::new(node_name)
                        .monospace()
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
                if ui.small_button("重命名节点").clicked() {
                    state.rename_target_node = Some(node_name.to_owned());
                    state.rename_buffer = node_name.to_owned();
                }
            }
        });

        // 2. Recognition section.
        ui.add_space(8.0);
        ui.label(
            RichText::new("① 识别条件（看什么）")
                .size(12.5)
                .strong()
                .color(theme::blue()),
        );
        ui.add_space(4.0);

        if let Some(node) = ws.node_mut_quiet(node_name) {
            let step_label = node.display_title().to_owned();
            let default_tpl = format!(
                "custom/{}.png",
                node_name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '_'
                    })
                    .collect::<String>()
            );

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("识别类型").color(theme::secondary_label()));
                let rec_label = node.recognition.kind_label_zh();
                egui::ComboBox::from_id_salt(("flow-rec-kind", node_name))
                    .selected_text(rec_label)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for (id, lbl) in [
                            ("TemplateMatch", "找图匹配（TemplateMatch）"),
                            ("DirectHit", "直接执行（DirectHit）"),
                            ("OCR", "文字识别（OCR）"),
                            ("ColorMatch", "颜色匹配（ColorMatch）"),
                            ("And", "全部满足（And）"),
                            ("Or", "任一满足（Or）"),
                        ] {
                            let selected = node.recognition.kind_id() == id;
                            if ui.selectable_label(selected, lbl).clicked() {
                                reco_kind_switch = Some(id.to_owned());
                            }
                        }
                    });
            });

            match &mut node.recognition {
                RecognitionDraft::DirectHit { roi, .. } => {
                    ui.label(
                        RichText::new("不进行图像检测，直接命中并执行动作（适合入口分发、固定等待或纯点击坐标）。")
                            .size(11.5)
                            .color(theme::tertiary_label()),
                    );
                    render_optional_roi(ui, ("rec-roi-dh", node_name), roi);
                }
                RecognitionDraft::TemplateMatch {
                    templates,
                    threshold,
                    roi,
                    green_mask,
                    ..
                } => {
                    if templates.is_empty() {
                        templates.push(default_tpl);
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("模板路径").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(&mut templates[0])
                                .hint_text("如 event/start.png")
                                .desired_width(210.0),
                        );

                        if !existing_images.is_empty() {
                            egui::ComboBox::from_id_salt(("flow-tpl-pick", node_name))
                                .selected_text("从已有图选择")
                                .width(120.0)
                                .show_ui(ui, |ui| {
                                    for img in existing_images {
                                        if ui.selectable_label(templates[0] == *img, img).clicked()
                                        {
                                            templates[0] = img.clone();
                                        }
                                    }
                                });
                        }

                        let exists = !templates[0].trim().is_empty()
                            && image_root.join(templates[0].replace('\\', "/")).is_file();
                        if exists {
                            status_pill(ui, "已就绪", theme::green());
                        } else {
                            status_pill(ui, "待取图", theme::orange());
                        }

                        if ui.add(theme::primary_button("去取图并回填 →")).clicked() {
                            actions.push(FlowUiAction::JumpToCropper {
                                node_name: node_name.to_owned(),
                                step_label: step_label.clone(),
                                suggested_rel_path: templates[0].clone(),
                                threshold: *threshold as f32,
                            });
                        }
                    });

                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("匹配阈值").color(theme::secondary_label()));
                        ui.add(
                            egui::DragValue::new(threshold)
                                .range(0.10..=1.00)
                                .speed(0.01)
                                .fixed_decimals(2),
                        );
                        ui.checkbox(green_mask, "启用绿幕忽略区 (0,255,0)");
                    });
                    render_optional_roi(ui, ("rec-roi-tm", node_name), roi);
                }
                RecognitionDraft::Ocr {
                    expected,
                    threshold,
                    roi,
                    only_rec,
                    condition,
                    color_filter,
                    replace,
                    model,
                    engine,
                    ..
                } => {
                    let mut joined = expected.join("\n");
                    ui.label(
                        RichText::new("期望文字（每行一条，支持正则表达式）")
                            .size(11.5)
                            .color(theme::secondary_label()),
                    );
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut joined)
                                .desired_rows(2)
                                .desired_width(360.0),
                        )
                        .changed()
                    {
                        *expected = joined
                            .lines()
                            .map(|l| l.trim().to_owned())
                            .filter(|l| !l.is_empty())
                            .collect();
                    }
                    ui.horizontal_wrapped(|ui| {
                        let mut th = threshold.unwrap_or(0.30);
                        ui.label(RichText::new("置信阈值").color(theme::secondary_label()));
                        if ui
                            .add(
                                egui::DragValue::new(&mut th)
                                    .range(0.05..=1.00)
                                    .speed(0.01)
                                    .fixed_decimals(2),
                            )
                            .changed()
                        {
                            *threshold = Some(th);
                        }
                        ui.checkbox(only_rec, "仅识别不检测 (only_rec)");
                    });
                    ui.horizontal_wrapped(|ui| {
                        let engine_label = match engine.as_str() {
                            "WeChatOCR" => "WeChatOCR",
                            _ => "默认 PPOCR",
                        };
                        ui.label(RichText::new("OCR 引擎").color(theme::secondary_label()));
                        egui::ComboBox::from_id_salt(("flow-ocr-engine", node_name))
                            .selected_text(engine_label)
                            .width(150.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(engine, String::new(), "默认 PPOCR");
                                ui.selectable_value(engine, "WeChatOCR".to_owned(), "WeChatOCR");
                            });
                        ui.label(RichText::new("条件表达式").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(condition)
                                .hint_text("条件表达式，例如 $1 >= 30")
                                .desired_width(240.0),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("模型目录").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(model)
                                .hint_text("留空使用 model/ocr，或填子目录名")
                                .desired_width(240.0),
                        );
                        if ui.small_button("打开目录").clicked() {
                            actions.push(FlowUiAction::OpenOcrModelDir {
                                subdir: model.clone(),
                            });
                        }
                        ui.label(RichText::new("颜色过滤").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(color_filter)
                                .hint_text("可选颜色过滤节点名")
                                .desired_width(180.0),
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("替换规则").color(theme::secondary_label()));
                        let mut remove_replace = None;
                        for (idx, (pattern, replacement)) in replace.iter_mut().enumerate() {
                            ui.add(
                                egui::TextEdit::singleline(pattern)
                                    .hint_text("原文正则")
                                    .desired_width(150.0),
                            );
                            ui.label("→");
                            ui.add(
                                egui::TextEdit::singleline(replacement)
                                    .hint_text("替换文本")
                                    .desired_width(150.0),
                            );
                            if ui.small_button("删").clicked() {
                                remove_replace = Some(idx);
                            }
                        }
                        if let Some(idx) = remove_replace {
                            replace.remove(idx);
                        }
                        if ui.small_button("+ 添加替换").clicked() {
                            replace.push((String::new(), String::new()));
                        }
                    });
                    render_optional_roi(ui, ("rec-roi-ocr", node_name), roi);
                }
                RecognitionDraft::ColorMatch {
                    method,
                    lower,
                    upper,
                    count,
                    roi,
                    connected,
                    ..
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("色彩空间").color(theme::secondary_label()));
                        egui::ComboBox::from_id_salt(("flow-color-space", node_name))
                            .selected_text(match *method {
                                40 => "HSV (40)",
                                6 => "GRAY (6)",
                                _ => "RGB (4)",
                            })
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(method, 4, "RGB (4)");
                                ui.selectable_value(method, 40, "HSV (40)");
                                ui.selectable_value(method, 6, "GRAY (6)");
                            });
                        ui.label(RichText::new("最少像素数").color(theme::secondary_label()));
                        ui.add(egui::DragValue::new(count).range(1..=1_000_000));
                        ui.checkbox(connected, "仅统计最大连通域");
                    });
                    let ch = if *method == 6 { 1 } else { 3 };
                    lower.resize(ch, 0);
                    upper.resize(ch, 255);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("下界").color(theme::secondary_label()));
                        for v in lower.iter_mut() {
                            ui.add(egui::DragValue::new(v).range(0..=255));
                        }
                        ui.label(RichText::new("上界").color(theme::secondary_label()));
                        for v in upper.iter_mut() {
                            ui.add(egui::DragValue::new(v).range(0..=255));
                        }
                    });
                    render_optional_roi(ui, ("rec-roi-cm", node_name), roi);
                    if ui.add(theme::primary_button("去取色")).clicked() {
                        actions.push(FlowUiAction::JumpToCropperColor {
                            node_name: node_name.to_owned(),
                            step_label: step_label.clone(),
                            method: *method,
                            lower: lower.clone(),
                            upper: upper.clone(),
                        });
                    }
                }
                RecognitionDraft::And {
                    all_of, box_index, ..
                } => {
                    structural_changed |= render_composite_recognition(
                        ui,
                        state,
                        node_name,
                        "And",
                        all_of,
                        box_index,
                        all_node_names,
                    );
                }
                RecognitionDraft::Or { any_of, .. } => {
                    structural_changed |= render_composite_recognition(
                        ui,
                        state,
                        node_name,
                        "Or",
                        any_of,
                        &mut None,
                        all_node_names,
                    );
                }
                RecognitionDraft::CustomRaw { kind, .. } => {
                    ui.label(
                        RichText::new(format!(
                            "当前为高阶识别类型「{kind}」，已完整保留原始配置，请在底部「高级 JSON」中编辑。"
                        ))
                        .size(11.5)
                        .color(theme::orange()),
                    );
                }
            }

            // 3. Action section.
            ui.add_space(8.0);
            ui.label(
                RichText::new("② 执行动作（做什么）")
                    .size(12.5)
                    .strong()
                    .color(theme::blue()),
            );
            ui.add_space(4.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("动作类型").color(theme::secondary_label()));
                let act_label = node.action.kind_label_zh();
                egui::ComboBox::from_id_salt(("flow-act-kind", node_name))
                    .selected_text(act_label)
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        for (id, lbl) in [
                            ("Click", "点击（Click）"),
                            ("LongPress", "长按（LongPress）"),
                            ("Swipe", "滑动（Swipe）"),
                            ("ClickKey", "按键（ClickKey）"),
                            ("InputText", "输入文字（InputText）"),
                            ("DoNothing", "仅等待 / 无动作（DoNothing）"),
                            ("StopTask", "停止任务（StopTask）"),
                            ("StartApp", "启动应用（StartApp）"),
                            ("StopApp", "停止应用（StopApp）"),
                            ("Scroll", "滚动（Scroll）"),
                            ("MultiSwipe", "多段滑动（MultiSwipe）"),
                            ("BindTarget", "绑定目标（BindTarget）"),
                        ] {
                            let selected = node.action.kind_id() == id;
                            if ui.selectable_label(selected, lbl).clicked() {
                                action_kind_switch = Some(id.to_owned());
                            }
                        }
                    });
            });

            match &mut node.action {
                ActionDraft::DoNothing => {
                    ui.label(
                        RichText::new("命中后不模拟输入，常用于等待时间或分流检查。")
                            .size(11.5)
                            .color(theme::tertiary_label()),
                    );
                }
                ActionDraft::StopTask => {
                    ui.label(
                        RichText::new("命中后立即正常结束当前任务（如检测到体力不足弹窗时停止）。")
                            .size(11.5)
                            .color(theme::tertiary_label()),
                    );
                }
                ActionDraft::Click {
                    target,
                    target_offset,
                    target_method,
                    ..
                } => {
                    render_target_editor(
                        ui,
                        ("act-click-tgt", node_name),
                        "点击目标",
                        target,
                        all_node_names,
                    );
                    render_optional_offset(ui, ("act-click-off", node_name), target_offset);
                    render_point_method(ui, ("act-click-method", node_name), target_method);
                }
                ActionDraft::LongPress {
                    target,
                    duration,
                    target_offset,
                    ..
                } => {
                    render_target_editor(
                        ui,
                        ("act-lp-tgt", node_name),
                        "长按目标",
                        target,
                        all_node_names,
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("长按时长 (ms)").color(theme::secondary_label()));
                        ui.add(egui::DragValue::new(duration).range(50..=30000).speed(20));
                    });
                    render_optional_offset(ui, ("act-lp-off", node_name), target_offset);
                }
                ActionDraft::Swipe {
                    begin,
                    end,
                    duration,
                    ..
                } => {
                    render_target_editor(
                        ui,
                        ("act-sw-b", node_name),
                        "滑动起点",
                        begin,
                        all_node_names,
                    );
                    render_target_editor(
                        ui,
                        ("act-sw-e", node_name),
                        "滑动终点",
                        end,
                        all_node_names,
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("滑动耗时 (ms)").color(theme::secondary_label()));
                        ui.add(egui::DragValue::new(duration).range(50..=10000).speed(10));
                    });
                }
                ActionDraft::ClickKey { keys, .. } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("常用按键").color(theme::secondary_label()));
                        for &(vk, name) in COMMON_KEYS {
                            if ui.small_button(name).clicked() {
                                keys.push(vk);
                            }
                        }
                        if !keys.is_empty() && ui.small_button("清空").clicked() {
                            keys.clear();
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("当前键序").color(theme::secondary_label()));
                        if keys.is_empty() {
                            ui.label(
                                RichText::new("未添加（请点击常用按键或输入 VK 码）")
                                    .size(11.5)
                                    .color(theme::orange()),
                            );
                        } else {
                            let mut remove_idx = None;
                            for (i, vk) in keys.iter().enumerate() {
                                if ui
                                    .small_button(format!("{} ×", vk_label(*vk)))
                                    .on_hover_text("点击移除")
                                    .clicked()
                                {
                                    remove_idx = Some(i);
                                }
                            }
                            if let Some(i) = remove_idx {
                                keys.remove(i);
                            }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        let vk_buf = state
                            .pending_vk_input
                            .entry(node_name.to_owned())
                            .or_default();
                        ui.label(RichText::new("自定义 VK 码").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(vk_buf)
                                .hint_text("如 27")
                                .desired_width(72.0),
                        );
                        if ui.small_button("添加").clicked() {
                            if let Ok(code) = vk_buf.trim().parse::<i32>() {
                                keys.push(code);
                                vk_buf.clear();
                            } else {
                                actions.push(FlowUiAction::Toast(
                                    LogLevel::Warning,
                                    "请输入整数虚拟键码（如 Esc=27, Space=32）".to_owned(),
                                ));
                            }
                        }
                    });
                }
                ActionDraft::InputText { input_text, .. } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("输入文本").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(input_text)
                                .hint_text("要发送到游戏窗口的文字")
                                .desired_width(280.0),
                        );
                    });
                }
                ActionDraft::StartApp { package, .. } | ActionDraft::StopApp { package, .. } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("进程名或包名").color(theme::secondary_label()));
                        ui.add(
                            egui::TextEdit::singleline(package)
                                .hint_text("进程名或包名，例如 Morimens.exe")
                                .desired_width(280.0),
                        );
                    });
                }
                ActionDraft::Scroll {
                    dx,
                    dy,
                    target,
                    target_offset,
                    target_method,
                    ..
                } => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("滚动距离").color(theme::secondary_label()));
                        ui.add(egui::DragValue::new(dx).range(-10000..=10000).prefix("dx "));
                        ui.add(egui::DragValue::new(dy).range(-10000..=10000).prefix("dy "));
                    });
                    render_target_editor(
                        ui,
                        ("act-scroll-tgt", node_name),
                        "滚动目标",
                        target,
                        all_node_names,
                    );
                    render_optional_offset(ui, ("act-scroll-off", node_name), target_offset);
                    render_point_method(ui, ("act-scroll-method", node_name), target_method);
                }
                ActionDraft::MultiSwipe { swipes, .. } => {
                    let swipes_before = swipes.len();
                    ui.label(
                        RichText::new("每段轨迹字段：begin / end / duration / starting")
                            .size(11.5)
                            .color(theme::secondary_label()),
                    );
                    let mut remove_swipe = None;
                    for (idx, swipe) in swipes.iter_mut().enumerate() {
                        let key = format!("swipe:{node_name}:{idx}");
                        let buffer = state.action_json_buffers.entry(key).or_default();
                        if buffer.is_empty() {
                            *buffer = serde_json::to_string_pretty(swipe).unwrap_or_default();
                        }
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(format!("轨迹 {}", idx + 1)).strong());
                            if ui.small_button("删").clicked() {
                                remove_swipe = Some(idx);
                            }
                        });
                        let resp = ui.add(
                            egui::TextEdit::multiline(buffer)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                        if resp.changed() {
                            match serde_json::from_str::<serde_json::Value>(buffer) {
                                Ok(value) if value.is_object() => *swipe = value,
                                Ok(_) => actions.push(FlowUiAction::Toast(
                                    LogLevel::Warning,
                                    "轨迹必须是 JSON 对象".to_owned(),
                                )),
                                Err(err) => actions.push(FlowUiAction::Toast(
                                    LogLevel::Warning,
                                    format!("轨迹 JSON 无效：{err}"),
                                )),
                            }
                        }
                    }
                    if let Some(idx) = remove_swipe {
                        swipes.remove(idx);
                        state
                            .action_json_buffers
                            .retain(|key, _| !key.starts_with(&format!("swipe:{node_name}:")));
                    }
                    if ui.small_button("+ 添加轨迹").clicked() {
                        swipes.push(serde_json::json!({
                            "begin": [640, 520],
                            "end": [640, 220],
                            "duration": 300,
                            "starting": 0
                        }));
                    }
                    structural_changed |= swipes.len() != swipes_before;
                }
                ActionDraft::BindTarget {
                    win32,
                    bind_timeout,
                    ..
                } => {
                    render_opt_u32(ui, "bind_timeout (ms)", bind_timeout, 20000);
                    let key = format!("bind:{node_name}");
                    let buffer = state.action_json_buffers.entry(key).or_default();
                    if buffer.is_empty() {
                        *buffer = serde_json::to_string_pretty(
                            win32.as_ref().unwrap_or(&serde_json::json!({})),
                        )
                        .unwrap_or_default();
                    }
                    ui.label(
                        RichText::new("win32 目标（class_regex / window_regex）")
                            .color(theme::secondary_label()),
                    );
                    if ui
                        .add(
                            egui::TextEdit::multiline(buffer)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        )
                        .changed()
                    {
                        match serde_json::from_str::<serde_json::Value>(buffer) {
                            Ok(value) if value.is_object() => *win32 = Some(value),
                            Ok(_) => actions.push(FlowUiAction::Toast(
                                LogLevel::Warning,
                                "win32 必须是 JSON 对象".to_owned(),
                            )),
                            Err(err) => actions.push(FlowUiAction::Toast(
                                LogLevel::Warning,
                                format!("win32 JSON 无效：{err}"),
                            )),
                        }
                    }
                }
                ActionDraft::CustomRaw { kind, .. } => {
                    ui.label(
                        RichText::new(format!(
                            "当前为高阶动作类型「{kind}」，已完整保留原始配置，请在底部「高级 JSON」中编辑。"
                        ))
                        .size(11.5)
                        .color(theme::orange()),
                    );
                }
            }

            // 4. Timing section.
            ui.add_space(8.0);
            ui.label(
                RichText::new("③ 节奏与等待（毫秒，留空使用引擎默认）")
                    .size(12.5)
                    .strong()
                    .color(theme::blue()),
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                render_opt_ms(ui, "前延迟", &mut node.pre_delay, 200);
                render_opt_ms(ui, "后延迟", &mut node.post_delay, 500);
                render_opt_ms(ui, "识别超时", &mut node.timeout, 20000);
                render_opt_ms(ui, "画面静止等待", &mut node.post_wait_freezes_ms, 600);
            });

            // 5. Transitions (`next` and `on_error`).
            ui.add_space(8.0);
            ui.label(
                RichText::new("④ 下一步跳转（按顺序依次识别，命中第一个即跳转）")
                    .size(12.5)
                    .strong()
                    .color(theme::blue()),
            );
            ui.add_space(4.0);

            structural_changed |= render_next_list_editor(
                ui,
                ("flow-next", node_name),
                "下一步 (next)",
                &mut node.next,
                &mut node.explicit_empty_next,
                state
                    .pending_add_next
                    .entry(node_name.to_owned())
                    .or_default(),
                all_node_names,
                &title_map,
            );
            ui.add_space(4.0);
            let mut dummy_empty = false;
            structural_changed |= render_next_list_editor(
                ui,
                ("flow-on-err", node_name),
                "超时/失败兜底 (on_error)",
                &mut node.on_error,
                &mut dummy_empty,
                state
                    .pending_add_error
                    .entry(node_name.to_owned())
                    .or_default(),
                all_node_names,
                &title_map,
            );
        }

        if let Some(kind) = reco_kind_switch
            && let Some(node) = ws.node_mut_quiet(node_name)
        {
            node.recognition
                .switch_kind(&kind, &default_template_path(node_name));
            structural_changed = true;
        }
        if let Some(kind) = action_kind_switch
            && let Some(node) = ws.node_mut_quiet(node_name)
        {
            node.action.switch_kind(&kind);
            structural_changed = true;
        }

        if ws
            .node(node_name)
            .is_some_and(|after| after.to_value() != before_val)
        {
            ws.mark_node_dirty(node_name);
            if structural_changed {
                state.history.record_discrete(&before);
                state.history.break_coalesce();
            } else {
                state
                    .history
                    .record_coalesced(&format!("step:{node_name}"), &before);
            }
        }

        // v6 advanced controls, kept out of the collapsed header.
        ui.add_space(8.0);
        let advanced_open = state.expanded_advanced_nodes.contains(node_name);
        if ui
            .small_button(if advanced_open {
                "收起高级控制参数 (v6)"
            } else {
                "展开高级控制参数 (v6)"
            })
            .clicked()
        {
            if advanced_open {
                state.expanded_advanced_nodes.remove(node_name);
            } else {
                state.expanded_advanced_nodes.insert(node_name.to_owned());
            }
            state.history.break_coalesce();
        }
        if advanced_open && let Some(node) = ws.node_mut_quiet(node_name) {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut node.enabled, "enabled").changed() {
                    node.explicit_enabled = true;
                }
                ui.checkbox(&mut node.inverse, "反转识别结果 (inverse)");
            });
            ui.horizontal_wrapped(|ui| {
                render_opt_u32(ui, "max_hit", &mut node.max_hit, 10);
                render_opt_u32(ui, "repeat", &mut node.repeat, 1);
                render_opt_u32(ui, "repeat_delay (ms)", &mut node.repeat_delay, 500);
            });
            ui.horizontal_wrapped(|ui| {
                render_opt_u32(
                    ui,
                    "pre_wait_freezes (ms)",
                    &mut node.pre_wait_freezes_ms,
                    600,
                );
                render_opt_u32(
                    ui,
                    "post_wait_freezes (ms)",
                    &mut node.post_wait_freezes_ms,
                    600,
                );
                render_opt_u32(ui, "rate_limit (ms)", &mut node.rate_limit, 1000);
            });
            if !structural_changed
                && ws
                    .node(node_name)
                    .is_some_and(|after| after.to_value() != before_val)
            {
                ws.mark_node_dirty(node_name);
                state
                    .history
                    .record_coalesced(&format!("step:{node_name}"), &before);
            }
        }

        render_node_test_panel(ui, ws, state, actions, node_name, runtime);

        // 6. Collapsible raw JSON inspector/editor.
        ui.add_space(8.0);
        let raw_open = state.raw_json_node.as_deref() == Some(node_name);
        ui.horizontal(|ui| {
            if ui
                .small_button(if raw_open {
                    "收起高级 JSON"
                } else {
                    "展开高级 JSON"
                })
                .clicked()
            {
                if raw_open {
                    state.raw_json_node = None;
                    state.raw_json_error = None;
                } else if let Some(pretty) = ws.node_pretty_json(node_name) {
                    state.raw_json_node = Some(node_name.to_owned());
                    state.raw_json_buffer = pretty;
                    state.raw_json_error = None;
                }
            }
            if raw_open
                && ui.small_button("从表单刷新预览").clicked()
                && let Some(pretty) = ws.node_pretty_json(node_name)
            {
                state.raw_json_buffer = pretty;
                state.raw_json_error = None;
            }
            if raw_open
                && ui
                    .add(theme::primary_button("应用 JSON 到此节点"))
                    .clicked()
            {
                let before = ws.clone();
                match ws.apply_raw_node_json(node_name, &state.raw_json_buffer) {
                    Ok(()) => {
                        state.history.record_discrete(&before);
                        state.history.break_coalesce();
                        state.raw_json_error = None;
                        actions.push(FlowUiAction::Toast(
                            LogLevel::Success,
                            format!("已应用原始 JSON 到节点 {node_name}"),
                        ));
                    }
                    Err(err) => {
                        state.raw_json_error = Some(err);
                    }
                }
            }
        });
        if raw_open {
            if let Some(err) = &state.raw_json_error {
                ui.label(RichText::new(err).size(11.5).color(theme::red()));
            }
            ui.add_space(4.0);
            ui.add(
                egui::TextEdit::multiline(&mut state.raw_json_buffer)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(9),
            );
        }
    });
    if expanded && state.scroll_to_node.as_deref() == Some(node_name) {
        card.response.scroll_to_me(Some(egui::Align::Center));
        state.scroll_to_node = None;
    }
    card.response.rect
}

// ---------------------------------------------------------------------------
// Option editor and live node testing
// ---------------------------------------------------------------------------

fn render_options_panel(
    ui: &mut egui::Ui,
    ws: &mut FlowWorkspace,
    state: &mut FlowUiState,
    actions: &mut Vec<FlowUiAction>,
    task_idx: usize,
    task_nodes: &[String],
) {
    page_card(ui, |ui| {
        ui.label(RichText::new("选项配置").size(16.0).strong());
        ui.label(
            RichText::new("管理 interface.json 的选项、默认值与 pipeline_override")
                .size(11.5)
                .color(theme::secondary_label()),
        );
        ui.add_space(6.0);
        page_subtle_card(ui, |ui| {
            let names = ws.list_option_names();
            if names.is_empty() {
                ui.label(
                    RichText::new(
                        "尚未定义选项。可在下方新建选项，或先加载包含 option 的 interface.json。",
                    )
                    .color(theme::secondary_label()),
                );
            }
            for name in names {
                let before = ws.clone();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(&name).strong());
                    let task_attached = ws.task_options(task_idx).contains(&name);
                    let mut task_attach = task_attached;
                    if ui.checkbox(&mut task_attach, "绑定到当前任务").changed() {
                        ws.set_task_option_attached(task_idx, &name, task_attach);
                        state.history.record_discrete(&before);
                    }
                    let global_attached = ws.global_options().contains(&name);
                    let mut global_attach = global_attached;
                    if ui.checkbox(&mut global_attach, "全局选项").changed() {
                        ws.set_global_option_attached(&name, global_attach);
                        state.history.record_discrete(&before);
                    }
                    if ui.small_button("编辑").clicked() {
                        match ws.get_option_draft(&name) {
                            Ok(Some(draft)) => {
                                state.option_editor_draft = Some(draft);
                                state.selected_option_name = Some(name);
                                state.option_editor_error = None;
                                state.option_quick_state = OptionQuickState::default();
                            }
                            Ok(None) => state.option_editor_error = Some("选项不存在".to_owned()),
                            Err(err) => state.option_editor_error = Some(err),
                        }
                    }
                });
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.new_option_name)
                        .hint_text("新选项名称")
                        .desired_width(220.0),
                );
                if ui.small_button("+ 新建选项").clicked() {
                    let name = state.new_option_name.trim();
                    if name.is_empty() {
                        state.option_editor_error = Some("请输入选项名称".to_owned());
                    } else {
                        state.option_editor_draft = Some(OptionDraft {
                            name: name.to_owned(),
                            kind: OptionKindDraft::Select,
                            label: name.to_owned(),
                            description: String::new(),
                            default_case: "on".to_owned(),
                            default_cases: vec!["on".to_owned()],
                            cases: vec![
                                OptionCaseDraft {
                                    name: "on".to_owned(),
                                    label: "开启".to_owned(),
                                    description: String::new(),
                                    pipeline_override_json: "{}".to_owned(),
                                    extra: Default::default(),
                                },
                                OptionCaseDraft {
                                    name: "off".to_owned(),
                                    label: "关闭".to_owned(),
                                    description: String::new(),
                                    pipeline_override_json: "{}".to_owned(),
                                    extra: Default::default(),
                                },
                            ],
                            inputs: Vec::new(),
                            pipeline_override_json: "{}".to_owned(),
                            extra: Default::default(),
                        });
                        state.selected_option_name = None;
                        state.option_editor_error = None;
                        state.option_quick_state = OptionQuickState::default();
                    }
                }
            });
            if let Some(err) = &state.option_editor_error {
                ui.label(RichText::new(err).color(theme::red()));
            }
            if let Some(mut draft) = state.option_editor_draft.take() {
                ui.add_space(8.0);
                ui.separator();
                if render_option_form(ui, ws, state, actions, &mut draft, task_nodes) {
                    state.option_editor_draft = Some(draft);
                }
            }
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_option_form(
    ui: &mut egui::Ui,
    ws: &mut FlowWorkspace,
    state: &mut FlowUiState,
    actions: &mut Vec<FlowUiAction>,
    draft: &mut OptionDraft,
    task_nodes: &[String],
) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("选项名称").color(theme::secondary_label()));
        ui.add(egui::TextEdit::singleline(&mut draft.name).desired_width(220.0));
        ui.label(RichText::new("类型").color(theme::secondary_label()));
        egui::ComboBox::from_id_salt("option-kind")
            .selected_text(draft.kind.label_zh())
            .width(120.0)
            .show_ui(ui, |ui| {
                for kind in OptionKindDraft::ALL {
                    ui.selectable_value(&mut draft.kind, kind, kind.label_zh());
                }
            });
        ui.label("显示名称");
        ui.add(egui::TextEdit::singleline(&mut draft.label).desired_width(220.0));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("说明");
        ui.add(egui::TextEdit::singleline(&mut draft.description).desired_width(420.0));
    });

    match draft.kind {
        OptionKindDraft::Select | OptionKindDraft::Switch => {
            ui.horizontal_wrapped(|ui| {
                ui.label("默认选项");
                let mut default_case = draft.default_case.clone();
                egui::ComboBox::from_id_salt("option-default-case")
                    .selected_text(if default_case.is_empty() {
                        "（未设置）"
                    } else {
                        &default_case
                    })
                    .width(180.0)
                    .show_ui(ui, |ui| {
                        for case in &draft.cases {
                            ui.selectable_value(&mut default_case, case.name.clone(), &case.name);
                        }
                    });
                draft.default_case = default_case;
            });
            render_option_cases(ui, state, draft, task_nodes);
        }
        OptionKindDraft::Checkbox => {
            ui.label("默认多选");
            let defaults = draft.default_cases.clone();
            let mut defaults = defaults;
            for case in &draft.cases {
                let mut checked = defaults.contains(&case.name);
                if ui.checkbox(&mut checked, &case.name).changed() {
                    if checked {
                        defaults.push(case.name.clone());
                    } else {
                        defaults.retain(|name| name != &case.name);
                    }
                }
            }
            draft.default_cases = defaults;
            render_option_cases(ui, state, draft, task_nodes);
        }
        OptionKindDraft::Input => {
            render_option_inputs(ui, draft);
            ui.label(
                RichText::new("选项级 pipeline_override（支持 {input_name}）")
                    .color(theme::secondary_label()),
            );
            ui.add(
                egui::TextEdit::multiline(&mut draft.pipeline_override_json)
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            );
        }
    }

    ui.horizontal_wrapped(|ui| {
        if ui.add(theme::primary_button("应用选项更改")).clicked() {
            let original_name = state.selected_option_name.clone();
            let before = ws.clone();
            match ws.upsert_option_draft(draft) {
                Ok(()) => {
                    if let Some(old_name) = original_name
                        && old_name != draft.name
                    {
                        ws.delete_option(&old_name);
                    }
                    state.history.record_discrete(&before);
                    state.history.break_coalesce();
                    state.selected_option_name = Some(draft.name.clone());
                    state.option_editor_error = None;
                    actions.push(FlowUiAction::Toast(
                        LogLevel::Success,
                        "选项更改已应用".to_owned(),
                    ));
                }
                Err(err) => state.option_editor_error = Some(err),
            }
        }
        let delete_name = state
            .selected_option_name
            .clone()
            .unwrap_or_else(|| draft.name.clone());
        if ui.add(theme::small_danger_button("删除此选项")).clicked() {
            let before = ws.clone();
            if ws.delete_option(&delete_name) {
                state.history.record_discrete(&before);
                state.history.break_coalesce();
                state.option_editor_draft = None;
                state.selected_option_name = None;
                state.option_editor_error = None;
                actions.push(FlowUiAction::Toast(
                    LogLevel::Warning,
                    "选项已删除".to_owned(),
                ));
                return false;
            }
        }
        if ui.small_button("收起").clicked() {
            state.option_editor_draft = None;
            state.selected_option_name = None;
            state.option_editor_error = None;
            false
        } else {
            true
        }
    });
    true
}

fn render_option_cases(
    ui: &mut egui::Ui,
    state: &mut FlowUiState,
    draft: &mut OptionDraft,
    task_nodes: &[String],
) {
    if state.option_quick_state.node.is_empty() {
        state.option_quick_state.node = task_nodes.first().cloned().unwrap_or_default();
    }
    if state.option_quick_state.field.is_empty() {
        state.option_quick_state.field = "threshold".to_owned();
    }
    ui.label(RichText::new("选项值").size(12.5).strong());
    let mut remove_case = None;
    for (idx, case) in draft.cases.iter_mut().enumerate() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("选项值 {}", idx + 1)).strong());
            if ui.small_button("删除").clicked() {
                remove_case = Some(idx);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("name");
            ui.add(egui::TextEdit::singleline(&mut case.name).desired_width(120.0));
            ui.label("label");
            ui.add(egui::TextEdit::singleline(&mut case.label).desired_width(160.0));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("description");
            ui.add(egui::TextEdit::singleline(&mut case.description).desired_width(420.0));
        });
        if state.option_quick_state.case_idx == idx {
            ui.horizontal_wrapped(|ui| {
                ui.label("快速生成覆盖");
                egui::ComboBox::from_id_salt("option-quick-node")
                    .selected_text(&state.option_quick_state.node)
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for node in task_nodes {
                            ui.selectable_value(
                                &mut state.option_quick_state.node,
                                node.clone(),
                                node,
                            );
                        }
                    });
                egui::ComboBox::from_id_salt("option-quick-field")
                    .selected_text(&state.option_quick_state.field)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for field in ["threshold", "post_delay", "enabled", "action"] {
                            ui.selectable_value(
                                &mut state.option_quick_state.field,
                                field.to_owned(),
                                field,
                            );
                        }
                    });
                ui.add(
                    egui::TextEdit::singleline(&mut state.option_quick_state.value)
                        .hint_text("值，如 0.85 / true")
                        .desired_width(140.0),
                );
                if ui.small_button("生成").clicked() {
                    let value = match serde_json::from_str::<serde_json::Value>(
                        &state.option_quick_state.value,
                    ) {
                        Ok(value) => value,
                        Err(_) => serde_json::Value::String(state.option_quick_state.value.clone()),
                    };
                    case.pipeline_override_json = FlowWorkspace::build_simple_override_snippet(
                        &state.option_quick_state.node,
                        &state.option_quick_state.field,
                        value,
                    );
                }
            });
        }
        ui.add(
            egui::TextEdit::multiline(&mut case.pipeline_override_json)
                .font(egui::TextStyle::Monospace)
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
    }
    if let Some(idx) = remove_case {
        draft.cases.remove(idx);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("+ 添加选项值").clicked() {
            let idx = draft.cases.len() + 1;
            draft.cases.push(OptionCaseDraft {
                name: format!("case_{idx}"),
                label: format!("选项 {idx}"),
                description: String::new(),
                pipeline_override_json: "{}".to_owned(),
                extra: Default::default(),
            });
            state.option_quick_state.case_idx = idx - 1;
        }
        if !draft.cases.is_empty() && ui.small_button("快速生成覆盖").clicked() {
            state.option_quick_state.case_idx = draft.cases.len() - 1;
        }
        if let Some(err) = &state.option_editor_error {
            ui.label(RichText::new(err).color(theme::red()));
        }
    });
}

fn render_option_inputs(ui: &mut egui::Ui, draft: &mut OptionDraft) {
    ui.label(RichText::new("输入框").size(12.5).strong());
    let mut remove_input = None;
    for (idx, input) in draft.inputs.iter_mut().enumerate() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("输入框 {}", idx + 1)).strong());
            ui.label("name");
            ui.add(egui::TextEdit::singleline(&mut input.name).desired_width(120.0));
            ui.label("label");
            ui.add(egui::TextEdit::singleline(&mut input.label).desired_width(160.0));
            if ui.small_button("删除").clicked() {
                remove_input = Some(idx);
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("description");
            ui.add(egui::TextEdit::singleline(&mut input.description).desired_width(220.0));
            ui.label("default");
            ui.add(egui::TextEdit::singleline(&mut input.default).desired_width(160.0));
        });
        ui.horizontal_wrapped(|ui| {
            ui.label("pipeline_type");
            let pipeline_type = if input.pipeline_type.is_empty() {
                "string"
            } else {
                &input.pipeline_type
            };
            let mut selected = pipeline_type.to_owned();
            egui::ComboBox::from_id_salt(("option-input-type", idx))
                .selected_text(&selected)
                .width(110.0)
                .show_ui(ui, |ui| {
                    for kind in ["string", "int", "bool"] {
                        ui.selectable_value(&mut selected, kind.to_owned(), kind);
                    }
                });
            input.pipeline_type = selected;
            ui.label("verify");
            ui.add(egui::TextEdit::singleline(&mut input.verify).desired_width(180.0));
            ui.label("pattern_msg");
            ui.add(egui::TextEdit::singleline(&mut input.pattern_msg).desired_width(180.0));
        });
    }
    if let Some(idx) = remove_input {
        draft.inputs.remove(idx);
    }
    if ui.small_button("+ 添加输入框").clicked() {
        draft.inputs.push(OptionInputDraft {
            name: format!("input_{}", draft.inputs.len() + 1),
            label: String::new(),
            description: String::new(),
            default: String::new(),
            pipeline_type: "string".to_owned(),
            verify: String::new(),
            pattern_msg: String::new(),
            extra: Default::default(),
        });
    }
}

fn render_node_test_panel(
    ui: &mut egui::Ui,
    ws: &mut FlowWorkspace,
    state: &mut FlowUiState,
    actions: &mut Vec<FlowUiAction>,
    node_name: &str,
    runtime: FlowRuntimeContext,
) {
    let Some(node) = ws.node(node_name).cloned() else {
        return;
    };
    let reco_pending = state.pending_reco_test_nodes.contains(node_name);
    let action_pending = state.pending_action_test_nodes.contains(node_name);
    let FlowRuntimeContext {
        busy,
        connected,
        runtime_ready,
        has_cached_frame,
    } = runtime;
    ui.add_space(8.0);
    page_subtle_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("单步实时调试").size(13.0).strong());
            if reco_pending || action_pending {
                status_pill(ui, "测试中...", theme::orange());
            }
        });
        let label = node.display_title().to_owned();
        let (reco_type, reco_param_json) = node.recognition_type_and_param();
        let (action_type, action_param_json) = node.action_type_and_param();
        let previous_reco = state.reco_test_results.get(node_name);
        let (box_rect, detail_json) = previous_reco
            .filter(|res| res.ok && res.hit)
            .map(|res| (res.box_rect, res.detail_json.clone()))
            .unwrap_or(([0, 0, 0, 0], "{}".to_owned()));
        let can_cached_test = runtime_ready && !busy && has_cached_frame && !reco_pending;
        let can_live_test = runtime_ready && !busy && connected && !reco_pending;
        let can_action_test = runtime_ready && !busy && connected && !action_pending;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    can_cached_test,
                    theme::secondary_button("测试识别（当前截图）"),
                )
                .on_disabled_hover_text("请先加载运行时并在「取图」页截取/载入画面")
                .clicked()
            {
                actions.push(FlowUiAction::TestNodeRecognition {
                    node_name: node_name.to_owned(),
                    label,
                    reco_type,
                    reco_param_json,
                    use_live_screencap: false,
                    request_draw: state.test_request_draw,
                });
            }
            if ui
                .add_enabled(can_live_test, theme::secondary_button("截屏并测试识别"))
                .on_disabled_hover_text("请先加载运行时、连接游戏窗口并等待当前测试结束")
                .clicked()
            {
                actions.push(FlowUiAction::TestNodeRecognition {
                    node_name: node_name.to_owned(),
                    label: node.display_title().to_owned(),
                    reco_type: node.recognition_type_and_param().0,
                    reco_param_json: node.recognition_type_and_param().1,
                    use_live_screencap: true,
                    request_draw: state.test_request_draw,
                });
            }
            ui.checkbox(&mut state.test_request_draw, "绘制调试框");
            if ui
                .add_enabled(can_action_test, theme::secondary_button("试执行动作"))
                .on_disabled_hover_text("请先加载运行时、连接游戏窗口并等待当前测试结束")
                .clicked()
            {
                actions.push(FlowUiAction::TestNodeAction {
                    node_name: node_name.to_owned(),
                    label: node.display_title().to_owned(),
                    action_type,
                    action_param_json,
                    box_rect,
                    reco_detail_json: detail_json,
                });
            }
        });
        if let Some(res) = state.reco_test_results.get(node_name) {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                status_pill(
                    ui,
                    if !res.ok {
                        "失败"
                    } else if res.hit {
                        "命中"
                    } else {
                        "未命中"
                    },
                    if !res.ok {
                        theme::red()
                    } else if res.hit {
                        theme::green()
                    } else {
                        theme::orange()
                    },
                );
                ui.label(format!("耗时 {} ms", res.elapsed_ms));
                if res.source_resolution == res.scaled_resolution {
                    ui.label(format!(
                        "画面 {}×{}",
                        res.source_resolution.0, res.source_resolution.1
                    ));
                } else {
                    ui.label(format!(
                        "画面 {}×{} -> {}×{}",
                        res.source_resolution.0,
                        res.source_resolution.1,
                        res.scaled_resolution.0,
                        res.scaled_resolution.1
                    ));
                }
                let [x, y, w, h] = res.box_rect;
                ui.label(format!("框 [{x}, {y}, {w}, {h}]"));
            });
            if let Some(err) = &res.error {
                ui.label(RichText::new(err).color(theme::red()));
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(score) = res.best_score {
                    ui.label(format!("最佳分 {score:.4}"));
                }
                if let Some(score) = res.second_score {
                    ui.label(format!("次佳分 {score:.4}"));
                }
                if let Some(threshold) = res.suggested_threshold {
                    ui.label(format!("推荐阈值 {threshold:.2}"));
                    if matches!(node.recognition, RecognitionDraft::TemplateMatch { .. })
                        && ui
                            .add(theme::small_danger_button(format!(
                                "应用推荐阈值 ({threshold:.2})"
                            )))
                            .clicked()
                    {
                        let before = ws.clone();
                        if let Some(node) = ws.node_mut_quiet(node_name)
                            && let RecognitionDraft::TemplateMatch {
                                threshold: current, ..
                            } = &mut node.recognition
                        {
                            *current = threshold;
                            state.history.record_discrete(&before);
                            state.history.break_coalesce();
                            actions.push(FlowUiAction::Toast(
                                LogLevel::Success,
                                "已应用推荐阈值".to_owned(),
                            ));
                        }
                    }
                }
                if let Some(count) = res.best_count {
                    ui.label(format!("命中像素数 {count}"));
                }
                if let Some(text) = &res.ocr_text {
                    ui.label(format!("识别文本「{text}」"));
                }
            });
            for summary in &res.sub_summaries {
                ui.label(format!("• {summary}"));
            }
            for (idx, candidate) in res.candidates.iter().take(5).enumerate() {
                let [x, y, w, h] = candidate.box_rect;
                ui.label(
                    RichText::new(format!(
                        "#{} score={} [{x},{y},{w},{h}]",
                        idx + 1,
                        candidate
                            .score
                            .map(|s| format!("{s:.2}"))
                            .unwrap_or_else(|| "-".to_owned())
                    ))
                    .monospace()
                    .size(11.0),
                );
            }
            if let Some(texture) = state.reco_test_textures.get(node_name) {
                let size = texture.size_vec2();
                let scale = (360.0 / size.x.max(1.0))
                    .min(200.0 / size.y.max(1.0))
                    .min(1.0);
                ui.add(egui::Image::new(texture).fit_to_exact_size(size * scale));
            }
            let json_open = state.expanded_test_json_nodes.contains(node_name);
            if ui
                .small_button(if json_open {
                    "收起原始详情 JSON"
                } else {
                    "查看原始详情 JSON"
                })
                .clicked()
            {
                if json_open {
                    state.expanded_test_json_nodes.remove(node_name);
                } else {
                    state.expanded_test_json_nodes.insert(node_name.to_owned());
                }
            }
            if json_open {
                egui::ScrollArea::vertical()
                    .max_height(140.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut res.detail_json.clone())
                                .font(egui::TextStyle::Monospace)
                                .interactive(false)
                                .desired_width(f32::INFINITY),
                        );
                    });
            }
        }
        if let Some(result) = state.action_test_results.get(node_name) {
            ui.horizontal_wrapped(|ui| {
                status_pill(
                    ui,
                    if result.success {
                        "动作成功"
                    } else {
                        "动作失败"
                    },
                    if result.success {
                        theme::green()
                    } else {
                        theme::red()
                    },
                );
                ui.label(format!("耗时 {} ms", result.elapsed_ms));
                ui.label(&result.message);
            });
        }
    });
}

fn render_point_method(ui: &mut egui::Ui, id_salt: (&str, &str), method: &mut Option<String>) {
    let mut selected = method.clone().unwrap_or_default();
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("选点方式").color(theme::secondary_label()));
            egui::ComboBox::from_id_salt("point-method")
                .selected_text(if selected.is_empty() {
                    "默认"
                } else {
                    &selected
                })
                .width(180.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut selected, String::new(), "默认");
                    for (name, description) in POINT_METHODS {
                        ui.selectable_value(
                            &mut selected,
                            (*name).to_owned(),
                            format!("{name} - {description}"),
                        );
                    }
                });
            *method = if selected.is_empty() {
                None
            } else {
                Some(selected)
            };
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn render_composite_recognition(
    ui: &mut egui::Ui,
    state: &mut FlowUiState,
    node_name: &str,
    kind: &str,
    items: &mut Vec<serde_json::Value>,
    box_index: &mut Option<i32>,
    all_nodes: &[String],
) -> bool {
    if kind == "And" {
        let mut enabled = box_index.is_some();
        if ui
            .checkbox(&mut enabled, "指定子识别框 (box_index)")
            .changed()
        {
            *box_index = if enabled { Some(0) } else { None };
        }
        if let Some(index) = box_index {
            ui.add(egui::DragValue::new(index).range(0..=100));
        }
    }
    let mut remove = None;
    let mut structural_changed = false;
    for (idx, item) in items.iter_mut().enumerate() {
        let key = format!("sub:{node_name}:{idx}");
        let buffer = state.sub_recognition_buffers.entry(key).or_default();
        if buffer.is_empty() {
            *buffer = serde_json::to_string_pretty(item).unwrap_or_default();
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("子识别 {}", idx + 1)).strong());
            if item.is_string() {
                ui.label("引用已有节点");
                let mut selected = item.as_str().unwrap_or_default().to_owned();
                egui::ComboBox::from_id_salt(("sub-node", node_name, idx))
                    .selected_text(&selected)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for node in all_nodes {
                            ui.selectable_value(&mut selected, node.clone(), node);
                        }
                    });
                if selected != item.as_str().unwrap_or_default() {
                    *item = serde_json::Value::String(selected);
                }
            } else {
                ui.label("内联识别 JSON");
            }
            if ui.small_button("删除").clicked() {
                remove = Some(idx);
            }
        });
        let inline_error = if item.is_string() {
            None
        } else {
            match serde_json::from_str::<serde_json::Value>(buffer) {
                Ok(value) if value.is_object() => None,
                Ok(_) => Some("子识别必须是 JSON 对象".to_owned()),
                Err(err) => Some(format!("子识别 JSON 无效：{err}")),
            }
        };
        if let Some(err) = inline_error {
            ui.label(RichText::new(err).color(theme::red()));
        }
        if !item.is_string()
            && ui
                .add(
                    egui::TextEdit::multiline(buffer)
                        .font(egui::TextStyle::Monospace)
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(buffer)
            && value.is_object()
        {
            *item = value;
        }
    }
    if let Some(idx) = remove {
        items.remove(idx);
        structural_changed = true;
        state
            .sub_recognition_buffers
            .retain(|key, _| !key.starts_with(&format!("sub:{node_name}:")));
    }
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("+ 引用节点").clicked() {
            items.push(serde_json::Value::String(
                all_nodes.first().cloned().unwrap_or_default(),
            ));
            structural_changed = true;
        }
        if ui.small_button("+ 内联子识别").clicked() {
            items.push(serde_json::json!({"recognition": {"type": "DirectHit", "param": {}}}));
            structural_changed = true;
        }
    });
    structural_changed
}

fn render_opt_u32(ui: &mut egui::Ui, label: &str, value: &mut Option<u32>, default: u32) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, label).changed() {
        *value = if enabled { Some(default) } else { None };
    }
    if let Some(value) = value {
        ui.add(egui::DragValue::new(value).range(0..=600_000).speed(25));
    }
}

// ---------------------------------------------------------------------------
// Small reusable field editors
// ---------------------------------------------------------------------------

fn default_template_path(node_name: &str) -> String {
    format!(
        "custom/{}.png",
        node_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            })
            .collect::<String>()
    )
}

fn render_optional_roi(ui: &mut egui::Ui, id_salt: (&str, &str), roi: &mut Option<[i32; 4]>) {
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut enabled = roi.is_some();
            if ui
                .checkbox(&mut enabled, "限定 ROI 区域 [x, y, w, h]")
                .changed()
            {
                *roi = if enabled {
                    Some([0, 0, 1280, 720])
                } else {
                    None
                };
            }
            if let Some(r) = roi.as_mut() {
                for (lbl, v) in ["x", "y", "w", "h"].into_iter().zip(r.iter_mut()) {
                    ui.label(RichText::new(lbl).size(11.5).color(theme::tertiary_label()));
                    ui.add(egui::DragValue::new(v).range(0..=8192));
                }
            }
        });
    });
}

fn render_optional_offset(ui: &mut egui::Ui, id_salt: (&str, &str), offset: &mut Option<[i32; 4]>) {
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            let mut enabled = offset.is_some();
            if ui
                .checkbox(&mut enabled, "点击偏移 [dx, dy, dw, dh]")
                .changed()
            {
                *offset = if enabled { Some([0, 0, 0, 0]) } else { None };
            }
            if let Some(o) = offset.as_mut() {
                for (lbl, v) in ["dx", "dy", "dw", "dh"].into_iter().zip(o.iter_mut()) {
                    ui.label(RichText::new(lbl).size(11.5).color(theme::tertiary_label()));
                    ui.add(egui::DragValue::new(v).range(-4096..=4096));
                }
            }
        });
    });
}

fn render_target_editor(
    ui: &mut egui::Ui,
    id_salt: (&str, &str),
    label: &str,
    target: &mut TargetDraft,
    all_nodes: &[String],
) {
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).color(theme::secondary_label()));
            egui::ComboBox::from_id_salt("tgt-kind")
                .selected_text(target.kind_label())
                .width(150.0)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            matches!(target, TargetDraft::SelfMatch),
                            "命中位置（自动）",
                        )
                        .clicked()
                    {
                        *target = TargetDraft::SelfMatch;
                    }
                    if ui
                        .selectable_label(
                            matches!(target, TargetDraft::Point(_)),
                            "固定坐标 [x, y]",
                        )
                        .clicked()
                    {
                        *target = TargetDraft::Point([640, 360]);
                    }
                    if ui
                        .selectable_label(
                            matches!(target, TargetDraft::Rect(_)),
                            "固定区域 [x, y, w, h]",
                        )
                        .clicked()
                    {
                        *target = TargetDraft::Rect([540, 300, 200, 120]);
                    }
                    if ui
                        .selectable_label(
                            matches!(target, TargetDraft::NodeRef(_)),
                            "引用其他步骤结果",
                        )
                        .clicked()
                    {
                        let first = all_nodes.first().cloned().unwrap_or_default();
                        *target = TargetDraft::NodeRef(first);
                    }
                });

            match target {
                TargetDraft::SelfMatch => {}
                TargetDraft::Point([x, y]) => {
                    ui.label("x");
                    ui.add(egui::DragValue::new(x).range(0..=8192));
                    ui.label("y");
                    ui.add(egui::DragValue::new(y).range(0..=8192));
                }
                TargetDraft::Rect([x, y, w, h]) => {
                    for (l, v) in [("x", x), ("y", y), ("w", w), ("h", h)] {
                        ui.label(l);
                        ui.add(egui::DragValue::new(v).range(0..=8192));
                    }
                }
                TargetDraft::NodeRef(node_ref) => {
                    egui::ComboBox::from_id_salt("tgt-node")
                        .selected_text(if node_ref.is_empty() {
                            "选择节点"
                        } else {
                            node_ref.as_str()
                        })
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for n in all_nodes {
                                ui.selectable_value(node_ref, n.clone(), n);
                            }
                        });
                }
            }
        });
    });
}

fn render_opt_ms(ui: &mut egui::Ui, label: &str, value: &mut Option<u32>, default_ms: u32) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, label).changed() {
        *value = if enabled { Some(default_ms) } else { None };
    }
    if let Some(ms) = value.as_mut() {
        ui.add(
            egui::DragValue::new(ms)
                .range(0..=600_000)
                .speed(25)
                .suffix(" ms"),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn render_next_list_editor(
    ui: &mut egui::Ui,
    id_salt: (&str, &str),
    label: &str,
    items: &mut Vec<NextTarget>,
    explicit_empty: &mut bool,
    pending_target: &mut String,
    all_nodes: &[String],
    title_map: &BTreeMap<String, String>,
) -> bool {
    ui.push_id(id_salt, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).color(theme::secondary_label()));
            if items.is_empty() {
                ui.label(
                    RichText::new("（空：此步执行后结束）")
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
            }
        });

        let mut swap: Option<(usize, usize)> = None;
        let mut remove: Option<usize> = None;
        let mut structural_changed = false;
        let len = items.len();
        for (i, item) in items.iter().enumerate() {
            let text = item.display_text();
            let friendly = item
                .referenced_node()
                .and_then(|n| title_map.get(n))
                .map(|t| format!("{t} ({text})"))
                .unwrap_or(text);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("  {}. {friendly}", i + 1))
                        .size(12.0)
                        .color(theme::label()),
                );
                if ui
                    .add_enabled(
                        i > 0,
                        egui::Button::new("↑").min_size(Vec2::new(22.0, 20.0)),
                    )
                    .clicked()
                {
                    swap = Some((i - 1, i));
                }
                if ui
                    .add_enabled(
                        i + 1 < len,
                        egui::Button::new("↓").min_size(Vec2::new(22.0, 20.0)),
                    )
                    .clicked()
                {
                    swap = Some((i, i + 1));
                }
                if ui.small_button("移除").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some((a, b)) = swap {
            items.swap(a, b);
        }
        if let Some(idx) = remove {
            items.remove(idx);
            structural_changed = true;
            if items.is_empty() {
                *explicit_empty = false;
            }
        }

        if !all_nodes.is_empty() {
            if pending_target.is_empty() {
                *pending_target = all_nodes[0].clone();
            }
            ui.horizontal_wrapped(|ui| {
                let preview = title_map
                    .get(pending_target.as_str())
                    .map(|t| format!("{t} ({pending_target})"))
                    .unwrap_or_else(|| pending_target.clone());
                egui::ComboBox::from_id_salt("add-target-combo")
                    .selected_text(preview)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for n in all_nodes {
                            let lbl = title_map
                                .get(n)
                                .map(|t| format!("{t} ({n})"))
                                .unwrap_or_else(|| n.clone());
                            ui.selectable_value(pending_target, n.clone(), lbl);
                        }
                    });
                if ui.small_button("+ 添加跳转").clicked()
                    && !pending_target.is_empty()
                    && !items
                        .iter()
                        .any(|x| x.referenced_node() == Some(pending_target.as_str()))
                {
                    items.push(NextTarget::plain(pending_target.clone()));
                    *explicit_empty = false;
                    structural_changed = true;
                }
            });
        }
        structural_changed
    })
    .inner
}

trait WorkspaceClampExt {
    fn selected_clamp(&self, idx: &mut usize) -> bool;
}

impl WorkspaceClampExt for FlowWorkspace {
    fn selected_clamp(&self, idx: &mut usize) -> bool {
        if self.tasks.is_empty() {
            let changed = *idx != 0;
            *idx = 0;
            changed
        } else if *idx >= self.tasks.len() {
            *idx = self.tasks.len() - 1;
            true
        } else {
            false
        }
    }
}

fn page_card<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    theme::card().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui)
    })
}

fn page_subtle_card<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    theme::subtle_card().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        add_contents(ui)
    })
}

fn status_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).color(color).strong());
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn test_workspace(tag: &str) -> (std::path::PathBuf, FlowWorkspace) {
        let dir =
            std::env::temp_dir().join(format!("maa5771-flow-ui-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp workspace");
        fs::write(
            dir.join("interface.json"),
            r#"{"task":[{"name":"Test","entry":"A"}]}"#,
        )
        .expect("write interface");
        fs::write(
            dir.join("Test.json"),
            r#"{"A":{"recognition":"DirectHit","action":"DoNothing"}}"#,
        )
        .expect("write pipeline");
        let ws = FlowWorkspace::load(&dir.join("interface.json"), &dir).expect("load workspace");
        (dir, ws)
    }

    #[test]
    fn default_state_initializes_new_editor_fields() {
        let state = FlowUiState::default();
        assert!(!state.show_flowchart);
        assert!(!state.show_options_panel);
        assert!(state.dragging_step_node.is_none());
        assert!(state.expanded_advanced_nodes.is_empty());
        assert!(state.expanded_test_json_nodes.is_empty());
        assert!(state.option_quick_state.node.is_empty());
    }

    #[test]
    fn expanded_editor_panels_render_headlessly() {
        let (dir, mut ws) = test_workspace("render");
        let node = ws.node_mut_quiet("A").unwrap();
        node.recognition = RecognitionDraft::And {
            all_of: vec![
                serde_json::json!("A"),
                serde_json::json!({"recognition": {"type": "DirectHit", "param": {}}}),
            ],
            box_index: Some(0),
            extra: Default::default(),
        };
        node.action = ActionDraft::MultiSwipe {
            swipes: vec![serde_json::json!({
                "begin": [0, 0], "end": [10, 10], "duration": 100, "starting": 0
            })],
            extra: Default::default(),
        };
        let mut state = FlowUiState {
            workspace: Some(ws),
            show_flowchart: true,
            show_options_panel: true,
            option_editor_draft: Some(OptionDraft {
                name: "demo".to_owned(),
                kind: OptionKindDraft::Select,
                label: "示例".to_owned(),
                description: String::new(),
                default_case: "on".to_owned(),
                default_cases: vec!["on".to_owned()],
                cases: vec![OptionCaseDraft {
                    name: "on".to_owned(),
                    label: "开启".to_owned(),
                    description: String::new(),
                    pipeline_override_json: "{}".to_owned(),
                    extra: Default::default(),
                }],
                inputs: Vec::new(),
                pipeline_override_json: "{}".to_owned(),
                extra: Default::default(),
            }),
            ..FlowUiState::default()
        };
        state.expanded_nodes.insert("A".to_owned());
        state.expanded_advanced_nodes.insert("A".to_owned());
        let ctx = egui::Context::default();
        let mascot = ctx.load_texture(
            "test-mascot",
            egui::ColorImage::new([1, 1], vec![Color32::WHITE]),
            egui::TextureOptions::LINEAR,
        );
        let output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1280.0, 960.0),
                )),
                ..Default::default()
            },
            |ui| {
                render_flow_tab(
                    ui,
                    &mut state,
                    &mascot,
                    &dir,
                    &dir,
                    &[],
                    FlowRuntimeContext {
                        busy: false,
                        connected: true,
                        runtime_ready: true,
                        has_cached_frame: true,
                    },
                );
            },
        );
        assert!(!output.shapes.is_empty());
        assert!(state.workspace.is_some());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn undo_redo_restores_workspace_and_clears_transient_editors() {
        let (dir, ws) = test_workspace("history");
        let mut state = FlowUiState {
            workspace: Some(ws),
            selected_task_idx: 99,
            ..FlowUiState::default()
        };
        let mut before = state.workspace.clone().unwrap();
        before.tasks[0].label = "Test".to_owned();
        state.workspace.as_mut().unwrap().tasks[0].label = "Test".to_owned();
        state.workspace.as_mut().unwrap().tasks[0].label = "修改后".to_owned();
        state.history.record_discrete(&before);
        state.rename_target_node = Some("A".to_owned());
        state.raw_json_error = Some("stale".to_owned());
        state.option_editor_error = Some("stale".to_owned());

        assert!(state.restore_history(false));
        assert_eq!(state.workspace.as_ref().unwrap().tasks[0].label, "Test");
        assert_eq!(state.selected_task_idx, 0);
        assert!(state.rename_target_node.is_none());
        assert!(state.raw_json_error.is_none());
        assert!(state.option_editor_error.is_none());

        assert!(state.restore_history(true));
        assert_eq!(state.workspace.as_ref().unwrap().tasks[0].label, "修改后");
        assert!(!state.restore_history(true));
        let _ = fs::remove_dir_all(dir);
    }
}
