//! Main egui runner shell for Maa5771.
//!
//! Preserves the original *Morimens* (`忘却前夜`) Keeper's Terminal visual identity
//! (4 curated light/dark skins, 12 side-band character portraits, 17 chibi emoji mascots,
//! translucent glass cards, frameless window chrome with 8-way resizing) while delegating
//! capture, recognition, input, and pipeline execution to MaaFramework v6.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, Stroke, Vec2};
use regex::Regex;

use crate::art::{self, BackgroundArt, PortraitStrength};
use crate::config::{InferenceBackend, TaskRunConfig, UiSettings, UserConfig};
use crate::cropper::{
    self, ColorMaskPreview, ColorSpaceMethod, DebugImageEntry, OcrModelCheck, PipelineTemplateRef,
    PixelRect, TemplateMaskEditor,
};
use crate::engine::{
    ActionTestRequest, ActionTestResult, CapturedFrame, ConnectRequest, ConnectionState,
    EngineCommand, EngineEvent, EngineHandle, KEYBOARD_CHOICES, LogEntry, LogLevel, MOUSE_CHOICES,
    OverrideImageSpec, QueueOutcome, QueuedTask, RecognitionTestRequest, RecognitionTestResult,
    RecognitionTestTarget, RunState, RuntimeState, SCREENCAP_CHOICES, WindowInfo,
};
use crate::flow_ui::{self, FlowUiAction, FlowUiState};
use crate::interface::{InterfaceManifest, OptionDef, OptionValue};
use crate::mascot::{MascotId, Mascots};
use crate::paths::{self, AppPaths};
use crate::theme;

const MAX_LOG_ENTRIES: usize = 1000;
const CONFIG_SAVE_DEBOUNCE: Duration = Duration::from_millis(350);
const TOAST_DURATION: Duration = Duration::from_secs(4);
const RESIZE_BORDER: f32 = 6.0;
const RESIZE_CORNER: f32 = 12.0;
const MAX_OPTION_DEPTH: usize = 6;
/// Cropper canvas viewport height in points.
const CROPPER_CANVAS_HEIGHT: f32 = 430.0;
const CROPPER_ZOOM_MIN: f32 = 0.25;
const CROPPER_ZOOM_MAX: f32 = 6.0;
const CROPPER_MASK_CANVAS_MAX: Vec2 = Vec2::new(420.0, 260.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTab {
    Run,
    Flow,
    Cropper,
    Logs,
    Settings,
}

impl AppTab {
    pub const ALL: [Self; 5] = [
        Self::Run,
        Self::Flow,
        Self::Cropper,
        Self::Logs,
        Self::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Run => "运行",
            Self::Flow => "流程",
            Self::Cropper => "取图",
            Self::Logs => "日志",
            Self::Settings => "设置",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowControl {
    Minimize,
    Maximize,
    Restore,
    Close,
}

#[derive(Debug, Clone)]
struct ToastState {
    message: String,
    level: LogLevel,
    expires_at: Instant,
}

#[derive(Debug, Clone)]
struct LastRunSummary {
    outcome: QueueOutcome,
    summary: String,
}

#[derive(Debug, Clone)]
struct CropperReturnTarget {
    node_name: String,
    step_label: String,
}

/// Active interaction mode of the Cropper canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropperToolMode {
    Crop,
    MaskBrush,
    ColorPicker,
}

impl CropperToolMode {
    const ALL: [Self; 3] = [Self::Crop, Self::MaskBrush, Self::ColorPicker];

    fn label(self) -> &'static str {
        match self {
            Self::Crop => "框选模板",
            Self::MaskBrush => "绿幕涂抹",
            Self::ColorPicker => "取色 ColorMatch",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Crop => "在画面上拖拽框选模板区域",
            Self::MaskBrush => "用笔刷涂抹需要忽略的像素（保存为 green_mask）",
            Self::ColorPicker => "点击取单像素颜色，拖拽取区域平均颜色",
        }
    }
}

/// What a ColorMatch sample request should read from the current frame.
#[derive(Debug, Clone, Copy)]
enum ColorSampleRequest {
    Pixel(u32, u32),
    Rect(PixelRect),
}

struct CropperState {
    source_label: String,
    local_path_input: String,
    frame: Option<CapturedFrame>,
    texture: Option<egui::TextureHandle>,
    drag_anchor: Option<(f32, f32)>,
    selection: Option<PixelRect>,
    target_rel_path: String,
    node_name: String,
    threshold: f32,
    include_roi: bool,
    roi_padding: u32,
    resize_to_short_side: bool,
    template_refs: Vec<PipelineTemplateRef>,
    existing_images: Vec<String>,
    show_existing_images: bool,
    last_saved_info: Option<String>,
    return_target: Option<CropperReturnTarget>,
    tool_mode: CropperToolMode,
    canvas_zoom: f32,
    canvas_pan: Vec2,
    pan_mode: bool,
    file_picker_rx: Option<mpsc::Receiver<Result<Option<PathBuf>, String>>>,
    // Green-mask brush state.
    mask_editor: Option<TemplateMaskEditor>,
    mask_texture: Option<egui::TextureHandle>,
    mask_brush_radius: u32,
    mask_erase_mode: bool,
    mask_last_pos: Option<(i32, i32)>,
    mask_source_key: Option<(PixelRect, Option<u32>)>,
    // ColorMatch picker state.
    color_method: ColorSpaceMethod,
    color_tolerance: Vec<i32>,
    color_lower: Vec<i32>,
    color_upper: Vec<i32>,
    color_count: u32,
    color_connected: bool,
    color_show_overlay: bool,
    color_sample_rgb: Option<[u8; 3]>,
    color_sample_pixels: usize,
    color_overlay_preview: Option<ColorMaskPreview>,
    color_overlay_texture: Option<egui::TextureHandle>,
    color_overlay_dirty: bool,
    color_drag_anchor: Option<(f32, f32)>,
    // In-cropper live recognition test.
    last_reco_test: Option<RecognitionTestResult>,
    last_reco_draw_tex: Option<egui::TextureHandle>,
    pending_reco_test: bool,
    test_request_draw: bool,
}

impl Default for CropperState {
    fn default() -> Self {
        Self {
            source_label: String::new(),
            local_path_input: String::new(),
            frame: None,
            texture: None,
            drag_anchor: None,
            selection: None,
            target_rel_path: "event/start.png".to_owned(),
            node_name: "M5771_Event_Start".to_owned(),
            threshold: 0.80,
            include_roi: true,
            roi_padding: 32,
            resize_to_short_side: true,
            template_refs: Vec::new(),
            existing_images: Vec::new(),
            show_existing_images: false,
            last_saved_info: None,
            return_target: None,
            tool_mode: CropperToolMode::Crop,
            canvas_zoom: 1.0,
            canvas_pan: Vec2::ZERO,
            pan_mode: false,
            file_picker_rx: None,
            mask_editor: None,
            mask_texture: None,
            mask_brush_radius: 4,
            mask_erase_mode: false,
            mask_last_pos: None,
            mask_source_key: None,
            color_method: ColorSpaceMethod::Hsv,
            color_tolerance: ColorSpaceMethod::Hsv.default_tolerance(),
            color_lower: vec![0, 0, 0],
            color_upper: vec![180, 255, 255],
            color_count: 50,
            color_connected: false,
            color_show_overlay: true,
            color_sample_rgb: None,
            color_sample_pixels: 0,
            color_overlay_preview: None,
            color_overlay_texture: None,
            color_overlay_dirty: true,
            color_drag_anchor: None,
            last_reco_test: None,
            last_reco_draw_tex: None,
            pending_reco_test: false,
            test_request_draw: true,
        }
    }
}

impl CropperState {
    /// Drop the green-mask editor (it no longer matches the framed region).
    fn reset_mask_editor(&mut self) {
        self.mask_editor = None;
        self.mask_texture = None;
        self.mask_source_key = None;
        self.mask_last_pos = None;
    }

    /// Invalidate the cached ColorMatch overlay so it is recomputed on the next frame.
    fn mark_color_overlay_dirty(&mut self) {
        self.color_overlay_dirty = true;
        self.color_overlay_texture = None;
        self.color_overlay_preview = None;
    }

    /// Resize `lower` / `upper` / `tolerance` to the current color space channel count.
    fn normalize_color_channels(&mut self) {
        let channels = self.color_method.channel_names().len();
        let maxima = self.color_method.channel_max();
        let fix = |values: &mut Vec<i32>, fallback: i32| {
            values.resize(channels, fallback);
            values.truncate(channels);
            for (i, value) in values.iter_mut().enumerate() {
                let max = maxima.get(i).copied().unwrap_or(255);
                *value = (*value).clamp(0, max);
            }
        };
        fix(&mut self.color_lower, 0);
        fix(&mut self.color_upper, 255);
        fix(&mut self.color_tolerance, 0);
    }
}

pub struct Maa5771App {
    paths: AppPaths,
    config: UserConfig,
    manifest: Option<InterfaceManifest>,
    manifest_error: Option<String>,
    manifest_warnings: Vec<String>,

    engine: EngineHandle,
    runtime_state: RuntimeState,
    windows: Vec<WindowInfo>,
    selected_hwnd: Option<usize>,
    connection_state: ConnectionState,
    loaded_resource_label: Option<String>,
    loaded_nodes: BTreeSet<String>,
    run_state: RunState,
    last_run: Option<LastRunSummary>,

    logs: Vec<LogEntry>,
    log_filter: Option<LogLevel>,
    log_search: String,
    log_auto_scroll: bool,
    debug_images: Vec<DebugImageEntry>,

    active_tab: AppTab,
    expanded_tasks: BTreeSet<String>,
    preview_override_tasks: BTreeSet<String>,
    show_shared_options: bool,
    flow_ui: FlowUiState,
    cropper: CropperState,
    pending_jump_to_cropper: bool,
    ocr_issues: Vec<OcrModelCheck>,
    next_test_request_id: u64,

    mascots: Mascots,
    background_art: BackgroundArt,
    portrait_index: usize,
    applied_skin_id: String,
    applied_dark: bool,

    config_dirty_since: Option<Instant>,
    toast: Option<ToastState>,
    pending_auto_load_resource: bool,
    pending_deferred_init: bool,
    rendered_first_frame: bool,
}

impl Maa5771App {
    /// Entry point invoked by `eframe::run_native`.
    pub fn new(cc: &eframe::CreationContext<'_>, paths: AppPaths) -> Self {
        Self::build(&cc.egui_ctx, paths, true)
    }

    /// Headless constructor used by UI smoke tests (does not auto-load external SDK libraries).
    pub fn new_headless(ctx: &egui::Context, paths: AppPaths) -> Self {
        Self::build(ctx, paths, false)
    }

    fn build(ctx: &egui::Context, paths: AppPaths, auto_init_runtime: bool) -> Self {
        let mut logs = Vec::new();
        let mut config = match UserConfig::load_or_default(&paths.config_path()) {
            Ok(cfg) => cfg,
            Err(err) => {
                logs.push(LogEntry::now(
                    LogLevel::Warning,
                    "配置",
                    format!("{err}，已回退默认配置"),
                ));
                UserConfig::default()
            }
        };

        let (manifest, manifest_error, manifest_warnings) =
            match InterfaceManifest::load(&paths.interface_path()) {
                Ok(m) => {
                    config.reconcile(&m);
                    let warns = m.diagnostics(&paths.root);
                    (Some(m), None, warns)
                }
                Err(err) => {
                    logs.push(LogEntry::now(LogLevel::Error, "清单", err.clone()));
                    (None, Some(err), Vec::new())
                }
            };

        let dark = if config.ui.follow_system_dark {
            ctx.system_theme() == Some(egui::Theme::Dark)
        } else {
            config.ui.dark_mode
        };
        theme::install(ctx, &config.ui.skin_id, dark);

        let mascots = Mascots::new(ctx);
        let background_art = BackgroundArt::load(ctx);
        let portrait_index = if config.ui.portrait_id.is_empty() {
            0
        } else {
            background_art.index_of(&config.ui.portrait_id).unwrap_or(0)
        };
        if config.ui.portrait_id.is_empty()
            && let Some(first) = background_art.id(portrait_index)
        {
            config.ui.portrait_id = first.to_owned();
        }

        let engine = EngineHandle::spawn(
            paths.clone(),
            if auto_init_runtime {
                Some(ctx.clone())
            } else {
                None
            },
        );

        let mut app = Self {
            paths,
            applied_skin_id: config.ui.skin_id.clone(),
            applied_dark: dark,
            config,
            manifest,
            manifest_error,
            manifest_warnings,
            engine,
            runtime_state: RuntimeState::NotChecked,
            windows: Vec::new(),
            selected_hwnd: None,
            connection_state: ConnectionState::Disconnected,
            loaded_resource_label: None,
            loaded_nodes: BTreeSet::new(),
            run_state: RunState::Idle,
            last_run: None,
            logs,
            log_filter: None,
            log_search: String::new(),
            log_auto_scroll: true,
            debug_images: Vec::new(),
            active_tab: AppTab::Run,
            expanded_tasks: BTreeSet::new(),
            preview_override_tasks: BTreeSet::new(),
            show_shared_options: false,
            flow_ui: FlowUiState::default(),
            cropper: CropperState::default(),
            pending_jump_to_cropper: false,
            ocr_issues: Vec::new(),
            next_test_request_id: 1,
            mascots,
            background_art,
            portrait_index,
            config_dirty_since: None,
            toast: None,
            pending_auto_load_resource: auto_init_runtime,
            pending_deferred_init: auto_init_runtime,
            rendered_first_frame: false,
        };

        // In live GUI startup, defer disk scans, heavy OS font loading, and
        // MaaFramework DLL loading until right after the first frame paints so
        // the window appears immediately.
        if !auto_init_runtime {
            app.refresh_cropper_assets();
            app.refresh_debug_images();
        }
        app
    }

    pub fn set_active_tab(&mut self, tab: AppTab) {
        self.active_tab = tab;
    }

    pub fn active_tab(&self) -> AppTab {
        self.active_tab
    }

    fn mark_dirty(&mut self) {
        if self.config_dirty_since.is_none() {
            self.config_dirty_since = Some(Instant::now());
        }
    }

    fn flush_config_if_dirty(&mut self, force: bool) {
        let Some(since) = self.config_dirty_since else {
            return;
        };
        if !force && since.elapsed() < CONFIG_SAVE_DEBOUNCE {
            return;
        }
        self.config_dirty_since = None;
        if let Err(err) = self.config.save(&self.paths.config_path()) {
            self.push_log(LogLevel::Warning, "配置", err.clone());
            self.set_toast(LogLevel::Warning, err);
        }
    }

    fn push_log(&mut self, level: LogLevel, source: impl Into<String>, message: impl Into<String>) {
        self.logs.push(LogEntry::now(level, source, message));
        if self.logs.len() > MAX_LOG_ENTRIES {
            let drain = self.logs.len() - MAX_LOG_ENTRIES;
            self.logs.drain(0..drain);
        }
    }

    fn set_toast(&mut self, level: LogLevel, message: impl Into<String>) {
        self.toast = Some(ToastState {
            message: message.into(),
            level,
            expires_at: Instant::now() + TOAST_DURATION,
        });
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        let desired_dark = if self.config.ui.follow_system_dark {
            ctx.system_theme() == Some(egui::Theme::Dark)
        } else {
            self.config.ui.dark_mode
        };
        if desired_dark != self.applied_dark || self.config.ui.skin_id != self.applied_skin_id {
            self.applied_dark = desired_dark;
            self.applied_skin_id = self.config.ui.skin_id.clone();
            theme::apply(ctx, &self.applied_skin_id, self.applied_dark);
        }
    }

    fn active_bundle_paths(&self) -> Vec<PathBuf> {
        let Some(manifest) = &self.manifest else {
            return Vec::new();
        };
        manifest.resolve_resource_paths(&self.config.selected_resource, &self.paths.root)
    }

    fn active_bundle_root(&self) -> PathBuf {
        self.active_bundle_paths()
            .last()
            .cloned()
            .unwrap_or_else(|| self.paths.root.join("resource").join("base"))
    }

    fn active_image_root(&self) -> PathBuf {
        self.active_bundle_paths()
            .last()
            .map(|p| p.join("image"))
            .unwrap_or_else(|| self.paths.default_image_dir())
    }

    fn active_pipeline_dir(&self) -> PathBuf {
        self.active_bundle_paths()
            .last()
            .map(|p| p.join("pipeline"))
            .unwrap_or_else(|| {
                self.paths
                    .root
                    .join("resource")
                    .join("base")
                    .join("pipeline")
            })
    }

    fn active_display_short_side(&self) -> Option<u32> {
        self.manifest
            .as_ref()
            .and_then(|m| m.find_controller(&self.config.selected_controller))
            .and_then(|c| c.display_short_side)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
    }

    /// `(display_short_side, display_long_side, display_raw)` of the selected controller.
    fn active_display_scaling(&self) -> (Option<u32>, Option<u32>, bool) {
        let Some(ctrl) = self
            .manifest
            .as_ref()
            .and_then(|m| m.find_controller(&self.config.selected_controller))
        else {
            return (None, None, false);
        };
        (
            ctrl.display_short_side
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0),
            ctrl.display_long_side
                .and_then(|v| u32::try_from(v).ok())
                .filter(|&v| v > 0),
            ctrl.display_raw.unwrap_or(false),
        )
    }

    fn active_resource_label(&self) -> String {
        self.manifest
            .as_ref()
            .and_then(|m| m.find_resource(&self.config.selected_resource))
            .map(|r| r.display_name().to_owned())
            .unwrap_or_else(|| self.config.selected_resource.clone())
    }

    /// `<bundle_root>/model/ocr[<sanitized subdir>]`, rejecting absolute / escaping paths.
    fn ocr_model_dir(&self, subdir: &str) -> PathBuf {
        let base = self.active_bundle_root().join("model").join("ocr");
        let raw = subdir.trim().replace('\\', "/");
        if raw.is_empty() || raw.starts_with('/') || raw.contains(':') {
            return base;
        }
        let mut dir = base.clone();
        for part in raw.split('/') {
            match part {
                "" | "." => {}
                ".." => return base,
                normal => dir.push(normal),
            }
        }
        dir
    }

    fn open_ocr_model_dir(&mut self, subdir: &str) {
        let dir = self.ocr_model_dir(subdir);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.set_toast(
                LogLevel::Warning,
                format!("无法创建 OCR 模型目录 {}：{err}", dir.display()),
            );
            return;
        }
        match paths::open_in_file_manager(&dir) {
            Ok(()) => self.set_toast(
                LogLevel::Info,
                format!("已打开 OCR 模型目录：{}", dir.display()),
            ),
            Err(err) => self.set_toast(LogLevel::Warning, err),
        }
    }

    fn refresh_cropper_assets(&mut self) {
        let bundles = self.active_bundle_paths();
        self.cropper.template_refs = cropper::scan_pipeline_template_refs(&bundles);
        self.cropper.existing_images = cropper::list_existing_images(&self.active_image_root());
        self.ocr_issues = cropper::summarize_bundle_ocr_issues(
            &self.active_bundle_root(),
            &self.active_pipeline_dir(),
        );
    }

    fn apply_inference_backend(&self) {
        self.engine.send(EngineCommand::ApplyInferenceBackend {
            backend: self.config.inference_backend,
            device_id: self.config.inference_device_id,
        });
    }

    /// Drain the background native file picker (non-blocking, called once per frame).
    fn drain_file_picker(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.cropper.file_picker_rx.as_ref() else {
            return;
        };
        let polled = match rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(150));
                None
            }
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("文件选择器线程已退出".to_owned())),
        };
        let Some(result) = polled else {
            return;
        };
        self.cropper.file_picker_rx = None;
        match result {
            Ok(Some(path)) => self.open_local_screenshot(ctx, &path),
            Ok(None) => {}
            Err(err) => self.set_toast(LogLevel::Warning, err),
        }
    }

    fn spawn_file_picker(&mut self, ctx: &egui::Context) {
        if self.cropper.file_picker_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = cropper::pick_image_file_dialog();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.cropper.file_picker_rx = Some(rx);
    }

    fn reload_manifest(&mut self) {
        match InterfaceManifest::load(&self.paths.interface_path()) {
            Ok(m) => {
                self.config.reconcile(&m);
                self.manifest_warnings = m.diagnostics(&self.paths.root);
                self.manifest = Some(m);
                self.manifest_error = None;
                self.mark_dirty();
                self.refresh_cropper_assets();
                if self.flow_ui.workspace.is_some() && !self.flow_ui.is_dirty() {
                    let iface = self.paths.interface_path();
                    let pipe_dir = self.active_pipeline_dir();
                    self.flow_ui.reload(&iface, &pipe_dir);
                }
                self.push_log(LogLevel::Success, "清单", "已重新加载 interface.json");
                self.set_toast(LogLevel::Success, "已重新加载 interface.json");
                if self.runtime_state.is_ready() {
                    self.request_load_resources();
                }
            }
            Err(err) => {
                self.manifest_error = Some(err.clone());
                self.push_log(LogLevel::Error, "清单", err.clone());
                self.set_toast(LogLevel::Error, err);
            }
        }
    }

    fn request_init_runtime(&self) {
        self.engine.send(EngineCommand::InitRuntime {
            custom_path: self.config.custom_runtime_path.clone(),
            save_draw: self.config.debug_save_draw,
            save_on_error: self.config.debug_save_on_error,
        });
    }

    fn request_discover_windows(&self) {
        let win32 = self
            .manifest
            .as_ref()
            .and_then(|m| m.find_controller(&self.config.selected_controller))
            .and_then(|c| c.win32.as_ref());
        self.engine.send(EngineCommand::DiscoverWindows {
            window_regex: win32.and_then(|w| w.window_regex.clone()),
            class_regex: win32.and_then(|w| w.class_regex.clone()),
            title_filter: self.config.window_title_filter.clone(),
        });
    }

    fn request_load_resources(&self) {
        let Some(manifest) = &self.manifest else {
            return;
        };
        let label = manifest
            .find_resource(&self.config.selected_resource)
            .map(|r| r.display_name().to_owned())
            .unwrap_or_else(|| self.config.selected_resource.clone());
        let bundle_paths = self.active_bundle_paths();
        if bundle_paths.is_empty() {
            return;
        }
        self.engine.send(EngineCommand::LoadResources {
            resource_label: label,
            bundle_paths,
        });
    }

    fn request_connect_window(&mut self, hwnd: usize, title: String) {
        let Some(manifest) = &self.manifest else {
            self.set_toast(LogLevel::Error, "尚未加载有效的 interface.json");
            return;
        };
        let Some(ctrl) = manifest.find_controller(&self.config.selected_controller) else {
            self.set_toast(LogLevel::Error, "未找到所选控制器预设");
            return;
        };
        if !ctrl.is_win32() {
            self.set_toast(
                LogLevel::Warning,
                format!("当前控制器类型为 {}，本版本仅支持 Win32", ctrl.kind),
            );
            return;
        }
        let win32 = ctrl.win32.as_ref();
        let screencap = if !self.config.screencap_override.trim().is_empty() {
            self.config.screencap_override.trim().to_owned()
        } else {
            win32
                .and_then(|w| w.screencap.clone())
                .unwrap_or_else(|| "Background".to_owned())
        };
        let mouse = if !self.config.mouse_override.trim().is_empty() {
            self.config.mouse_override.trim().to_owned()
        } else {
            win32
                .and_then(|w| w.mouse.clone())
                .unwrap_or_else(|| "SendMessageWithCursorPos".to_owned())
        };
        let keyboard = if !self.config.keyboard_override.trim().is_empty() {
            self.config.keyboard_override.trim().to_owned()
        } else {
            win32
                .and_then(|w| w.keyboard.clone())
                .unwrap_or_else(|| "SendMessage".to_owned())
        };

        self.selected_hwnd = Some(hwnd);
        self.engine
            .send(EngineCommand::ConnectWin32(ConnectRequest {
                controller_label: ctrl.display_name().to_owned(),
                hwnd,
                window_title: title,
                screencap,
                mouse,
                keyboard,
                display_short_side: ctrl.display_short_side,
                display_long_side: ctrl.display_long_side,
                display_raw: ctrl.display_raw.unwrap_or(false),
            }));
    }

    fn request_start_queue(&mut self) {
        let Some(manifest) = &self.manifest else {
            self.set_toast(LogLevel::Error, "未加载有效的 interface.json");
            return;
        };
        if !self.runtime_state.is_ready() {
            self.set_toast(LogLevel::Warning, "MaaFramework 引擎尚未就绪");
            return;
        }
        if !self.connection_state.is_connected() {
            self.set_toast(LogLevel::Warning, "请先连接游戏窗口");
            return;
        }

        let ctrl_name = self.config.selected_controller.as_str();
        let res_name = self.config.selected_resource.as_str();
        let empty_map = BTreeMap::new();
        let ctrl_opts = self
            .config
            .controller_options
            .get(ctrl_name)
            .unwrap_or(&empty_map);
        let res_opts = self
            .config
            .resource_options
            .get(res_name)
            .unwrap_or(&empty_map);

        let mut queued = Vec::new();
        for task_cfg in &self.config.tasks {
            if !task_cfg.enabled {
                continue;
            }
            let Some(spec) = manifest.find_task(&task_cfg.name) else {
                continue;
            };
            if !spec.applies_to(ctrl_name, res_name) {
                continue;
            }
            let override_val = match manifest.compose_pipeline_override(
                ctrl_name,
                res_name,
                &task_cfg.name,
                &self.config.global_options,
                ctrl_opts,
                res_opts,
                &task_cfg.options,
            ) {
                Ok(val) => val,
                Err(err) => {
                    let msg = format!("任务「{}」参数校验失败：{err}", spec.display_name());
                    self.push_log(LogLevel::Error, "队列", msg.clone());
                    self.set_toast(LogLevel::Error, msg);
                    return;
                }
            };
            let override_json =
                serde_json::to_string(&override_val).unwrap_or_else(|_| "{}".to_owned());
            queued.push(QueuedTask {
                name: spec.name.clone(),
                label: spec.display_name().to_owned(),
                entry: spec.entry.clone(),
                repeat: task_cfg.repeat.clamp(1, 9999),
                pipeline_override_json: override_json,
            });
        }

        if queued.is_empty() {
            self.set_toast(LogLevel::Warning, "请至少勾选一个适用任务");
            return;
        }

        let resource_label = manifest
            .find_resource(res_name)
            .map(|r| r.display_name().to_owned())
            .unwrap_or_else(|| res_name.to_owned());
        if self.run_state.is_busy() {
            return;
        }
        let bundle_paths = self.active_bundle_paths();
        self.last_run = None;
        self.run_state = RunState::Running {
            task_index: 1,
            task_total: queued.len(),
            task_label: queued[0].label.clone(),
            run_index: 1,
            run_total: queued[0].repeat.max(1),
            current_node: "正在启动…".to_owned(),
        };
        self.engine
            .start_queue(queued, resource_label, bundle_paths);
    }

    fn request_stop_queue(&mut self, reason: &str) {
        if !self.run_state.is_busy() || matches!(self.run_state, RunState::Stopping) {
            return;
        }
        self.run_state = RunState::Stopping;
        self.engine.request_stop();
        self.push_log(LogLevel::Warning, "执行", reason.to_owned());
        self.set_toast(LogLevel::Warning, reason);
    }

    fn ensure_flow_workspace_loaded(&mut self) {
        if self.flow_ui.workspace.is_none() && self.flow_ui.load_error.is_none() {
            let iface = self.paths.interface_path();
            let pipe_dir = self.active_pipeline_dir();
            self.flow_ui.reload(&iface, &pipe_dir);
        }
    }

    fn save_flow_workspace_and_reload(&mut self) -> bool {
        let iface = self.paths.interface_path();
        let pipe_dir = self.active_pipeline_dir();
        let Some(ws) = self.flow_ui.workspace.as_mut() else {
            self.set_toast(LogLevel::Warning, "流程工作区尚未载入");
            return false;
        };
        match ws.save(&iface, &pipe_dir) {
            Ok(report) => {
                let mut parts = Vec::new();
                if report.saved_interface {
                    parts.push("interface.json".to_owned());
                }
                if !report.saved_files.is_empty() {
                    parts.push(format!("{} 个流程文件", report.saved_files.len()));
                }
                if !report.removed_files.is_empty() {
                    parts.push(format!("清理 {} 个空文件", report.removed_files.len()));
                }
                let summary = if parts.is_empty() {
                    "流程已是最新状态".to_owned()
                } else {
                    format!("已保存：{}", parts.join(" · "))
                };
                self.reload_manifest();
                self.refresh_cropper_assets();
                self.push_log(LogLevel::Success, "流程", summary.clone());
                self.set_toast(LogLevel::Success, summary);
                true
            }
            Err(err) => {
                self.push_log(LogLevel::Error, "流程", err.clone());
                self.set_toast(LogLevel::Error, err);
                false
            }
        }
    }

    fn request_run_single_task(&mut self, task_name: &str, label: &str, entry: &str) {
        if self.flow_ui.is_dirty() && !self.save_flow_workspace_and_reload() {
            return;
        }
        let Some(manifest) = &self.manifest else {
            self.set_toast(LogLevel::Error, "未加载有效的 interface.json");
            return;
        };
        if !self.runtime_state.is_ready() {
            self.set_toast(LogLevel::Warning, "MaaFramework 引擎尚未就绪");
            return;
        }
        if !self.connection_state.is_connected() {
            self.set_toast(LogLevel::Warning, "请先在「运行」页连接游戏窗口");
            return;
        }
        if self.run_state.is_busy() {
            self.set_toast(LogLevel::Warning, "当前有任务正在执行中");
            return;
        }

        let ctrl_name = self.config.selected_controller.as_str();
        let res_name = self.config.selected_resource.as_str();
        let empty_map = BTreeMap::new();
        let ctrl_opts = self
            .config
            .controller_options
            .get(ctrl_name)
            .unwrap_or(&empty_map);
        let res_opts = self
            .config
            .resource_options
            .get(res_name)
            .unwrap_or(&empty_map);

        let override_json = if manifest.find_task(task_name).is_some() {
            let task_opts = self
                .config
                .tasks
                .iter()
                .find(|t| t.name == task_name)
                .map(|t| &t.options)
                .unwrap_or(&empty_map);
            match manifest.compose_pipeline_override(
                ctrl_name,
                res_name,
                task_name,
                &self.config.global_options,
                ctrl_opts,
                res_opts,
                task_opts,
            ) {
                Ok(val) => serde_json::to_string(&val).unwrap_or_else(|_| "{}".to_owned()),
                Err(err) => {
                    let msg = format!("任务「{label}」参数校验失败：{err}");
                    self.push_log(LogLevel::Error, "流程", msg.clone());
                    self.set_toast(LogLevel::Error, msg);
                    return;
                }
            }
        } else {
            "{}".to_owned()
        };

        let resource_label = manifest
            .find_resource(res_name)
            .map(|r| r.display_name().to_owned())
            .unwrap_or_else(|| res_name.to_owned());
        let bundle_paths = self.active_bundle_paths();
        let queued = vec![QueuedTask {
            name: task_name.to_owned(),
            label: label.to_owned(),
            entry: entry.to_owned(),
            repeat: 1,
            pipeline_override_json: override_json,
        }];
        self.last_run = None;
        self.run_state = RunState::Running {
            task_index: 1,
            task_total: 1,
            task_label: label.to_owned(),
            run_index: 1,
            run_total: 1,
            current_node: "正在启动试运行…".to_owned(),
        };
        self.engine
            .start_queue(queued, resource_label, bundle_paths);
        self.active_tab = AppTab::Run;
        self.set_toast(LogLevel::Info, format!("已开始试运行「{label}」"));
    }

    fn handle_flow_actions(&mut self, actions: Vec<FlowUiAction>) {
        for action in actions {
            match action {
                FlowUiAction::SaveAndReload => {
                    self.save_flow_workspace_and_reload();
                }
                FlowUiAction::ReloadFromDisk => {
                    let iface = self.paths.interface_path();
                    let pipe_dir = self.active_pipeline_dir();
                    self.flow_ui.reload(&iface, &pipe_dir);
                    self.set_toast(LogLevel::Info, "已从磁盘重新加载流程文件");
                }
                FlowUiAction::TryRunTask {
                    task_name,
                    label,
                    entry,
                } => {
                    self.request_run_single_task(&task_name, &label, &entry);
                }
                FlowUiAction::JumpToCropper {
                    node_name,
                    step_label,
                    suggested_rel_path,
                    threshold,
                } => {
                    self.cropper.node_name = node_name.clone();
                    self.cropper.target_rel_path = suggested_rel_path;
                    self.cropper.threshold = threshold.clamp(0.50, 0.98);
                    self.cropper.last_saved_info = None;
                    self.cropper.tool_mode = CropperToolMode::Crop;
                    self.cropper.reset_mask_editor();
                    self.cropper.last_reco_test = None;
                    self.cropper.last_reco_draw_tex = None;
                    self.cropper.return_target = Some(CropperReturnTarget {
                        node_name,
                        step_label: step_label.clone(),
                    });
                    self.refresh_cropper_assets();
                    self.active_tab = AppTab::Cropper;
                    if self.connection_state.is_connected()
                        && !self.run_state.is_busy()
                        && self.cropper.frame.is_none()
                    {
                        self.engine.send(EngineCommand::Screencap);
                    }
                    self.set_toast(
                        LogLevel::Info,
                        format!("框选目标后点击「保存并写回流程」即可绑定到「{step_label}」"),
                    );
                }
                FlowUiAction::JumpToCropperColor {
                    node_name,
                    step_label,
                    method,
                    lower,
                    upper,
                } => {
                    self.cropper.tool_mode = CropperToolMode::ColorPicker;
                    self.cropper.color_method = ColorSpaceMethod::from_cv_code(method);
                    self.cropper.color_tolerance = self.cropper.color_method.default_tolerance();
                    self.cropper.color_lower = lower;
                    self.cropper.color_upper = upper;
                    self.cropper.normalize_color_channels();
                    self.cropper.mark_color_overlay_dirty();
                    self.cropper.last_reco_test = None;
                    self.cropper.last_reco_draw_tex = None;
                    self.cropper.node_name = node_name.clone();
                    self.cropper.return_target = Some(CropperReturnTarget {
                        node_name,
                        step_label: step_label.clone(),
                    });
                    self.refresh_cropper_assets();
                    self.active_tab = AppTab::Cropper;
                    if self.connection_state.is_connected()
                        && !self.run_state.is_busy()
                        && self.cropper.frame.is_none()
                    {
                        self.engine.send(EngineCommand::Screencap);
                    }
                    self.set_toast(
                        LogLevel::Info,
                        format!("取色后点击「写回流程 (ColorMatch)」即可绑定到「{step_label}」"),
                    );
                }
                FlowUiAction::TestNodeRecognition {
                    node_name,
                    label,
                    reco_type,
                    reco_param_json,
                    use_live_screencap,
                    request_draw,
                } => {
                    if !self.runtime_state.is_ready() {
                        self.set_toast(LogLevel::Warning, "MaaFramework 引擎尚未就绪");
                        continue;
                    }
                    if self.run_state.is_busy() {
                        self.set_toast(LogLevel::Warning, "当前有任务正在执行，暂时无法单步测试");
                        continue;
                    }
                    if use_live_screencap {
                        if !self.connection_state.is_connected() {
                            self.set_toast(LogLevel::Warning, "实时截屏识别需要先连接游戏窗口");
                            continue;
                        }
                    } else if self.cropper.frame.is_none() {
                        self.set_toast(LogLevel::Warning, "请先在「取图」页载入或截取一张画面");
                        continue;
                    }
                    let request_id = self.next_test_request_id;
                    self.next_test_request_id = self.next_test_request_id.saturating_add(1);
                    self.flow_ui
                        .pending_reco_test_nodes
                        .insert(node_name.clone());
                    let (short_side, long_side, display_raw) = self.active_display_scaling();
                    self.engine
                        .send(EngineCommand::TestRecognition(RecognitionTestRequest {
                            request_id,
                            target: RecognitionTestTarget::FlowNode {
                                node_name: node_name.clone(),
                            },
                            label,
                            reco_type,
                            reco_param_json,
                            frame: if use_live_screencap {
                                None
                            } else {
                                self.cropper.frame.clone()
                            },
                            use_live_screencap,
                            display_short_side: short_side,
                            display_long_side: long_side,
                            display_raw,
                            resource_label: self.active_resource_label(),
                            bundle_paths: self.active_bundle_paths(),
                            override_images: Vec::new(),
                            request_draw,
                        }));
                }
                FlowUiAction::TestNodeAction {
                    node_name,
                    label,
                    action_type,
                    action_param_json,
                    box_rect,
                    reco_detail_json,
                } => {
                    if !self.runtime_state.is_ready() {
                        self.set_toast(LogLevel::Warning, "MaaFramework 引擎尚未就绪");
                        continue;
                    }
                    if !self.connection_state.is_connected() {
                        self.set_toast(LogLevel::Warning, "动作测试需要先连接游戏窗口");
                        continue;
                    }
                    if self.run_state.is_busy() {
                        self.set_toast(LogLevel::Warning, "当前有任务正在执行，暂时无法单步测试");
                        continue;
                    }
                    let request_id = self.next_test_request_id;
                    self.next_test_request_id = self.next_test_request_id.saturating_add(1);
                    self.flow_ui
                        .pending_action_test_nodes
                        .insert(node_name.clone());
                    self.engine
                        .send(EngineCommand::TestAction(ActionTestRequest {
                            request_id,
                            node_name,
                            label,
                            action_type,
                            action_param_json,
                            box_rect,
                            reco_detail_json,
                            resource_label: self.active_resource_label(),
                            bundle_paths: self.active_bundle_paths(),
                        }));
                }
                FlowUiAction::OpenPipelineDir => {
                    let pipe_dir = self.active_pipeline_dir();
                    if let Err(err) = paths::open_in_file_manager(&pipe_dir) {
                        self.set_toast(LogLevel::Warning, err);
                    }
                }
                FlowUiAction::OpenOcrModelDir { subdir } => {
                    self.open_ocr_model_dir(&subdir);
                }
                FlowUiAction::Toast(level, msg) => {
                    self.set_toast(level, msg);
                }
            }
        }
    }

    fn refresh_debug_images(&mut self) {
        self.debug_images = cropper::list_debug_images(&self.paths.debug_dir(), 12);
    }

    fn set_cropper_frame(&mut self, ctx: &egui::Context, frame: CapturedFrame, source: String) {
        let size = [frame.width as usize, frame.height as usize];
        let color_image = egui::ColorImage::from_rgba_unmultiplied(size, &frame.rgba);
        let tex = ctx.load_texture("cropper-frame", color_image, egui::TextureOptions::LINEAR);
        self.cropper.source_label = source;
        self.cropper.frame = Some(frame);
        self.cropper.texture = Some(tex);
        self.cropper.selection = None;
        self.cropper.drag_anchor = None;
        self.cropper.canvas_zoom = 1.0;
        self.cropper.canvas_pan = Vec2::ZERO;
        self.cropper.reset_mask_editor();
        self.cropper.mark_color_overlay_dirty();
        self.cropper.color_drag_anchor = None;
        self.cropper.last_reco_test = None;
        self.cropper.last_reco_draw_tex = None;
        self.cropper.pending_reco_test = false;
    }

    fn open_local_screenshot(&mut self, ctx: &egui::Context, path: &Path) {
        match cropper::load_image_file(path) {
            Ok((width, height, rgba)) => {
                self.cropper.local_path_input = path.display().to_string();
                self.set_cropper_frame(
                    ctx,
                    CapturedFrame {
                        width,
                        height,
                        rgba,
                    },
                    format!("本地图片 · {} ({width}×{height})", path.display()),
                );
                self.push_log(
                    LogLevel::Success,
                    "取图",
                    format!("已载入截图 {} ({width}×{height})", path.display()),
                );
                self.set_toast(LogLevel::Success, format!("已载入 {width}×{height} 截图"));
            }
            Err(err) => {
                self.push_log(LogLevel::Error, "取图", err.clone());
                self.set_toast(LogLevel::Error, err);
            }
        }
    }

    fn process_engine_events(&mut self, ctx: &egui::Context) {
        for evt in self.engine.drain_events() {
            match evt {
                EngineEvent::RuntimeChanged(state) => {
                    let was_ready = self.runtime_state.is_ready();
                    self.runtime_state = state;
                    let is_ready = self.runtime_state.is_ready();
                    if is_ready && (!was_ready || self.pending_auto_load_resource) {
                        // Always re-apply the saved execution provider before (re)loading resources.
                        self.apply_inference_backend();
                    }
                    if is_ready && self.pending_auto_load_resource {
                        self.pending_auto_load_resource = false;
                        self.request_load_resources();
                        self.request_discover_windows();
                    }
                }
                EngineEvent::WindowsDiscovered(list) => {
                    let keep_prev = self
                        .selected_hwnd
                        .is_some_and(|h| list.iter().any(|w| w.hwnd == h));
                    if !keep_prev {
                        self.selected_hwnd = list
                            .iter()
                            .find(|w| w.matched)
                            .or_else(|| list.first())
                            .map(|w| w.hwnd);
                    }
                    self.windows = list;
                }
                EngineEvent::ConnectionChanged(state) => {
                    self.connection_state = state;
                }
                EngineEvent::ResourcesLoaded { label, nodes } => {
                    self.loaded_resource_label = Some(label);
                    self.loaded_nodes = nodes.into_iter().collect();
                    self.refresh_cropper_assets();
                }
                EngineEvent::ResourcesError(err) => {
                    self.set_toast(LogLevel::Error, err);
                }
                EngineEvent::FrameCaptured(frame) => {
                    let dims = format!("{}×{}", frame.width, frame.height);
                    self.set_cropper_frame(ctx, frame, format!("实时窗口截图 ({dims})"));
                    if self.pending_jump_to_cropper {
                        self.pending_jump_to_cropper = false;
                        self.active_tab = AppTab::Cropper;
                    }
                    self.set_toast(LogLevel::Success, format!("已截取画面 ({dims})"));
                }
                EngineEvent::ScreencapFailed(err) => {
                    self.pending_jump_to_cropper = false;
                    self.set_toast(LogLevel::Error, err);
                }
                EngineEvent::RunStateChanged(state) => {
                    self.run_state = state;
                }
                EngineEvent::CurrentNodeChanged(node) => {
                    if let RunState::Running { current_node, .. } = &mut self.run_state {
                        *current_node = node;
                    }
                }
                EngineEvent::QueueFinished {
                    outcome,
                    completed: _,
                    total: _,
                    summary,
                } => {
                    let level = match outcome {
                        QueueOutcome::Succeeded => LogLevel::Success,
                        QueueOutcome::Cancelled => LogLevel::Warning,
                        QueueOutcome::Failed => LogLevel::Error,
                    };
                    self.set_toast(level, summary.clone());
                    self.last_run = Some(LastRunSummary { outcome, summary });
                    self.refresh_debug_images();
                }
                EngineEvent::RecognitionTested(res) => {
                    self.handle_recognition_tested(ctx, res);
                }
                EngineEvent::ActionTested(res) => {
                    self.handle_action_tested(res);
                }
                EngineEvent::Log(entry) => {
                    self.logs.push(entry);
                    if self.logs.len() > MAX_LOG_ENTRIES {
                        let drain = self.logs.len() - MAX_LOG_ENTRIES;
                        self.logs.drain(0..drain);
                    }
                }
            }
        }
    }

    fn handle_recognition_tested(&mut self, ctx: &egui::Context, mut res: RecognitionTestResult) {
        if let Some(frame) = res.captured_frame.take()
            && (self.cropper.frame.is_none() || self.active_tab != AppTab::Cropper)
        {
            let dims = format!("{}×{}", frame.width, frame.height);
            self.set_cropper_frame(ctx, frame, format!("单步测试实时截图 ({dims})"));
        }
        let draw_tex = res
            .draw_png
            .as_deref()
            .and_then(|png| decode_draw_texture(ctx, "maa5771-reco-draw", png));
        let (level, summary) = recognition_test_summary(&res);
        match res.target.clone() {
            RecognitionTestTarget::CropperPreview => {
                self.cropper.pending_reco_test = false;
                self.cropper.last_reco_draw_tex = draw_tex;
                self.set_toast(level, summary.clone());
                self.push_log(level, "识别测试", summary);
                self.cropper.last_reco_test = Some(res);
            }
            RecognitionTestTarget::FlowNode { node_name } => {
                self.flow_ui.pending_reco_test_nodes.remove(&node_name);
                match draw_tex {
                    Some(tex) => {
                        self.flow_ui
                            .reco_test_textures
                            .insert(node_name.clone(), tex);
                    }
                    None => {
                        self.flow_ui.reco_test_textures.remove(&node_name);
                    }
                }
                self.set_toast(level, summary.clone());
                self.push_log(level, "识别测试", summary);
                self.flow_ui.reco_test_results.insert(node_name, res);
            }
        }
    }

    fn handle_action_tested(&mut self, res: ActionTestResult) {
        self.flow_ui
            .pending_action_test_nodes
            .remove(&res.node_name);
        let level = if res.success {
            LogLevel::Success
        } else {
            LogLevel::Error
        };
        self.set_toast(level, res.message.clone());
        self.push_log(level, "动作测试", res.message.clone());
        self.flow_ui
            .action_test_results
            .insert(res.node_name.clone(), res);
    }

    fn hero_mood(&self) -> (MascotId, &'static str, String, Color32) {
        if let RuntimeState::Missing { .. } = &self.runtime_state {
            return (
                MascotId::BrownDunno,
                "未检测到 MaaFramework 运行时",
                "请将官方 MAA 动态库放入 runtime/ 目录，或在「设置」中指定路径。".to_owned(),
                theme::orange(),
            );
        }
        if let RuntimeState::LoadFailed { .. } = &self.runtime_state {
            return (
                MascotId::KekesiCry,
                "引擎动态库加载失败",
                "请检查架构匹配（x86_64）与依赖 DLL 是否完整，详情见下方提示或日志页。".to_owned(),
                theme::red(),
            );
        }
        match &self.run_state {
            RunState::Running {
                task_index,
                task_total,
                task_label,
                run_index,
                run_total,
                current_node,
            } => {
                let node_part = if current_node.is_empty() {
                    String::new()
                } else {
                    format!(" · 节点 {current_node}")
                };
                return (
                    MascotId::WincorRun,
                    "正在执行 MAA 任务队列",
                    format!(
                        "[{task_index}/{task_total}] {task_label}（第 {run_index}/{run_total} 轮）{node_part}"
                    ),
                    theme::blue(),
                );
            }
            RunState::Stopping => {
                return (
                    MascotId::HiloVanish,
                    "正在安全停止…",
                    "已向 MaaTasker 发送中断信号，等待当前识别/动作收尾。".to_owned(),
                    theme::orange(),
                );
            }
            RunState::Idle => {}
        }

        if let Some(last) = &self.last_run {
            return match last.outcome {
                QueueOutcome::Succeeded => (
                    MascotId::DexterCheers,
                    "本轮行动圆满完成",
                    last.summary.clone(),
                    theme::green(),
                ),
                QueueOutcome::Cancelled => (
                    MascotId::TuruSleep,
                    "任务已按指令中止",
                    last.summary.clone(),
                    theme::orange(),
                ),
                QueueOutcome::Failed => (
                    MascotId::KekesiGrudge,
                    "执行遇到异常中止",
                    format!("{} — 可前往「日志」或 debug/ 查看截图。", last.summary),
                    theme::red(),
                ),
            };
        }

        match &self.connection_state {
            ConnectionState::Connected { label, resolution } => {
                let res_text = resolution
                    .map(|(w, h)| format!(" · {w}×{h}"))
                    .unwrap_or_default();
                (
                    MascotId::ErikaOk,
                    "终端已就绪，随时出击",
                    format!(
                        "已连接 {label}{res_text} · 已载入 {} 个节点",
                        self.loaded_nodes.len()
                    ),
                    theme::green(),
                )
            }
            ConnectionState::Connecting => (
                MascotId::WandaWork,
                "正在连接目标窗口…",
                "MaaFramework Win32 控制器握手中，请稍候。".to_owned(),
                theme::blue(),
            ),
            ConnectionState::Disconnected => (
                MascotId::RamonaPoint,
                "准备执行视觉流程",
                "扫描并连接《忘却前夜》窗口，勾选任务即可启动。按 F9 可随时急停。".to_owned(),
                theme::gold(),
            ),
        }
    }

    fn count_missing_templates(&self) -> usize {
        self.cropper
            .template_refs
            .iter()
            .filter(|r| !r.exists)
            .count()
    }

    fn enabled_task_count(&self) -> usize {
        let Some(manifest) = &self.manifest else {
            return 0;
        };
        self.config
            .tasks
            .iter()
            .filter(|t| {
                t.enabled
                    && manifest.find_task(&t.name).is_some_and(|spec| {
                        spec.applies_to(
                            &self.config.selected_controller,
                            &self.config.selected_resource,
                        )
                    })
            })
            .count()
    }

    /// Renders one complete frame; shared by `eframe::App::ui` and headless smoke tests.
    pub fn render(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        if ctx.input(|i| i.viewport().close_requested()) {
            self.flush_config_if_dirty(true);
            if self.run_state.is_busy() {
                self.engine.request_stop();
            }
        }

        // Persist non-maximized window dimensions when user resizes the window.
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if !maximized {
            let size = ctx.content_rect().size();
            if size.x >= UiSettings::MIN_WINDOW_SIZE[0]
                && size.y >= UiSettings::MIN_WINDOW_SIZE[1]
                && size.x.is_finite()
                && size.y.is_finite()
            {
                let target = [size.x.round(), size.y.round()];
                let prev = self.config.ui.resolved_window_size();
                if (target[0] - prev[0]).abs() > 2.0 || (target[1] - prev[1]).abs() > 2.0 {
                    self.config.ui.window_size = Some(target);
                    self.mark_dirty();
                }
            }
        }

        // Global emergency stop hotkey (F9) & window rescan shortcut (F5).
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F9))
            && self.run_state.is_busy()
        {
            self.request_stop_queue("已触发 F9 紧急停止");
        }
        if self.active_tab == AppTab::Run
            && self.runtime_state.is_ready()
            && !self.run_state.is_busy()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5))
        {
            self.request_discover_windows();
        }
        if self.active_tab == AppTab::Flow
            && !self.run_state.is_busy()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.save_flow_workspace_and_reload();
        }

        // Drag-and-drop PNG/JPG screenshots directly into the Cropper tab.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if let Some(path) = dropped.first()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
        {
            self.active_tab = AppTab::Cropper;
            self.open_local_screenshot(&ctx, path);
        }

        egui::Panel::top("maa5771-top-bar")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::surface())
                    .stroke(Stroke::new(1.0, theme::gold().gamma_multiply(0.28)))
                    .inner_margin(egui::Margin::symmetric(20, 12)),
            )
            .show(ui, |ui| self.render_top_bar(ui));

        egui::Panel::bottom("maa5771-nav")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::surface())
                    .stroke(Stroke::new(1.0, theme::separator()))
                    .inner_margin(egui::Margin::symmetric(16, 8)),
            )
            .show(ui, |ui| self.render_bottom_nav(ui));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::background())
                    .inner_margin(egui::Margin::symmetric(14, 12)),
            )
            .show(ui, |ui| {
                let panel = ui.max_rect();
                theme::paint_background(ui.painter(), panel);

                let band = art::portrait_band(
                    panel,
                    self.config.ui.portrait_left,
                    self.config.ui.show_portrait,
                );
                if band.width() > 0.0
                    && let Some(texture) = self.background_art.texture(&ctx, self.portrait_index)
                {
                    art::paint_portrait(
                        ui.painter(),
                        texture,
                        self.config.ui.portrait_left,
                        self.config.ui.portrait_strength.alpha(),
                        band,
                    );
                }

                let mut content = panel;
                if band.width() > 0.0 {
                    if self.config.ui.portrait_left {
                        content.min.x = band.max.x + 8.0;
                    } else {
                        content.max.x = band.min.x - 8.0;
                    }
                }

                let active_tab = self.active_tab;
                ui.scope_builder(egui::UiBuilder::new().max_rect(content), |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt(("maa5771-page", active_tab.label()))
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        )
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            match active_tab {
                                AppTab::Run => self.render_run_page(ui),
                                AppTab::Flow => self.render_flow_page(ui),
                                AppTab::Cropper => self.render_cropper_page(ui),
                                AppTab::Logs => self.render_logs_page(ui),
                                AppTab::Settings => self.render_settings_page(ui),
                            }
                            ui.add_space(16.0);
                        });
                });
            });

        self.render_toast(&ctx);
        if !self.config.ui.native_titlebar {
            render_resize_handles(&ctx);
        }

        if !self.rendered_first_frame {
            self.rendered_first_frame = true;
            if self.pending_deferred_init {
                ctx.request_repaint();
            }
        }
    }

    fn render_top_bar(&mut self, ui: &mut egui::Ui) {
        let is_maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let native_bar = self.config.ui.native_titlebar;
        ui.horizontal(|ui| {
            let right_reserve = if native_bar { 240.0 } else { 360.0 };
            let drag_width = (ui.available_width() - right_reserve)
                .max(220.0)
                .min(ui.available_width());
            let sense = if native_bar {
                Sense::hover()
            } else {
                Sense::click_and_drag()
            };
            let (drag_rect, drag) = ui.allocate_exact_size(Vec2::new(drag_width, 40.0), sense);

            ui.painter().image(
                self.mascots.get(ui.ctx(), MascotId::KeeperHi).id(),
                egui::Rect::from_center_size(
                    drag_rect.left_center() + Vec2::new(19.0, 0.0),
                    Vec2::splat(34.0),
                ),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
            ui.painter().text(
                drag_rect.left_top() + Vec2::new(42.0, 0.0),
                egui::Align2::LEFT_TOP,
                "Make 5771 Great Again",
                egui::FontId::proportional(20.0),
                theme::label(),
            );
            ui.painter().text(
                drag_rect.left_bottom() + Vec2::new(42.0, -1.0),
                egui::Align2::LEFT_BOTTOM,
                "Mythag University · Keeper's Terminal · MAA v6",
                egui::FontId::proportional(11.0),
                theme::tertiary_label(),
            );

            if !native_bar {
                if drag.hovered() {
                    ui.ctx().set_cursor_icon(if drag.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !native_bar {
                    if window_control_button(ui, WindowControl::Close).clicked() {
                        self.flush_config_if_dirty(true);
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    let max_kind = if is_maximized {
                        WindowControl::Restore
                    } else {
                        WindowControl::Maximize
                    };
                    if window_control_button(ui, max_kind).clicked() {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                    }
                    if window_control_button(ui, WindowControl::Minimize).clicked() {
                        ui.ctx()
                            .send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }

                    ui.add_space(8.0);
                }

                // Connection status pill.
                let (conn_text, conn_color) = match &self.connection_state {
                    ConnectionState::Connected { .. } => ("已连接", theme::green()),
                    ConnectionState::Connecting => ("连接中", theme::blue()),
                    ConnectionState::Disconnected => ("未连接", theme::tertiary_label()),
                };
                status_pill(ui, conn_text, conn_color);

                // Runtime status pill.
                let (rt_text, rt_color) = match &self.runtime_state {
                    RuntimeState::Ready { version, .. } => {
                        (format!("MAA {version}"), theme::gold())
                    }
                    RuntimeState::Missing { .. } => ("缺少引擎".to_owned(), theme::orange()),
                    RuntimeState::LoadFailed { .. } => ("引擎异常".to_owned(), theme::red()),
                    RuntimeState::NotChecked => ("待检测".to_owned(), theme::tertiary_label()),
                };
                status_pill(ui, &rt_text, rt_color);
            });
        });
    }

    fn render_bottom_nav(&mut self, ui: &mut egui::Ui) {
        let missing_tpl = self.count_missing_templates();
        let tab_width = (ui.available_width() / AppTab::ALL.len() as f32).clamp(96.0, 220.0);
        ui.horizontal_centered(|ui| {
            let total_w = tab_width * AppTab::ALL.len() as f32;
            let side_pad = ((ui.available_width() - total_w) * 0.5).max(0.0);
            if side_pad > 0.0 {
                ui.add_space(side_pad);
            }
            for tab in AppTab::ALL {
                let selected = self.active_tab == tab;
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(tab_width, 50.0), Sense::click());
                let color = if selected {
                    theme::blue()
                } else {
                    theme::secondary_label()
                };
                let progress = ui.ctx().animate_bool_with_time(
                    egui::Id::new(("maa5771-nav", tab.label())),
                    selected,
                    0.12,
                );
                if progress > 0.0 {
                    let inner = rect.shrink2(Vec2::new(4.0, 3.0));
                    ui.painter().rect_filled(
                        inner.expand(2.0),
                        16.0,
                        theme::blue().gamma_multiply(0.06 * progress),
                    );
                    ui.painter().rect_filled(
                        inner,
                        14.0,
                        theme::blue().gamma_multiply(0.12 * progress),
                    );
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(
                            inner.left_top() + Vec2::new(14.0, 0.0),
                            Vec2::new((inner.width() - 28.0).max(8.0), 2.0),
                        ),
                        1.0,
                        theme::gold().gamma_multiply(progress),
                    );
                } else if response.hovered() {
                    ui.painter().rect_filled(
                        rect.shrink2(Vec2::new(4.0, 3.0)),
                        12.0,
                        theme::surface_muted(),
                    );
                }

                nav_icon(
                    ui.painter(),
                    tab,
                    rect.center_top() + Vec2::new(0.0, 16.0),
                    color,
                );
                let label_text = if tab == AppTab::Cropper && missing_tpl > 0 {
                    format!("{} ({missing_tpl})", tab.label())
                } else if tab == AppTab::Flow && self.flow_ui.is_dirty() {
                    format!("{}*", tab.label())
                } else {
                    tab.label().to_owned()
                };
                ui.painter().text(
                    rect.center_bottom() - Vec2::new(0.0, 9.0),
                    egui::Align2::CENTER_CENTER,
                    label_text,
                    egui::FontId::proportional(11.0),
                    color,
                );

                if response.clicked() {
                    self.active_tab = tab;
                    match tab {
                        AppTab::Flow => self.ensure_flow_workspace_loaded(),
                        AppTab::Cropper => self.refresh_cropper_assets(),
                        AppTab::Logs => self.refresh_debug_images(),
                        AppTab::Run | AppTab::Settings => {}
                    }
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // Tab 1: Run
    // -----------------------------------------------------------------------

    fn render_run_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        self.render_run_hero(ui);
        ui.add_space(12.0);

        if let Some(err) = self.manifest_error.clone() {
            self.render_manifest_error_card(ui, &err);
            ui.add_space(12.0);
        }

        if matches!(
            self.runtime_state,
            RuntimeState::Missing { .. } | RuntimeState::LoadFailed { .. }
        ) {
            self.render_runtime_missing_card(ui);
            ui.add_space(12.0);
        }

        self.render_connection_card(ui);
        ui.add_space(12.0);
        self.render_action_bar_card(ui);
        ui.add_space(12.0);
        if !self.ocr_issues.is_empty() {
            self.render_ocr_issue_card(ui);
            ui.add_space(12.0);
        }
        self.render_task_queue_card(ui);
    }

    /// File-level PPOCR warning banner shown above the task queue.
    fn render_ocr_issue_card(&mut self, ui: &mut egui::Ui) {
        let issues = self.ocr_issues.clone();
        let mut open_dir: Option<String> = None;
        let mut rescan = false;

        egui::Frame::new()
            .fill(theme::orange().gamma_multiply(0.08))
            .stroke(Stroke::new(1.2, theme::orange().gamma_multiply(0.55)))
            .corner_radius(16.0)
            .inner_margin(egui::Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    status_pill(ui, "OCR 模型缺失", theme::orange());
                    ui.label(
                        RichText::new("部分含 OCR 识别的节点缺少 PPOCR 模型文件，运行时会识别失败")
                            .size(13.0)
                            .strong(),
                    );
                });
                ui.add_space(6.0);
                for issue in &issues {
                    ui.horizontal_wrapped(|ui| {
                        status_pill(ui, issue.health.badge_label(), theme::orange());
                        ui.label(
                            RichText::new(issue.summary_zh())
                                .size(11.5)
                                .color(theme::secondary_label()),
                        );
                    });
                    ui.add_space(2.0);
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(theme::secondary_button("打开 OCR 模型目录")).clicked() {
                        open_dir = Some(
                            issues
                                .first()
                                .map(|i| i.model_subdir.clone())
                                .unwrap_or_default(),
                        );
                    }
                    if ui.add(theme::secondary_button("重新检测")).clicked() {
                        rescan = true;
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "提示：MaaFramework v6 PPOCR 需要 det.onnx + rec.onnx + keys.txt；若节点全部为 only_rec: true，则只需 rec.onnx + keys.txt。",
                    )
                    .size(11.0)
                    .color(theme::tertiary_label()),
                );
            });

        if let Some(subdir) = open_dir {
            self.open_ocr_model_dir(&subdir);
        }
        if rescan {
            self.refresh_cropper_assets();
            self.set_toast(LogLevel::Info, "已重新检测 OCR 模型完整性");
        }
    }

    fn render_run_hero(&self, ui: &mut egui::Ui) {
        let (mascot_id, heading, subtitle, accent) = self.hero_mood();
        let mascot = self.mascots.get(ui.ctx(), mascot_id);
        let title_kicker = self
            .manifest
            .as_ref()
            .map(|m| m.display_title())
            .unwrap_or("守密人行动终端");

        egui::Frame::new()
            .fill(theme::glass_muted())
            .stroke(Stroke::new(1.0, accent.gamma_multiply(0.55)))
            .corner_radius(20.0)
            .shadow(theme::card_shadow())
            .inner_margin(egui::Margin::symmetric(24, 14))
            .show(ui, |ui| {
                ui.set_min_height(102.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(title_kicker)
                                .size(12.0)
                                .color(accent)
                                .strong(),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(heading)
                                .size(24.0)
                                .strong()
                                .color(theme::label()),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(subtitle)
                                .size(12.5)
                                .color(theme::secondary_label()),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Image::new(mascot).fit_to_exact_size(Vec2::splat(96.0)));
                    });
                });
            });
    }

    fn render_manifest_error_card(&mut self, ui: &mut egui::Ui, err: &str) {
        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Image::new(self.mascots.get(ui.ctx(), MascotId::KekesiCry))
                        .fit_to_exact_size(Vec2::splat(52.0)),
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("interface.json 加载失败")
                            .size(15.0)
                            .strong()
                            .color(theme::red()),
                    );
                    ui.label(
                        RichText::new(err)
                            .size(12.0)
                            .color(theme::secondary_label()),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.add(theme::secondary_button("重新加载清单")).clicked() {
                            self.reload_manifest();
                        }
                        if ui.add(theme::secondary_button("打开项目目录")).clicked()
                            && let Err(e) = paths::open_in_file_manager(&self.paths.root)
                        {
                            self.set_toast(LogLevel::Warning, e);
                        }
                    });
                });
            });
        });
    }

    fn render_runtime_missing_card(&mut self, ui: &mut egui::Ui) {
        let state = self.runtime_state.clone();
        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                let sticker = self.mascots.get(
                    ui.ctx(),
                    if matches!(state, RuntimeState::Missing { .. }) {
                        MascotId::CelestePray
                    } else {
                        MascotId::KekesiCry
                    },
                );
                ui.add(egui::Image::new(sticker).fit_to_exact_size(Vec2::splat(56.0)));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    match &state {
                        RuntimeState::Missing { searched } => {
                            ui.label(
                                RichText::new("动态加载 MaaFramework v6 指南（LGPL-3.0）")
                                    .size(15.0)
                                    .strong()
                                    .color(theme::orange()),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "请下载官方 MaaFramework v6.0.0 发行包，将 bin/ 内的 {} 及同级依赖解压到 runtime/ 目录：",
                                    AppPaths::maa_library_filename()
                                ))
                                .size(12.0)
                                .color(theme::secondary_label()),
                            );
                            ui.add_space(2.0);
                            for path in searched.iter().take(4) {
                                ui.label(
                                    RichText::new(format!("• {}", path.display()))
                                        .monospace()
                                        .size(11.0)
                                        .color(theme::tertiary_label()),
                                );
                            }
                        }
                        RuntimeState::LoadFailed { path, error } => {
                            ui.label(
                                RichText::new("动态库加载失败")
                                    .size(15.0)
                                    .strong()
                                    .color(theme::red()),
                            );
                            ui.label(
                                RichText::new(format!("路径：{}", path.display()))
                                    .monospace()
                                    .size(11.0)
                                    .color(theme::tertiary_label()),
                            );
                            ui.label(
                                RichText::new(error)
                                    .size(12.0)
                                    .color(theme::secondary_label()),
                            );
                        }
                        _ => {}
                    }
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(theme::secondary_button("重新检测引擎")).clicked() {
                            self.pending_auto_load_resource = true;
                            self.request_init_runtime();
                        }
                        if ui.add(theme::secondary_button("打开 runtime 目录")).clicked()
                            && let Err(e) = paths::open_in_file_manager(&self.paths.runtime_dir())
                        {
                            self.set_toast(LogLevel::Warning, e);
                        }
                        if ui.add(theme::secondary_button("前往设置指定路径")).clicked() {
                            self.active_tab = AppTab::Settings;
                        }
                    });
                });
            });
        });
    }

    fn render_connection_card(&mut self, ui: &mut egui::Ui) {
        let busy = self.run_state.is_busy();
        let ready = self.runtime_state.is_ready();

        let controllers: Vec<(String, String, Option<String>)> = self
            .manifest
            .as_ref()
            .map(|m| {
                m.controller
                    .iter()
                    .map(|c| {
                        (
                            c.name.clone(),
                            c.display_name().to_owned(),
                            c.description.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();

        let resources: Vec<(String, String)> = self
            .manifest
            .as_ref()
            .map(|m| {
                m.resource
                    .iter()
                    .filter(|r| r.supports_controller(&self.config.selected_controller))
                    .map(|r| (r.name.clone(), r.display_name().to_owned()))
                    .collect()
            })
            .unwrap_or_default();

        let mut controller_changed = false;
        let mut resource_changed = false;
        let mut connect_target: Option<(usize, String)> = None;
        let mut trigger_scan = false;
        let mut trigger_disconnect = false;
        let mut trigger_reload_res = false;

        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("连接与资源").size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!busy, theme::secondary_button("刷新清单"))
                        .clicked()
                    {
                        self.reload_manifest();
                    }
                    if ui
                        .add_enabled(ready && !busy, theme::secondary_button("重载资源"))
                        .clicked()
                    {
                        trigger_reload_res = true;
                    }
                });
            });

            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("控制器预设")
                        .size(12.5)
                        .color(theme::secondary_label()),
                );
                let ctrl_label = controllers
                    .iter()
                    .find(|(n, _, _)| n == &self.config.selected_controller)
                    .map(|(_, l, _)| l.as_str())
                    .unwrap_or("（无）");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("run-controller-select")
                        .selected_text(ctrl_label)
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            for (name, label, _) in &controllers {
                                if ui
                                    .selectable_value(
                                        &mut self.config.selected_controller,
                                        name.clone(),
                                        label,
                                    )
                                    .changed()
                                {
                                    controller_changed = true;
                                }
                            }
                        });
                });

                ui.add_space(10.0);
                ui.label(
                    RichText::new("资源包")
                        .size(12.5)
                        .color(theme::secondary_label()),
                );
                let res_label = resources
                    .iter()
                    .find(|(n, _)| n == &self.config.selected_resource)
                    .map(|(_, l)| l.as_str())
                    .unwrap_or("（无）");
                ui.add_enabled_ui(!busy, |ui| {
                    egui::ComboBox::from_id_salt("run-resource-select")
                        .selected_text(res_label)
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            for (name, label) in &resources {
                                if ui
                                    .selectable_value(
                                        &mut self.config.selected_resource,
                                        name.clone(),
                                        label,
                                    )
                                    .changed()
                                {
                                    resource_changed = true;
                                }
                            }
                        });
                });
            });

            if let Some((_, _, Some(desc))) = controllers
                .iter()
                .find(|(n, _, _)| n == &self.config.selected_controller)
            {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(desc)
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("窗口过滤")
                        .size(12.5)
                        .color(theme::secondary_label()),
                );
                let filter_resp = ui.add_enabled(
                    !busy,
                    egui::TextEdit::singleline(&mut self.config.window_title_filter)
                        .hint_text("留空按正则匹配（如 忘却前夜|Morimens）")
                        .desired_width(220.0),
                );
                if filter_resp.changed() {
                    self.mark_dirty();
                }

                if ui
                    .add_enabled(ready && !busy, theme::secondary_button("扫描窗口 (F5)"))
                    .clicked()
                {
                    trigger_scan = true;
                }

                let selected_win = self
                    .selected_hwnd
                    .and_then(|h| self.windows.iter().find(|w| w.hwnd == h))
                    .cloned();
                let connect_label = if self.connection_state.is_connected() {
                    "重新连接"
                } else {
                    "连接窗口"
                };
                if ui
                    .add_enabled(
                        ready && !busy && selected_win.is_some(),
                        theme::secondary_button(connect_label),
                    )
                    .clicked()
                    && let Some(win) = selected_win
                {
                    connect_target = Some((win.hwnd, win.title));
                }

                if self.connection_state.is_connected()
                    && ui
                        .add_enabled(!busy, theme::small_danger_button("断开"))
                        .clicked()
                {
                    trigger_disconnect = true;
                }
            });

            ui.add_space(6.0);
            if self.windows.is_empty() {
                theme::subtle_card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Image::new(self.mascots.get(ui.ctx(), MascotId::AgrippaWatch))
                                .fit_to_exact_size(Vec2::splat(30.0)),
                        );
                        ui.label(
                            RichText::new(if ready {
                                "尚未发现可选窗口，请先启动《忘却前夜》后点击「扫描窗口」。"
                            } else {
                                "待 MaaFramework 引擎就绪后可扫描桌面窗口。"
                            })
                            .size(12.0)
                            .color(theme::tertiary_label()),
                        );
                    });
                });
            } else {
                let mut selected_text = "请选择窗口…".to_owned();
                if let Some(h) = self.selected_hwnd
                    && let Some(w) = self.windows.iter().find(|w| w.hwnd == h)
                {
                    let tag = if w.matched { "★ " } else { "" };
                    selected_text = format!("{tag}{}  [0x{:X}]", w.title, w.hwnd);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!("目标窗口 ({})", self.windows.len()))
                            .size(12.5)
                            .color(theme::secondary_label()),
                    );
                    egui::ComboBox::from_id_salt("run-window-picker")
                        .selected_text(selected_text)
                        .width(380.0)
                        .show_ui(ui, |ui| {
                            for win in &self.windows {
                                let badge = if win.matched { "★ 匹配 · " } else { "" };
                                let label = format!(
                                    "{badge}{}  ({}, 0x{:X})",
                                    win.title, win.class_name, win.hwnd
                                );
                                ui.selectable_value(&mut self.selected_hwnd, Some(win.hwnd), label);
                            }
                        });
                });
            }

            // Missing templates & manifest warnings summary bar.
            let missing_tpl = self.count_missing_templates();
            if missing_tpl > 0 || !self.manifest_warnings.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if missing_tpl > 0 {
                        status_pill(
                            ui,
                            &format!("有 {missing_tpl} 张模板图片待截取"),
                            theme::orange(),
                        );
                        if ui.small_button("去「取图」页补齐 →").clicked() {
                            self.active_tab = AppTab::Cropper;
                            self.refresh_cropper_assets();
                        }
                    }
                    if !self.manifest_warnings.is_empty() {
                        status_pill(
                            ui,
                            &format!("清单提示 {} 条", self.manifest_warnings.len()),
                            theme::purple(),
                        );
                    }
                });
            }

            if let Some(res_label) = &self.loaded_resource_label {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "已加载资源：{res_label} · {} 个 Pipeline 节点",
                        self.loaded_nodes.len()
                    ))
                    .size(11.5)
                    .color(theme::tertiary_label()),
                );
            }
        });

        if controller_changed {
            if let Some(manifest) = &self.manifest {
                let still_ok = manifest
                    .find_resource(&self.config.selected_resource)
                    .is_some_and(|r| r.supports_controller(&self.config.selected_controller));
                if !still_ok
                    && let Some(first_res) = manifest
                        .resource
                        .iter()
                        .find(|r| r.supports_controller(&self.config.selected_controller))
                {
                    self.config.selected_resource = first_res.name.clone();
                    resource_changed = true;
                }
            }
            self.mark_dirty();
            if ready {
                self.request_discover_windows();
            }
        }
        if resource_changed {
            self.mark_dirty();
            self.refresh_cropper_assets();
            if ready {
                self.request_load_resources();
            }
        }
        if trigger_reload_res {
            self.request_load_resources();
        }
        if trigger_scan {
            self.request_discover_windows();
        }
        if trigger_disconnect {
            self.engine.send(EngineCommand::Disconnect);
        }
        if let Some((hwnd, title)) = connect_target {
            self.request_connect_window(hwnd, title);
        }
    }

    fn render_action_bar_card(&mut self, ui: &mut egui::Ui) {
        let enabled_count = self.enabled_task_count();
        let can_start = self.runtime_state.is_ready()
            && self.connection_state.is_connected()
            && !self.run_state.is_busy()
            && enabled_count > 0;
        let can_stop = self.run_state.is_busy();

        theme::subtle_card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if !can_stop {
                    let btn_label = if enabled_count > 0 {
                        format!("开始执行（{enabled_count} 项任务）")
                    } else {
                        "请先勾选任务".to_owned()
                    };
                    if ui
                        .add_enabled(can_start, theme::primary_button(btn_label))
                        .clicked()
                    {
                        self.request_start_queue();
                    }
                } else {
                    let stop_btn = egui::Button::new(
                        RichText::new(if matches!(self.run_state, RunState::Stopping) {
                            "正在停止…"
                        } else {
                            "立即停止 (F9)"
                        })
                        .color(Color32::WHITE)
                        .strong(),
                    )
                    .fill(theme::red())
                    .stroke(Stroke::NONE)
                    .corner_radius(egui::CornerRadius::same(14))
                    .min_size(Vec2::new(160.0, 40.0));
                    if ui
                        .add_enabled(!matches!(self.run_state, RunState::Stopping), stop_btn)
                        .clicked()
                    {
                        self.request_stop_queue("已请求安全停止");
                    }
                }

                if ui
                    .add_enabled(
                        self.runtime_state.is_ready()
                            && self.connection_state.is_connected()
                            && !self.run_state.is_busy(),
                        theme::secondary_button("截屏并取图").min_size(Vec2::new(108.0, 40.0)),
                    )
                    .clicked()
                {
                    self.pending_jump_to_cropper = true;
                    self.engine.send(EngineCommand::Screencap);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if let RunState::Running {
                        task_index,
                        task_total,
                        run_index,
                        run_total,
                        current_node,
                        ..
                    } = &self.run_state
                    {
                        let frac = if *task_total > 0 {
                            ((*task_index).saturating_sub(1) as f32
                                + ((*run_index).saturating_sub(1) as f32
                                    / (*run_total).max(1) as f32))
                                / (*task_total as f32)
                        } else {
                            0.0
                        };
                        ui.add(
                            egui::ProgressBar::new(frac.clamp(0.05, 1.0))
                                .desired_width(220.0)
                                .text(if current_node.is_empty() {
                                    format!("任务 {task_index}/{task_total}")
                                } else {
                                    current_node.clone()
                                })
                                .animate(true),
                        );
                    } else {
                        ui.label(
                            RichText::new("快捷键：F5 扫描窗口 · F9 急停")
                                .size(11.5)
                                .color(theme::tertiary_label()),
                        );
                    }
                });
            });
        });
    }

    fn render_task_queue_card(&mut self, ui: &mut egui::Ui) {
        let Some(manifest) = self.manifest.clone() else {
            return;
        };
        let busy = self.run_state.is_busy();
        let ctrl_name = self.config.selected_controller.clone();
        let res_name = self.config.selected_resource.clone();

        let ctrl_opt_keys: Vec<String> = manifest
            .find_controller(&ctrl_name)
            .map(|c| c.option.clone())
            .unwrap_or_default();
        let res_opt_keys: Vec<String> = manifest
            .find_resource(&res_name)
            .map(|r| r.option.clone())
            .unwrap_or_default();
        let has_shared = !manifest.global_option.is_empty()
            || !ctrl_opt_keys.is_empty()
            || !res_opt_keys.is_empty();

        let mut dirty = false;
        let mut swap_indices: Option<(usize, usize)> = None;
        let mut open_new_flow = false;
        let mut edit_task_name: Option<String> = None;

        theme::card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("任务队列").size(16.0).strong());
                ui.label(
                    RichText::new("按列表顺序依次执行，参数遵循 ProjectInterface V2 覆盖规则")
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(!busy, theme::secondary_button("+ 新建流程"))
                        .on_hover_text("在「流程」页创建自定义新任务")
                        .clicked()
                    {
                        open_new_flow = true;
                    }
                    if ui
                        .add_enabled(!busy, theme::secondary_button("全不选"))
                        .clicked()
                    {
                        for t in &mut self.config.tasks {
                            t.enabled = false;
                        }
                        dirty = true;
                    }
                    if ui
                        .add_enabled(!busy, theme::secondary_button("全选"))
                        .clicked()
                    {
                        for t in &mut self.config.tasks {
                            if manifest
                                .find_task(&t.name)
                                .is_some_and(|s| s.applies_to(&ctrl_name, &res_name))
                            {
                                t.enabled = true;
                            }
                        }
                        dirty = true;
                    }
                    if has_shared {
                        let lbl = if self.show_shared_options {
                            "收起全局参数"
                        } else {
                            "全局参数"
                        };
                        if ui.add(theme::secondary_button(lbl)).clicked() {
                            self.show_shared_options = !self.show_shared_options;
                        }
                    }
                });
            });

            if has_shared && self.show_shared_options {
                ui.add_space(8.0);
                theme::section_card().show(ui, |ui| {
                    ui.add_enabled_ui(!busy, |ui| {
                        if !manifest.global_option.is_empty() {
                            ui.label(
                                RichText::new("全局选项")
                                    .size(12.5)
                                    .strong()
                                    .color(theme::gold()),
                            );
                            ui.add_space(4.0);
                            if render_option_list(
                                ui,
                                "global",
                                &manifest,
                                &manifest.global_option,
                                &ctrl_name,
                                &res_name,
                                &mut self.config.global_options,
                                0,
                            ) {
                                dirty = true;
                            }
                        }
                        if !ctrl_opt_keys.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("控制器级选项")
                                    .size(12.5)
                                    .strong()
                                    .color(theme::gold()),
                            );
                            let map = self
                                .config
                                .controller_options
                                .entry(ctrl_name.clone())
                                .or_default();
                            if render_option_list(
                                ui,
                                &format!("ctrl-{ctrl_name}"),
                                &manifest,
                                &ctrl_opt_keys,
                                &ctrl_name,
                                &res_name,
                                map,
                                0,
                            ) {
                                dirty = true;
                            }
                        }
                        if !res_opt_keys.is_empty() {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("资源包级选项")
                                    .size(12.5)
                                    .strong()
                                    .color(theme::gold()),
                            );
                            let map = self
                                .config
                                .resource_options
                                .entry(res_name.clone())
                                .or_default();
                            if render_option_list(
                                ui,
                                &format!("res-{res_name}"),
                                &manifest,
                                &res_opt_keys,
                                &ctrl_name,
                                &res_name,
                                map,
                                0,
                            ) {
                                dirty = true;
                            }
                        }
                    });
                });
            }

            ui.add_space(8.0);

            if self.config.tasks.is_empty() {
                theme::subtle_card().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Image::new(self.mascots.get(ui.ctx(), MascotId::BrownDunno))
                                .fit_to_exact_size(Vec2::splat(36.0)),
                        );
                        ui.label(
                            RichText::new("interface.json 中尚未声明任何任务。")
                                .color(theme::secondary_label()),
                        );
                        if ui
                            .add_enabled(!busy, theme::primary_button("前往「流程」新建任务"))
                            .clicked()
                        {
                            open_new_flow = true;
                        }
                    });
                });
                return;
            }

            let task_len = self.config.tasks.len();
            let empty_map = BTreeMap::new();
            let ctrl_vals = self
                .config
                .controller_options
                .get(&ctrl_name)
                .cloned()
                .unwrap_or(empty_map.clone());
            let res_vals = self
                .config
                .resource_options
                .get(&res_name)
                .cloned()
                .unwrap_or(empty_map);
            let global_vals = self.config.global_options.clone();

            for idx in 0..task_len {
                let task_name = self.config.tasks[idx].name.clone();
                let Some(spec) = manifest.find_task(&task_name) else {
                    continue;
                };
                if !spec.applies_to(&ctrl_name, &res_name) {
                    continue;
                }

                let is_active_running = matches!(
                    &self.run_state,
                    RunState::Running { task_label, .. } if task_label == spec.display_name()
                );

                let border_color = if is_active_running {
                    theme::blue().gamma_multiply(0.8)
                } else if self.config.tasks[idx].enabled {
                    theme::gold().gamma_multiply(0.45)
                } else {
                    theme::separator()
                };

                egui::Frame::new()
                    .fill(theme::glass_muted())
                    .stroke(Stroke::new(1.0, border_color))
                    .corner_radius(13.0)
                    .shadow(theme::subtle_shadow())
                    .inner_margin(egui::Margin::symmetric(13, 10))
                    .show(ui, |ui| {
                        let task_cfg: &mut TaskRunConfig = &mut self.config.tasks[idx];
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(!busy, |ui| {
                                if theme::switch(ui, &mut task_cfg.enabled).changed() {
                                    dirty = true;
                                }
                            });
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(spec.display_name())
                                            .size(14.5)
                                            .strong()
                                            .color(if task_cfg.enabled {
                                                theme::label()
                                            } else {
                                                theme::secondary_label()
                                            }),
                                    );
                                    for g in &spec.group {
                                        let g_label = manifest
                                            .find_group(g)
                                            .map(|gs| gs.display_name())
                                            .unwrap_or(g.as_str());
                                        status_pill(ui, g_label, theme::tertiary_label());
                                    }
                                    if !self.loaded_nodes.is_empty() {
                                        if self.loaded_nodes.contains(&spec.entry) {
                                            status_pill(ui, &spec.entry, theme::green());
                                        } else {
                                            status_pill(
                                                ui,
                                                &format!("缺节点: {}", spec.entry),
                                                theme::red(),
                                            );
                                        }
                                    }
                                });
                                if let Some(desc) = spec.description_text() {
                                    ui.label(
                                        RichText::new(desc)
                                            .size(11.5)
                                            .color(theme::tertiary_label()),
                                    );
                                }
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                // Move down / up buttons.
                                if ui
                                    .add_enabled(
                                        !busy && idx + 1 < task_len,
                                        egui::Button::new("↓").min_size(Vec2::new(26.0, 24.0)),
                                    )
                                    .on_hover_text("下移")
                                    .clicked()
                                {
                                    swap_indices = Some((idx, idx + 1));
                                }
                                if ui
                                    .add_enabled(
                                        !busy && idx > 0,
                                        egui::Button::new("↑").min_size(Vec2::new(26.0, 24.0)),
                                    )
                                    .on_hover_text("上移")
                                    .clicked()
                                {
                                    swap_indices = Some((idx - 1, idx));
                                }

                                // Repeat count stepper.
                                ui.add_enabled_ui(!busy, |ui| {
                                    ui.label(
                                        RichText::new("轮")
                                            .size(11.5)
                                            .color(theme::tertiary_label()),
                                    );
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut task_cfg.repeat)
                                                .range(1..=9999)
                                                .speed(0.2),
                                        )
                                        .changed()
                                    {
                                        dirty = true;
                                    }
                                    ui.label(
                                        RichText::new("×")
                                            .size(11.5)
                                            .color(theme::tertiary_label()),
                                    );
                                });

                                if ui
                                    .add_enabled(!busy, theme::secondary_button("编辑"))
                                    .on_hover_text("在「流程」页编辑该任务的步骤与跳转")
                                    .clicked()
                                {
                                    edit_task_name = Some(task_name.clone());
                                }
                                if !spec.option.is_empty() {
                                    let expanded = self.expanded_tasks.contains(&task_name);
                                    let lbl = if expanded { "收起参数" } else { "参数" };
                                    if ui.add(theme::secondary_button(lbl)).clicked() {
                                        if expanded {
                                            self.expanded_tasks.remove(&task_name);
                                        } else {
                                            self.expanded_tasks.insert(task_name.clone());
                                        }
                                    }
                                }
                            });
                        });

                        if !spec.option.is_empty() && self.expanded_tasks.contains(&task_name) {
                            ui.add_space(6.0);
                            ui.separator();
                            ui.add_space(6.0);
                            ui.add_enabled_ui(!busy, |ui| {
                                if render_option_list(
                                    ui,
                                    &format!("task-{task_name}"),
                                    &manifest,
                                    &spec.option,
                                    &ctrl_name,
                                    &res_name,
                                    &mut task_cfg.options,
                                    0,
                                ) {
                                    dirty = true;
                                }
                            });

                            ui.add_space(4.0);
                            let mut previewing = self.preview_override_tasks.contains(&task_name);
                            if ui
                                .small_button(if previewing {
                                    "隐藏 Pipeline Override 预览"
                                } else {
                                    "预览合并后的 Pipeline Override JSON"
                                })
                                .clicked()
                            {
                                previewing = !previewing;
                                if previewing {
                                    self.preview_override_tasks.insert(task_name.clone());
                                } else {
                                    self.preview_override_tasks.remove(&task_name);
                                }
                            }
                            if previewing {
                                match manifest.compose_pipeline_override(
                                    &ctrl_name,
                                    &res_name,
                                    &task_name,
                                    &global_vals,
                                    &ctrl_vals,
                                    &res_vals,
                                    &task_cfg.options,
                                ) {
                                    Ok(val) => {
                                        let mut pretty = serde_json::to_string_pretty(&val)
                                            .unwrap_or_else(|_| "{}".to_owned());
                                        ui.add(
                                            egui::TextEdit::multiline(&mut pretty)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(4)
                                                .interactive(false),
                                        );
                                    }
                                    Err(err) => {
                                        ui.label(
                                            RichText::new(format!("校验未通过：{err}"))
                                                .size(11.5)
                                                .color(theme::red()),
                                        );
                                    }
                                }
                            }
                        }
                    });
                ui.add_space(7.0);
            }
        });

        if let Some((a, b)) = swap_indices {
            self.config.tasks.swap(a, b);
            dirty = true;
        }
        if dirty {
            self.mark_dirty();
        }
        if open_new_flow {
            self.ensure_flow_workspace_loaded();
            self.flow_ui.show_new_flow_form = true;
            self.active_tab = AppTab::Flow;
        } else if let Some(name) = edit_task_name {
            self.ensure_flow_workspace_loaded();
            self.flow_ui.select_task_by_name(&name);
            self.active_tab = AppTab::Flow;
        }
    }

    // -----------------------------------------------------------------------
    // Tab 2: Flow (Visual ProjectInterface V2 + Pipeline Editor)
    // -----------------------------------------------------------------------

    fn render_flow_page(&mut self, ui: &mut egui::Ui) {
        self.ensure_flow_workspace_loaded();
        let image_root = self.active_image_root();
        let bundle_root = self
            .active_bundle_paths()
            .last()
            .cloned()
            .unwrap_or_else(|| self.paths.root.join("resource").join("base"));
        let mascot = self.mascots.get(ui.ctx(), MascotId::RamonaPoint).clone();
        let runtime = flow_ui::FlowRuntimeContext {
            busy: self.run_state.is_busy(),
            connected: self.connection_state.is_connected(),
            runtime_ready: self.runtime_state.is_ready(),
            has_cached_frame: self.cropper.frame.is_some(),
        };
        let actions = flow_ui::render_flow_tab(
            ui,
            &mut self.flow_ui,
            &mascot,
            &image_root,
            &bundle_root,
            &self.cropper.existing_images,
            runtime,
        );
        self.handle_flow_actions(actions);
    }

    // -----------------------------------------------------------------------
    // Tab 3: Cropper (Template capture & ROI helper)
    // -----------------------------------------------------------------------

    fn render_cropper_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let ctx = ui.ctx().clone();
        let short_side = self.active_display_short_side();
        let image_root = self.active_image_root();
        let pipeline_dir = self.active_pipeline_dir();

        // Header card.
        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("模板取图工具 · 与「流程」双向联动")
                            .size(12.0)
                            .color(theme::gold())
                            .strong(),
                    );
                    ui.label(RichText::new("模板截图与 ROI 坐标导出").size(22.0).strong());
                    ui.label(
                        RichText::new(
                            "支持实时截屏或拖入 PNG/JPG 截图；裁剪后可直接一键写回「流程」步骤，也兼容 VS Code / MaaPipelineEditor。",
                        )
                        .size(12.0)
                        .color(theme::secondary_label()),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(theme::secondary_button("打开 image 目录")).clicked()
                            && let Err(e) = paths::open_in_file_manager(&image_root)
                        {
                            self.set_toast(LogLevel::Warning, e);
                        }
                        if ui.add(theme::secondary_button("打开 pipeline 目录")).clicked()
                            && let Err(e) = paths::open_in_file_manager(&pipeline_dir)
                        {
                            self.set_toast(LogLevel::Warning, e);
                        }
                        if ui.add(theme::secondary_button("重新扫描模板")).clicked() {
                            self.refresh_cropper_assets();
                            self.set_toast(LogLevel::Info, "已刷新模板清单");
                        }
                    });
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Image::new(self.mascots.get(ui.ctx(), MascotId::RamonaPro))
                            .fit_to_exact_size(Vec2::splat(78.0)),
                    );
                });
            });
        });

        if let Some(target) = self.cropper.return_target.clone() {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(theme::blue().gamma_multiply(0.10))
                .stroke(Stroke::new(1.0, theme::blue().gamma_multiply(0.45)))
                .corner_radius(14.0)
                .inner_margin(egui::Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        status_pill(ui, "来自流程", theme::blue());
                        ui.label(
                            RichText::new(format!(
                                "正在为步骤「{}」({}) 取图：框选目标后点击底部「保存并写回流程」即可自动填入模板与 ROI。",
                                target.step_label, target.node_name
                            ))
                            .size(12.5)
                            .strong(),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(theme::secondary_button("取消关联")).clicked() {
                                self.cropper.return_target = None;
                            }
                            if ui.add(theme::secondary_button("返回「流程」")).clicked() {
                                self.active_tab = AppTab::Flow;
                            }
                        });
                    });
                });
        }

        ui.add_space(12.0);

        // Referenced templates checklist.
        page_card(ui, |ui| {
            let total = self.cropper.template_refs.len();
            let missing = self.count_missing_templates();
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Pipeline 模板清单").size(15.5).strong());
                if total == 0 {
                    status_pill(ui, "暂无 TemplateMatch 引用", theme::tertiary_label());
                } else if missing == 0 {
                    status_pill(ui, &format!("全部就绪 ({total}/{total})"), theme::green());
                } else {
                    status_pill(
                        ui,
                        &format!("待截取 {missing} / 共 {total}"),
                        theme::orange(),
                    );
                }
            });
            ui.add_space(6.0);
            if total > 0 {
                ui.horizontal_wrapped(|ui| {
                    let refs = self.cropper.template_refs.clone();
                    for item in refs {
                        let color = if item.exists {
                            theme::green()
                        } else {
                            theme::orange()
                        };
                        let prefix = if item.exists { "✓ " } else { "○ " };
                        let selected = self.cropper.target_rel_path == item.rel_path;
                        let btn = egui::Button::new(
                            RichText::new(format!("{prefix}{}", item.rel_path))
                                .size(12.0)
                                .color(if selected { Color32::WHITE } else { color }),
                        )
                        .fill(if selected {
                            theme::blue()
                        } else {
                            color.gamma_multiply(0.10)
                        })
                        .stroke(Stroke::new(1.0, color.gamma_multiply(0.40)))
                        .corner_radius(10.0);
                        if ui
                            .add(btn)
                            .on_hover_text(format!("引用节点：{}", item.node_name))
                            .clicked()
                        {
                            self.cropper.target_rel_path = item.rel_path;
                            self.cropper.node_name = item.node_name;
                        }
                    }
                });
            }
        });

        ui.add_space(12.0);

        // Source controls, tool selector & interactive canvas.
        theme::card().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let can_cap = self.runtime_state.is_ready()
                    && self.connection_state.is_connected()
                    && !self.run_state.is_busy();
                if ui
                    .add_enabled(can_cap, theme::secondary_button("实时截取游戏画面"))
                    .clicked()
                {
                    self.pending_jump_to_cropper = false;
                    self.engine.send(EngineCommand::Screencap);
                }
                ui.add_space(6.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.cropper.local_path_input)
                        .hint_text("或输入本地 PNG/JPG 路径（亦可直接拖入窗口）")
                        .desired_width(300.0),
                );
                if ui.add(theme::secondary_button("载入图片")).clicked() {
                    let p = PathBuf::from(self.cropper.local_path_input.trim());
                    if !p.as_os_str().is_empty() {
                        self.open_local_screenshot(&ctx, &p);
                    }
                }
                let picker_busy = self.cropper.file_picker_rx.is_some();
                if ui
                    .add_enabled(
                        !picker_busy,
                        theme::secondary_button(if picker_busy {
                            "选择中…"
                        } else {
                            "选择图片文件…"
                        }),
                    )
                    .on_hover_text("调用系统文件选择器（后台线程，不阻塞界面）")
                    .clicked()
                {
                    self.spawn_file_picker(&ctx);
                }
                if self.cropper.selection.is_some()
                    && ui.add(theme::small_danger_button("清除框选")).clicked()
                {
                    self.cropper.selection = None;
                    self.cropper.drag_anchor = None;
                    self.cropper.reset_mask_editor();
                    self.cropper.mark_color_overlay_dirty();
                    self.cropper.last_reco_test = None;
                    self.cropper.last_reco_draw_tex = None;
                }
            });

            if !self.cropper.source_label.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(&self.cropper.source_label)
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
            }

            ui.add_space(8.0);

            if self.cropper.frame.is_some() && self.cropper.texture.is_some() {
                self.render_cropper_tool_selector(ui);
                ui.add_space(6.0);
                self.render_cropper_canvas(ui);
                ui.add_space(6.0);
                match self.cropper.tool_mode {
                    CropperToolMode::Crop => self.render_cropper_selection_editor(ui),
                    CropperToolMode::MaskBrush => self.render_cropper_mask_panel(ui),
                    CropperToolMode::ColorPicker => self.render_cropper_color_panel(ui),
                }
            } else {
                theme::subtle_card().show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(18.0);
                        ui.add(
                            egui::Image::new(self.mascots.get(ui.ctx(), MascotId::LuotanEasy))
                                .fit_to_exact_size(Vec2::splat(64.0)),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(
                                "点击「实时截取游戏画面」，或直接把 PNG/JPG 截图拖进窗口",
                            )
                            .size(13.0)
                            .color(theme::secondary_label()),
                        );
                        ui.add_space(18.0);
                    });
                });
            }
        });

        ui.add_space(12.0);

        // Save PNG & TemplateMatch JSON snippet export card.
        theme::card().show(ui, |ui| {
            ui.label(
                RichText::new("保存模板与导出 Pipeline 片段")
                    .size(15.5)
                    .strong(),
            );
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("保存路径")
                        .size(12.5)
                        .color(theme::secondary_label()),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.cropper.target_rel_path)
                        .hint_text("例如 event/start.png")
                        .desired_width(220.0),
                );
                ui.add_space(10.0);
                ui.label(
                    RichText::new("节点名称")
                        .size(12.5)
                        .color(theme::secondary_label()),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.cropper.node_name)
                        .hint_text("例如 M5771_Event_Start")
                        .desired_width(220.0),
                );
            });

            let path_check = cropper::sanitize_relative_png_path(&self.cropper.target_rel_path);
            if let Err(err) = &path_check {
                ui.label(RichText::new(err).size(11.5).color(theme::red()));
            } else if let Ok(clean_rel) = &path_check {
                ui.label(
                    RichText::new(format!(
                        "输出文件：{}",
                        image_root.join(clean_rel).display()
                    ))
                    .monospace()
                    .size(11.0)
                    .color(theme::tertiary_label()),
                );
            }

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("阈值")
                        .size(12.0)
                        .color(theme::secondary_label()),
                );
                ui.add(
                    egui::Slider::new(&mut self.cropper.threshold, 0.50..=0.98).fixed_decimals(2),
                );
                ui.add_space(8.0);
                if ui
                    .checkbox(&mut self.cropper.include_roi, "导出 ROI")
                    .changed()
                {
                    self.cropper.mark_color_overlay_dirty();
                }
                if self.cropper.include_roi {
                    ui.label("外扩 px");
                    if ui
                        .add(egui::DragValue::new(&mut self.cropper.roi_padding).range(0..=240))
                        .changed()
                    {
                        self.cropper.mark_color_overlay_dirty();
                    }
                }
                if let Some(ss) = short_side {
                    ui.add_space(8.0);
                    if ui
                        .checkbox(
                            &mut self.cropper.resize_to_short_side,
                            format!("按 {ss}p 等比缩放保存"),
                        )
                        .changed()
                    {
                        self.cropper.mark_color_overlay_dirty();
                    }
                }
            });

            let computed_roi = if self.cropper.include_roi {
                self.cropper.frame.as_ref().and_then(|f| {
                    self.cropper.selection.map(|sel| {
                        let expanded = sel.expanded(self.cropper.roi_padding, f.width, f.height);
                        if self.cropper.resize_to_short_side
                            && let Some(ss) = short_side
                        {
                            expanded.scaled_to_short_side(f.width, f.height, ss)
                        } else {
                            expanded
                        }
                    })
                })
            } else {
                None
            };

            let rel_for_snippet = path_check
                .as_deref()
                .unwrap_or(self.cropper.target_rel_path.as_str());
            let mut snippet = cropper::format_template_match_snippet(
                &self.cropper.node_name,
                rel_for_snippet,
                computed_roi,
                self.cropper.threshold,
            );

            ui.add_space(8.0);
            let return_target = self.cropper.return_target.clone();
            let can_save = self.cropper.frame.is_some()
                && self.cropper.selection.is_some()
                && path_check.is_ok();
            let mask_active = self
                .cropper
                .mask_editor
                .as_ref()
                .is_some_and(cropper::TemplateMaskEditor::has_mask)
                && self.cropper.mask_source_key
                    == self.cropper.selection.map(|sel| {
                        (
                            sel,
                            if self.cropper.resize_to_short_side {
                                short_side
                            } else {
                                None
                            },
                        )
                    });
            let mut save_only = false;
            let mut save_and_write_back = false;
            ui.horizontal_wrapped(|ui| {
                if mask_active {
                    status_pill(ui, "将保存为 green_mask 模板", theme::green());
                }
                if return_target.is_some()
                    && ui
                        .add_enabled(can_save, theme::primary_button("保存并写回流程"))
                        .clicked()
                {
                    save_and_write_back = true;
                }
                let save_btn = if return_target.is_some() {
                    theme::secondary_button("仅保存为 PNG 模板").min_size(Vec2::new(138.0, 40.0))
                } else {
                    theme::primary_button("保存为 PNG 模板")
                };
                if ui.add_enabled(can_save, save_btn).clicked() {
                    save_only = true;
                }
                if ui
                    .add(theme::secondary_button("复制 JSON 片段").min_size(Vec2::new(124.0, 40.0)))
                    .clicked()
                {
                    ctx.copy_text(snippet.clone());
                    self.set_toast(LogLevel::Success, "已复制 TemplateMatch JSON 到剪贴板");
                }
            });

            if save_only {
                self.save_cropper_template(&image_root, short_side, false);
            }
            if save_and_write_back {
                self.save_cropper_template(&image_root, short_side, true);
            }

            if let Some(info) = &self.cropper.last_saved_info {
                ui.add_space(4.0);
                ui.label(RichText::new(info).size(11.5).color(theme::green()));
            }

            ui.add_space(8.0);
            ui.add(
                egui::TextEdit::multiline(&mut snippet)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(8)
                    .interactive(false),
            );

            // Existing image files collapsible list.
            if !self.cropper.existing_images.is_empty() {
                ui.add_space(6.0);
                if ui
                    .small_button(format!(
                        "{} 现有图片 ({})",
                        if self.cropper.show_existing_images {
                            "收起"
                        } else {
                            "展开"
                        },
                        self.cropper.existing_images.len()
                    ))
                    .clicked()
                {
                    self.cropper.show_existing_images = !self.cropper.show_existing_images;
                }
                if self.cropper.show_existing_images {
                    ui.horizontal_wrapped(|ui| {
                        let imgs = self.cropper.existing_images.clone();
                        for img_rel in imgs {
                            if ui.small_button(&img_rel).clicked() {
                                self.cropper.target_rel_path = img_rel;
                            }
                        }
                    });
                }
            }
        });
        ui.add_space(12.0);
        self.render_cropper_live_test(ui);
    }

    // -----------------------------------------------------------------------
    // Cropper canvas, green-mask brush, ColorMatch picker & live test
    // -----------------------------------------------------------------------

    fn render_cropper_tool_selector(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("工具")
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            for mode in CropperToolMode::ALL {
                let selected = self.cropper.tool_mode == mode;
                let button =
                    egui::Button::new(RichText::new(mode.label()).size(12.0).color(if selected {
                        Color32::WHITE
                    } else {
                        theme::secondary_label()
                    }))
                    .fill(if selected {
                        theme::blue()
                    } else {
                        theme::control_fill()
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if selected {
                            theme::blue()
                        } else {
                            theme::separator()
                        },
                    ))
                    .corner_radius(10.0)
                    .min_size(Vec2::new(104.0, 28.0));
                if ui.add(button).on_hover_text(mode.hint()).clicked() && !selected {
                    self.cropper.tool_mode = mode;
                    self.cropper.drag_anchor = None;
                    self.cropper.color_drag_anchor = None;
                    self.cropper.mark_color_overlay_dirty();
                }
            }
            ui.label(
                RichText::new(self.cropper.tool_mode.hint())
                    .size(11.0)
                    .color(theme::tertiary_label()),
            );
        });
    }

    /// Zoom the cropper canvas around the viewport center, keeping the pan ratio consistent.
    fn cropper_zoom_to(&mut self, new_zoom: f32) {
        let new_zoom = new_zoom.clamp(CROPPER_ZOOM_MIN, CROPPER_ZOOM_MAX);
        let old_zoom = self.cropper.canvas_zoom;
        if old_zoom <= 0.0 || (new_zoom - old_zoom).abs() <= f32::EPSILON {
            return;
        }
        self.cropper.canvas_pan *= new_zoom / old_zoom;
        self.cropper.canvas_zoom = new_zoom;
    }

    fn render_cropper_canvas(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.cropper.tool_mode == CropperToolMode::ColorPicker {
            self.refresh_color_overlay(&ctx);
        }

        // Zoom / pan toolbar.
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(theme::secondary_button("-"))
                .on_hover_text("缩小")
                .clicked()
            {
                let zoom = self.cropper.canvas_zoom / 1.25;
                self.cropper_zoom_to(zoom);
            }
            let percent = format!("{:.0}%", self.cropper.canvas_zoom * 100.0);
            if ui
                .add(theme::secondary_button(&percent))
                .on_hover_text("恢复 100%（适配比例）")
                .clicked()
            {
                self.cropper_zoom_to(1.0);
                self.cropper.canvas_pan = Vec2::ZERO;
            }
            if ui
                .add(theme::secondary_button("适应"))
                .on_hover_text("缩放到画面适配")
                .clicked()
            {
                self.cropper_zoom_to(1.0);
                self.cropper.canvas_pan = Vec2::ZERO;
            }
            if ui
                .add(theme::secondary_button("+"))
                .on_hover_text("放大")
                .clicked()
            {
                let zoom = self.cropper.canvas_zoom * 1.25;
                self.cropper_zoom_to(zoom);
            }
            ui.add_space(8.0);
            let mut pan_mode = self.cropper.pan_mode;
            if theme::switch(ui, &mut pan_mode).changed() {
                self.cropper.pan_mode = pan_mode;
            }
            ui.label("平移画布");
            ui.label(
                RichText::new("（也可按住空格或鼠标中键拖拽 / Ctrl + 滚轮缩放）")
                    .size(11.0)
                    .color(theme::tertiary_label()),
            );
        });

        let Some((img_w, img_h)) = self.cropper.frame.as_ref().map(|f| (f.width, f.height)) else {
            return;
        };
        let Some(tex_id) = self.cropper.texture.as_ref().map(|t| t.id()) else {
            return;
        };
        let img_w_f = img_w.max(1) as f32;
        let img_h_f = img_h.max(1) as f32;

        let avail_w = ui.available_width().max(320.0);
        let (canvas_rect, resp) = ui.allocate_exact_size(
            Vec2::new(avail_w, CROPPER_CANVAS_HEIGHT),
            Sense::click_and_drag(),
        );
        let painter = ui.painter().with_clip_rect(canvas_rect);
        painter.rect_filled(canvas_rect, 8.0, theme::surface_muted());

        let inner = canvas_rect.shrink(8.0);
        let fit_scale = (inner.width() / img_w_f)
            .min(inner.height() / img_h_f)
            .clamp(0.01, 2.0);
        let scale = (fit_scale * self.cropper.canvas_zoom).max(0.005);
        let image_rect = egui::Rect::from_center_size(
            canvas_rect.center() + self.cropper.canvas_pan,
            Vec2::new(img_w_f * scale, img_h_f * scale),
        );
        let unit_uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0));
        painter.image(tex_id, image_rect, unit_uv, Color32::WHITE);

        let to_img = |pos: egui::Pos2| -> (f32, f32) {
            (
                ((pos.x - image_rect.min.x) / scale).clamp(0.0, img_w_f),
                ((pos.y - image_rect.min.y) / scale).clamp(0.0, img_h_f),
            )
        };
        let to_screen_rect = |r: PixelRect| -> egui::Rect {
            egui::Rect::from_min_size(
                image_rect.min + Vec2::new(r.x as f32 * scale, r.y as f32 * scale),
                Vec2::new(r.width as f32 * scale, r.height as f32 * scale),
            )
        };

        // Ctrl + scroll / pinch zoom while hovering the canvas.
        if resp.hovered() {
            let zoom_delta = ui.input(|i| i.zoom_delta());
            if (zoom_delta - 1.0).abs() > 0.0005 {
                let zoom = self.cropper.canvas_zoom * zoom_delta;
                self.cropper_zoom_to(zoom);
            }
        }
        let space_held = ui.input(|i| i.key_down(egui::Key::Space));
        let middle_held = ui.input(|i| i.pointer.middle_down());
        let panning = self.cropper.pan_mode || space_held || middle_held;
        if panning && resp.dragged() {
            self.cropper.canvas_pan += resp.drag_delta();
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(if panning {
                if resp.dragged() {
                    egui::CursorIcon::Grabbing
                } else {
                    egui::CursorIcon::Grab
                }
            } else {
                egui::CursorIcon::Crosshair
            });
        }

        // Tool-specific pointer interaction.
        let mut sample_request: Option<ColorSampleRequest> = None;
        if !panning {
            match self.cropper.tool_mode {
                CropperToolMode::Crop => {
                    if resp.drag_started()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        self.cropper.drag_anchor = Some(to_img(pos));
                    }
                    if resp.dragged()
                        && let (Some(anchor), Some(pos)) =
                            (self.cropper.drag_anchor, resp.interact_pointer_pos())
                    {
                        let (bx, by) = to_img(pos);
                        let next = PixelRect::from_points(anchor.0, anchor.1, bx, by, img_w, img_h);
                        if next != self.cropper.selection {
                            self.cropper.selection = next;
                            self.cropper.reset_mask_editor();
                            self.cropper.mark_color_overlay_dirty();
                            self.cropper.last_reco_test = None;
                            self.cropper.last_reco_draw_tex = None;
                        }
                    }
                    if resp.drag_stopped() {
                        self.cropper.drag_anchor = None;
                    }
                }
                CropperToolMode::ColorPicker => {
                    if resp.drag_started()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        self.cropper.color_drag_anchor = Some(to_img(pos));
                    }
                    if resp.dragged()
                        && let (Some(anchor), Some(pos)) =
                            (self.cropper.color_drag_anchor, resp.interact_pointer_pos())
                    {
                        let (bx, by) = to_img(pos);
                        if let Some(rect) =
                            PixelRect::from_points(anchor.0, anchor.1, bx, by, img_w, img_h)
                            && (rect.width >= 4 || rect.height >= 4)
                        {
                            self.cropper.selection = Some(rect);
                        }
                    }
                    if resp.clicked()
                        && let Some(pos) = resp.interact_pointer_pos()
                    {
                        let (x, y) = to_img(pos);
                        sample_request = Some(ColorSampleRequest::Pixel(
                            (x.floor() as u32).min(img_w.saturating_sub(1)),
                            (y.floor() as u32).min(img_h.saturating_sub(1)),
                        ));
                    }
                    if resp.drag_stopped()
                        && let (Some(anchor), Some(pos)) = (
                            self.cropper.color_drag_anchor.take(),
                            resp.interact_pointer_pos(),
                        )
                    {
                        let (bx, by) = to_img(pos);
                        sample_request = match PixelRect::from_points(
                            anchor.0, anchor.1, bx, by, img_w, img_h,
                        ) {
                            Some(rect) if rect.width >= 4 || rect.height >= 4 => {
                                self.cropper.selection = Some(rect);
                                Some(ColorSampleRequest::Rect(rect))
                            }
                            _ => Some(ColorSampleRequest::Pixel(
                                (bx.floor() as u32).min(img_w.saturating_sub(1)),
                                (by.floor() as u32).min(img_h.saturating_sub(1)),
                            )),
                        };
                    }
                }
                CropperToolMode::MaskBrush => {}
            }
        }
        if let Some(request) = sample_request {
            self.apply_color_sample(request);
        }

        // ColorMatch live overlay (painted over the source frame).
        if self.cropper.tool_mode == CropperToolMode::ColorPicker
            && self.cropper.color_show_overlay
            && let Some(overlay) = self.cropper.color_overlay_texture.as_ref()
        {
            painter.image(overlay.id(), image_rect, unit_uv, Color32::WHITE);
        }

        // Selection, ROI and live-test overlays.
        if let Some(sel) = self.cropper.selection {
            let sel_rect = to_screen_rect(sel).intersect(canvas_rect);
            if self.cropper.tool_mode != CropperToolMode::ColorPicker {
                let dim = Color32::from_black_alpha(96);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        canvas_rect.min,
                        egui::Pos2::new(canvas_rect.max.x, sel_rect.min.y),
                    ),
                    0.0,
                    dim,
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::Pos2::new(canvas_rect.min.x, sel_rect.max.y),
                        canvas_rect.max,
                    ),
                    0.0,
                    dim,
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::Pos2::new(canvas_rect.min.x, sel_rect.min.y),
                        egui::Pos2::new(sel_rect.min.x, sel_rect.max.y),
                    ),
                    0.0,
                    dim,
                );
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::Pos2::new(sel_rect.max.x, sel_rect.min.y),
                        egui::Pos2::new(canvas_rect.max.x, sel_rect.max.y),
                    ),
                    0.0,
                    dim,
                );
            }
            painter.rect_stroke(
                sel_rect,
                0.0,
                Stroke::new(2.0, theme::gold()),
                egui::StrokeKind::Outside,
            );
            if self.cropper.include_roi && self.cropper.roi_padding > 0 {
                let roi_rect = to_screen_rect(sel.expanded(self.cropper.roi_padding, img_w, img_h));
                painter.rect_stroke(
                    roi_rect,
                    0.0,
                    Stroke::new(1.2, theme::blue().gamma_multiply(0.85)),
                    egui::StrokeKind::Outside,
                );
            }
            let badge_pos = egui::Pos2::new(
                sel_rect.min.x,
                (sel_rect.min.y - 18.0).max(canvas_rect.min.y + 2.0),
            );
            painter.rect_filled(
                egui::Rect::from_min_size(badge_pos, Vec2::new(72.0, 16.0)),
                4.0,
                Color32::from_black_alpha(190),
            );
            painter.text(
                badge_pos + Vec2::new(6.0, 8.0),
                egui::Align2::LEFT_CENTER,
                format!("{}×{}", sel.width, sel.height),
                egui::FontId::monospace(10.5),
                theme::gold(),
            );
        }

        if let Some(result) = self.cropper.last_reco_test.as_ref()
            && result.ok
        {
            let (scaled_w, scaled_h) = result.scaled_resolution;
            let back_x = if scaled_w > 0 {
                img_w_f / scaled_w as f32
            } else {
                1.0
            };
            let back_y = if scaled_h > 0 {
                img_h_f / scaled_h as f32
            } else {
                1.0
            };
            for candidate in &result.candidates {
                let rect = (
                    candidate.box_rect[0].max(0) as f32 * back_x,
                    candidate.box_rect[1].max(0) as f32 * back_y,
                    candidate.box_rect[2].max(0) as f32 * back_x,
                    candidate.box_rect[3].max(0) as f32 * back_y,
                );
                if rect.2 < 1.0 || rect.3 < 1.0 {
                    continue;
                }
                let hit_rect = egui::Rect::from_min_size(
                    image_rect.min + Vec2::new(rect.0 * scale, rect.1 * scale),
                    Vec2::new(rect.2 * scale, rect.3 * scale),
                );
                let (color, width) = if candidate.is_best {
                    (theme::green(), 2.0)
                } else {
                    (theme::orange(), 1.2)
                };
                painter.rect_stroke(
                    hit_rect,
                    0.0,
                    Stroke::new(width, color),
                    egui::StrokeKind::Outside,
                );
            }
        }

        painter.rect_stroke(
            canvas_rect,
            8.0,
            Stroke::new(1.0, theme::separator()),
            egui::StrokeKind::Inside,
        );
    }

    /// Numeric fine-tuning of the current crop rectangle.
    fn render_cropper_selection_editor(&mut self, ui: &mut egui::Ui) {
        let Some((frame_w, frame_h)) = self.cropper.frame.as_ref().map(|f| (f.width, f.height))
        else {
            return;
        };
        let Some(current) = self.cropper.selection else {
            ui.label(
                RichText::new("在画面上拖拽即可框选模板区域（可按住空格平移、Ctrl + 滚轮缩放）")
                    .size(11.5)
                    .color(theme::tertiary_label()),
            );
            return;
        };
        let short_side = self.active_display_short_side();
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("框选微调：")
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            let Some(sel) = self.cropper.selection.as_mut() else {
                return;
            };
            ui.label("X");
            if ui
                .add(egui::DragValue::new(&mut sel.x).range(0..=frame_w.saturating_sub(1)))
                .changed()
            {
                changed = true;
            }
            ui.label("Y");
            if ui
                .add(egui::DragValue::new(&mut sel.y).range(0..=frame_h.saturating_sub(1)))
                .changed()
            {
                changed = true;
            }
            ui.label("W");
            if ui
                .add(egui::DragValue::new(&mut sel.width).range(1..=frame_w))
                .changed()
            {
                changed = true;
            }
            ui.label("H");
            if ui
                .add(egui::DragValue::new(&mut sel.height).range(1..=frame_h))
                .changed()
            {
                changed = true;
            }
            if let Some(clamped) = sel.clamped(frame_w, frame_h)
                && clamped != *sel
            {
                *sel = clamped;
                changed = true;
            }
            if let Some(target_short) = short_side {
                let scaled = sel.scaled_to_short_side(frame_w, frame_h, target_short);
                ui.label(
                    RichText::new(format!("→ {target_short}p 换算: {:?}", scaled.as_array()))
                        .monospace()
                        .size(11.5)
                        .color(theme::tertiary_label()),
                );
            }
        });
        if changed && self.cropper.selection != Some(current) {
            self.cropper.reset_mask_editor();
            self.cropper.mark_color_overlay_dirty();
            self.cropper.last_reco_test = None;
            self.cropper.last_reco_draw_tex = None;
        }
    }

    fn refresh_mask_texture(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.cropper.mask_editor.as_ref() else {
            self.cropper.mask_texture = None;
            return;
        };
        let size = [editor.width() as usize, editor.height() as usize];
        let preview = egui::ColorImage::from_rgba_unmultiplied(size, &editor.preview_rgba());
        self.cropper.mask_texture = Some(ctx.load_texture(
            "maa5771-mask-preview",
            preview,
            egui::TextureOptions::NEAREST,
        ));
    }

    fn render_cropper_mask_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.add_space(6.0);
        let Some(selection) = self.cropper.selection else {
            page_subtle_card(ui, |ui| {
                ui.label(
                    RichText::new(
                        "请先切回「框选模板」在画面上框选一个区域，再进行绿幕忽略区涂抹。",
                    )
                    .size(12.5)
                    .color(theme::orange()),
                );
            });
            return;
        };
        let target_short = if self.cropper.resize_to_short_side {
            self.active_display_short_side()
        } else {
            None
        };
        let source_key = (selection, target_short);
        if self.cropper.mask_editor.is_none() || self.cropper.mask_source_key != Some(source_key) {
            let built = self.cropper.frame.as_ref().map(|frame| {
                TemplateMaskEditor::from_cropped_rgba(
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    selection,
                    target_short,
                )
            });
            match built {
                Some(Ok(editor)) => {
                    self.cropper.mask_editor = Some(editor);
                    self.cropper.mask_source_key = Some(source_key);
                    self.cropper.mask_texture = None;
                    self.cropper.mask_last_pos = None;
                }
                Some(Err(err)) => {
                    self.push_log(LogLevel::Error, "取图", err.clone());
                    self.set_toast(LogLevel::Error, err);
                    return;
                }
                None => return,
            }
        }
        if self.cropper.mask_texture.is_none() {
            self.refresh_mask_texture(&ctx);
        }

        let (editor_w, editor_h, has_mask, can_undo, can_redo) =
            match self.cropper.mask_editor.as_ref() {
                Some(editor) => (
                    editor.width(),
                    editor.height(),
                    editor.has_mask(),
                    editor.can_undo(),
                    editor.can_redo(),
                ),
                None => return,
            };
        let mut reset_crop = false;
        let mut mask_changed = false;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("绿幕忽略区涂抹").size(13.5).strong());
            status_pill(
                ui,
                if has_mask {
                    "已启用 green_mask"
                } else {
                    "尚未涂抹"
                },
                if has_mask {
                    theme::green()
                } else {
                    theme::tertiary_label()
                },
            );
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .selectable_label(!self.cropper.mask_erase_mode, "涂抹忽略区 (纯绿)")
                .clicked()
            {
                self.cropper.mask_erase_mode = false;
            }
            if ui
                .selectable_label(self.cropper.mask_erase_mode, "橡皮擦 (恢复)")
                .clicked()
            {
                self.cropper.mask_erase_mode = true;
            }
            ui.add_space(10.0);
            ui.label(
                RichText::new("笔刷半径")
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            ui.add(egui::Slider::new(&mut self.cropper.mask_brush_radius, 1..=24).suffix(" px"));
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(can_undo, theme::secondary_button("撤销"))
                .clicked()
                && let Some(editor) = self.cropper.mask_editor.as_mut()
            {
                editor.undo();
                mask_changed = true;
            }
            if ui
                .add_enabled(can_redo, theme::secondary_button("重做"))
                .clicked()
                && let Some(editor) = self.cropper.mask_editor.as_mut()
            {
                editor.redo();
                mask_changed = true;
            }
            if ui
                .add_enabled(has_mask, theme::secondary_button("反选"))
                .clicked()
                && let Some(editor) = self.cropper.mask_editor.as_mut()
            {
                editor.invert_mask();
                mask_changed = true;
            }
            if ui
                .add_enabled(has_mask, theme::secondary_button("清空"))
                .clicked()
                && let Some(editor) = self.cropper.mask_editor.as_mut()
            {
                editor.clear_mask();
                mask_changed = true;
            }
            if ui
                .add(theme::secondary_button("重置裁剪"))
                .on_hover_text("丢弃当前涂抹，重新按框选区域生成空白蒙版")
                .clicked()
            {
                reset_crop = true;
            }
        });

        // Nearest-neighbour zoomable painting canvas.
        ui.add_space(6.0);
        let zoom = (CROPPER_MASK_CANVAS_MAX.x / editor_w.max(1) as f32)
            .min(CROPPER_MASK_CANVAS_MAX.y / editor_h.max(1) as f32)
            .clamp(0.1, 8.0);
        let display = Vec2::new(
            (editor_w.max(1) as f32 * zoom).max(24.0),
            (editor_h.max(1) as f32 * zoom).max(24.0),
        );
        let (row_rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), display.y + 8.0),
            Sense::hover(),
        );
        let mask_rect = egui::Rect::from_center_size(row_rect.center(), display);
        let resp = ui.interact(
            mask_rect,
            ui.id().with("maa5771-cropper-mask-canvas"),
            Sense::click_and_drag(),
        );
        let painter = ui.painter().with_clip_rect(mask_rect);
        painter.rect_filled(mask_rect, 4.0, Color32::from_black_alpha(150));
        if let Some(texture) = self.cropper.mask_texture.as_ref() {
            painter.image(
                texture.id(),
                mask_rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        painter.rect_stroke(
            mask_rect,
            4.0,
            Stroke::new(1.0, theme::separator()),
            egui::StrokeKind::Inside,
        );

        let scale_x = (mask_rect.width() / editor_w.max(1) as f32).max(f32::EPSILON);
        let scale_y = (mask_rect.height() / editor_h.max(1) as f32).max(f32::EPSILON);
        let to_mask = |pos: egui::Pos2| -> (i32, i32) {
            (
                ((pos.x - mask_rect.min.x) / scale_x).floor() as i32,
                ((pos.y - mask_rect.min.y) / scale_y).floor() as i32,
            )
        };
        let radius = self.cropper.mask_brush_radius;
        let paint_masked = !self.cropper.mask_erase_mode;
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if resp.drag_started()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let (x, y) = to_mask(pos);
            if let Some(editor) = self.cropper.mask_editor.as_mut() {
                editor.begin_stroke();
                editor.paint_point(x, y, radius, paint_masked);
            }
            self.cropper.mask_last_pos = Some((x, y));
            mask_changed = true;
        } else if resp.dragged()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let (x, y) = to_mask(pos);
            let (last_x, last_y) = self.cropper.mask_last_pos.unwrap_or((x, y));
            if let Some(editor) = self.cropper.mask_editor.as_mut() {
                editor.paint_line(
                    last_x as f32,
                    last_y as f32,
                    x as f32,
                    y as f32,
                    radius,
                    paint_masked,
                );
            }
            self.cropper.mask_last_pos = Some((x, y));
            mask_changed = true;
        }
        if resp.drag_stopped() {
            if let Some(editor) = self.cropper.mask_editor.as_mut() {
                editor.end_stroke();
            }
            self.cropper.mask_last_pos = None;
            mask_changed = true;
        }
        if resp.clicked()
            && let Some(pos) = resp.interact_pointer_pos()
        {
            let (x, y) = to_mask(pos);
            if let Some(editor) = self.cropper.mask_editor.as_mut() {
                editor.begin_stroke();
                editor.paint_point(x, y, radius, paint_masked);
                editor.end_stroke();
            }
            mask_changed = true;
        }

        if mask_changed {
            self.refresh_mask_texture(&ctx);
        }
        if reset_crop {
            self.cropper.mask_editor = None;
            self.cropper.mask_source_key = None;
            self.cropper.mask_texture = None;
            self.set_toast(LogLevel::Info, "已重置绿幕涂抹");
        }

        let masked_pixels = self
            .cropper
            .mask_editor
            .as_ref()
            .map(TemplateMaskEditor::masked_pixel_count)
            .unwrap_or(0);
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "模板尺寸 {editor_w}×{editor_h} · 已涂抹 {masked_pixels} 像素（保存时自动启用 green_mask）"
            ))
            .size(11.5)
            .color(theme::secondary_label()),
        );
    }

    fn refresh_color_overlay(&mut self, ctx: &egui::Context) {
        if !self.cropper.color_show_overlay {
            self.cropper.color_overlay_texture = None;
            self.cropper.color_overlay_preview = None;
            self.cropper.color_overlay_dirty = true;
            return;
        }
        if !self.cropper.color_overlay_dirty && self.cropper.color_overlay_texture.is_some() {
            return;
        }
        let target_short = if self.cropper.resize_to_short_side {
            self.active_display_short_side()
        } else {
            None
        };
        let method = self.cropper.color_method;
        let lower = self.cropper.color_lower.clone();
        let upper = self.cropper.color_upper.clone();
        let Some(frame) = self.cropper.frame.as_ref() else {
            return;
        };
        let roi = if self.cropper.include_roi {
            self.cropper
                .selection
                .map(|sel| sel.expanded(self.cropper.roi_padding, frame.width, frame.height))
        } else {
            None
        };
        let Some(preview) = cropper::compute_color_match_overlay(
            &frame.rgba,
            frame.width,
            frame.height,
            roi,
            method,
            &lower,
            &upper,
            target_short,
        ) else {
            return;
        };
        let size = [preview.width as usize, preview.height as usize];
        let color = egui::ColorImage::from_rgba_unmultiplied(size, &preview.overlay_rgba);
        self.cropper.color_overlay_texture =
            Some(ctx.load_texture("maa5771-color-overlay", color, egui::TextureOptions::LINEAR));
        self.cropper.color_overlay_preview = Some(preview);
        self.cropper.color_overlay_dirty = false;
    }

    fn apply_color_sample(&mut self, request: ColorSampleRequest) {
        let method = self.cropper.color_method;
        let tolerance = self.cropper.color_tolerance.clone();
        let sample = {
            let Some(frame) = self.cropper.frame.as_ref() else {
                return;
            };
            match request {
                ColorSampleRequest::Pixel(x, y) => cropper::sample_color_pixel(
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    x,
                    y,
                    method,
                    &tolerance,
                ),
                ColorSampleRequest::Rect(rect) => cropper::sample_color_rect(
                    &frame.rgba,
                    frame.width,
                    frame.height,
                    rect,
                    method,
                    &tolerance,
                ),
            }
        };
        let Some(sample) = sample else {
            self.set_toast(LogLevel::Warning, "取色失败：该位置不在画面范围内");
            return;
        };
        self.cropper.color_lower = sample.lower;
        self.cropper.color_upper = sample.upper;
        self.cropper.color_sample_rgb = Some(sample.mean_rgb);
        self.cropper.color_sample_pixels = sample.sample_pixels;
        self.cropper.normalize_color_channels();
        self.cropper.mark_color_overlay_dirty();
    }

    /// ROI (scaled to the controller's short side when enabled) used by both snippets and tests.
    fn cropper_computed_roi(
        &self,
        frame_w: u32,
        frame_h: u32,
        selection: PixelRect,
        short_side: Option<u32>,
    ) -> Option<[i32; 4]> {
        if !self.cropper.include_roi {
            return None;
        }
        let expanded = selection.expanded(self.cropper.roi_padding, frame_w, frame_h);
        let scaled = if self.cropper.resize_to_short_side {
            short_side
                .map(|target| expanded.scaled_to_short_side(frame_w, frame_h, target))
                .unwrap_or(expanded)
        } else {
            expanded
        };
        Some(scaled.as_array().map(|value| value as i32))
    }

    fn render_cropper_color_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Some((frame_w, frame_h)) = self.cropper.frame.as_ref().map(|f| (f.width, f.height))
        else {
            return;
        };
        let short_side = self.active_display_short_side();
        ui.add_space(6.0);

        let mut method = self.cropper.color_method;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("色彩空间")
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            for candidate in ColorSpaceMethod::ALL {
                if ui
                    .selectable_label(*candidate == method, candidate.label())
                    .clicked()
                {
                    method = *candidate;
                }
            }
        });
        if method != self.cropper.color_method {
            self.cropper.color_method = method;
            self.cropper.color_tolerance = method.default_tolerance();
            let channels = method.channel_names().len();
            self.cropper.color_lower = vec![0; channels];
            self.cropper.color_upper = method.channel_max().to_vec();
            self.cropper.normalize_color_channels();
            self.cropper.mark_color_overlay_dirty();
        }
        let method = self.cropper.color_method;
        self.cropper.normalize_color_channels();

        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let (swatch_rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            match self.cropper.color_sample_rgb {
                Some([r, g, b]) => {
                    ui.painter()
                        .rect_filled(swatch_rect, 4.0, Color32::from_rgb(r, g, b));
                    ui.painter().rect_stroke(
                        swatch_rect,
                        4.0,
                        Stroke::new(1.0, theme::separator()),
                        egui::StrokeKind::Inside,
                    );
                    ui.label(
                        RichText::new(format!("采样 #{r:02X}{g:02X}{b:02X}"))
                            .monospace()
                            .size(11.5)
                            .color(theme::secondary_label()),
                    );
                    if self.cropper.color_sample_pixels > 1 {
                        ui.label(
                            RichText::new(format!(
                                "· {} 像素平均",
                                self.cropper.color_sample_pixels
                            ))
                            .size(11.0)
                            .color(theme::tertiary_label()),
                        );
                    }
                }
                None => {
                    ui.painter().rect_stroke(
                        swatch_rect,
                        4.0,
                        Stroke::new(1.0, theme::separator()),
                        egui::StrokeKind::Inside,
                    );
                    ui.label(
                        RichText::new("尚未取色：点击画面取单像素，拖拽取区域平均色")
                            .size(11.5)
                            .color(theme::tertiary_label()),
                    );
                }
            }
        });

        let channels = method.channel_names().len();
        let maxima = method.channel_max();
        self.cropper.normalize_color_channels();
        let mut bounds_changed = false;
        egui::Grid::new("maa5771-color-bounds")
            .num_columns(4)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label(
                    RichText::new("通道")
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
                ui.label(
                    RichText::new("lower")
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
                ui.label(
                    RichText::new("upper")
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
                ui.label(
                    RichText::new("容差")
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
                ui.end_row();
                for index in 0..channels {
                    let max = maxima.get(index).copied().unwrap_or(255);
                    let name = method.channel_names().get(index).copied().unwrap_or("ch");
                    ui.label(RichText::new(name).size(12.0));
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.cropper.color_lower[index])
                                .range(0..=max),
                        )
                        .changed()
                    {
                        bounds_changed = true;
                    }
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.cropper.color_upper[index])
                                .range(0..=max),
                        )
                        .changed()
                    {
                        bounds_changed = true;
                    }
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.cropper.color_tolerance[index])
                                .range(0..=max),
                        )
                        .changed()
                    {
                        bounds_changed = true;
                    }
                    ui.end_row();
                }
            });
        if bounds_changed {
            self.cropper.mark_color_overlay_dirty();
        }

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("命中像素阈值 count")
                    .size(12.0)
                    .color(theme::secondary_label()),
            );
            ui.add(egui::DragValue::new(&mut self.cropper.color_count).range(1..=999_999));
            if ui
                .checkbox(&mut self.cropper.color_connected, "connected 连通域")
                .changed()
            {
                self.cropper.mark_color_overlay_dirty();
            }
            if ui
                .checkbox(&mut self.cropper.include_roi, "限定框选 ROI")
                .changed()
            {
                self.cropper.mark_color_overlay_dirty();
            }
            if ui
                .checkbox(&mut self.cropper.color_show_overlay, "实时高亮命中区域")
                .changed()
            {
                self.cropper.mark_color_overlay_dirty();
            }
        });

        if let Some(preview) = self.cropper.color_overlay_preview.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "命中 {} px（缩放估算 {} px）",
                        preview.matched_pixels, preview.scaled_matched_pixels
                    ))
                    .size(11.5)
                    .color(theme::secondary_label()),
                );
                if ui
                    .add(theme::secondary_button(format!(
                        "采用建议 count ({})",
                        preview.suggested_count
                    )))
                    .clicked()
                {
                    self.cropper.color_count = preview.suggested_count.max(1);
                }
            });
        }

        let roi_pixels = self.cropper.selection.map(|selection| {
            let expanded = selection.expanded(self.cropper.roi_padding, frame_w, frame_h);
            if self.cropper.resize_to_short_side {
                short_side
                    .map(|target| expanded.scaled_to_short_side(frame_w, frame_h, target))
                    .unwrap_or(expanded)
            } else {
                expanded
            }
        });
        let computed_roi = match self.cropper.selection {
            Some(selection) => self.cropper_computed_roi(frame_w, frame_h, selection, short_side),
            None => None,
        };
        let count = self.cropper.color_count.max(1);
        let connected = self.cropper.color_connected;
        let bound_roi = if self.cropper.include_roi {
            roi_pixels
        } else {
            None
        };
        let mut snippet = cropper::format_color_match_snippet(
            &self.cropper.node_name,
            method,
            &self.cropper.color_lower,
            &self.cropper.color_upper,
            count,
            bound_roi,
            connected,
        );

        ui.add_space(6.0);
        let return_target = self.cropper.return_target.clone();
        let mut write_back = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add(theme::secondary_button("复制 ColorMatch JSON"))
                .clicked()
            {
                ctx.copy_text(snippet.clone());
                self.set_toast(LogLevel::Success, "已复制 ColorMatch JSON 到剪贴板");
            }
            if let Some(target) = &return_target {
                if ui
                    .add(theme::primary_button("写回流程 (ColorMatch)"))
                    .clicked()
                {
                    write_back = true;
                }
                ui.label(
                    RichText::new(format!("将写入步骤「{}」", target.step_label))
                        .size(11.5)
                        .color(theme::secondary_label()),
                );
            }
        });

        ui.add_space(6.0);
        ui.add(
            egui::TextEdit::multiline(&mut snippet)
                .font(egui::TextStyle::Monospace)
                .desired_width(f32::INFINITY)
                .desired_rows(7)
                .interactive(false),
        );

        if write_back && let Some(target) = return_target {
            self.ensure_flow_workspace_loaded();
            self.flow_ui.push_undo_snapshot();
            let lower = self.cropper.color_lower.clone();
            let upper = self.cropper.color_upper.clone();
            let applied = self.flow_ui.workspace.as_mut().is_some_and(|ws| {
                ws.apply_color_match(
                    &target.node_name,
                    method.cv_code(),
                    lower,
                    upper,
                    count,
                    computed_roi,
                    connected,
                )
            });
            if applied {
                self.flow_ui.expanded_nodes.insert(target.node_name.clone());
                self.save_flow_workspace_and_reload();
                self.cropper.return_target = None;
                self.active_tab = AppTab::Flow;
                self.set_toast(
                    LogLevel::Success,
                    format!("已写回 ColorMatch 到步骤「{}」", target.step_label),
                );
            } else {
                self.refresh_cropper_assets();
                self.set_toast(
                    LogLevel::Warning,
                    format!("未找到节点 {}（可能已被重命名或删除）", target.node_name),
                );
            }
        }
    }

    /// Save the cropped (or masked) template PNG and optionally write it back into the flow node.
    fn save_cropper_template(
        &mut self,
        image_root: &Path,
        short_side: Option<u32>,
        write_back: bool,
    ) {
        let Some(selection) = self.cropper.selection else {
            self.set_toast(LogLevel::Warning, "请先在画面上框选模板区域");
            return;
        };
        let Some((frame_w, frame_h)) = self.cropper.frame.as_ref().map(|f| (f.width, f.height))
        else {
            self.set_toast(LogLevel::Warning, "请先载入或截取一张画面");
            return;
        };
        let target_short = if self.cropper.resize_to_short_side {
            short_side
        } else {
            None
        };
        let uses_mask = self.cropper.mask_source_key == Some((selection, target_short))
            && self
                .cropper
                .mask_editor
                .as_ref()
                .is_some_and(|e| e.has_mask());
        let rel_input = self.cropper.target_rel_path.clone();
        // Borrow the frame / mask editor only inside this block so later `&mut self` calls are free.
        let saved = {
            let masked_editor = if uses_mask {
                self.cropper.mask_editor.as_ref().filter(|e| e.has_mask())
            } else {
                None
            };
            match (masked_editor, self.cropper.frame.as_ref()) {
                (Some(editor), _) => cropper::save_rgba_png(
                    image_root,
                    &rel_input,
                    editor.width(),
                    editor.height(),
                    &editor.export_rgba(),
                ),
                (None, Some(frame)) => cropper::save_cropped_png(
                    frame.width,
                    frame.height,
                    &frame.rgba,
                    selection,
                    image_root,
                    &rel_input,
                    target_short,
                ),
                (None, None) => Err("请先载入或截取一张画面".to_owned()),
            }
        };

        match saved {
            Ok((rel, dest, saved_w, saved_h)) => {
                let msg = format!("已保存 {rel} ({saved_w}×{saved_h})");
                self.cropper.last_saved_info = Some(format!("{msg} → {}", dest.display()));
                self.push_log(LogLevel::Success, "取图", msg.clone());
                if write_back {
                    let Some(target) = self.cropper.return_target.clone() else {
                        self.set_toast(LogLevel::Warning, "当前没有关联的流程步骤");
                        return;
                    };
                    let roi = self.cropper_computed_roi(frame_w, frame_h, selection, short_side);
                    let threshold = f64::from(self.cropper.threshold);
                    self.ensure_flow_workspace_loaded();
                    self.flow_ui.push_undo_snapshot();
                    let applied = self.flow_ui.workspace.as_mut().is_some_and(|ws| {
                        ws.apply_cropped_template_with_mask(
                            &target.node_name,
                            &rel,
                            roi,
                            threshold,
                            Some(uses_mask),
                        )
                    });
                    if applied {
                        self.flow_ui.expanded_nodes.insert(target.node_name.clone());
                        self.save_flow_workspace_and_reload();
                        self.cropper.return_target = None;
                        self.active_tab = AppTab::Flow;
                        self.set_toast(
                            LogLevel::Success,
                            format!("已保存 {rel} 并写回步骤「{}」", target.step_label),
                        );
                    } else {
                        self.refresh_cropper_assets();
                        self.set_toast(
                            LogLevel::Warning,
                            format!(
                                "图片已保存，但未找到节点 {}（可能已被重命名或删除）",
                                target.node_name
                            ),
                        );
                    }
                } else {
                    self.refresh_cropper_assets();
                    self.set_toast(LogLevel::Success, msg);
                    if self.runtime_state.is_ready() && !self.run_state.is_busy() {
                        self.request_load_resources();
                    }
                }
            }
            Err(err) => {
                self.push_log(LogLevel::Error, "取图", err.clone());
                self.set_toast(LogLevel::Error, err);
            }
        }
    }

    /// Build and dispatch an in-cropper recognition test for the current tool mode.
    fn request_cropper_reco_test(&mut self, request_draw: bool) {
        if self.cropper.pending_reco_test {
            return;
        }
        let Some((frame_w, frame_h)) = self.cropper.frame.as_ref().map(|f| (f.width, f.height))
        else {
            self.set_toast(LogLevel::Warning, "请先载入或截取一张画面");
            return;
        };
        let short_side = self.active_display_short_side();
        let target_short = if self.cropper.resize_to_short_side {
            short_side
        } else {
            None
        };
        let (display_short, display_long, display_raw) = self.active_display_scaling();
        let mut override_images: Vec<OverrideImageSpec> = Vec::new();

        let (reco_type, reco_param_json) = match self.cropper.tool_mode {
            CropperToolMode::ColorPicker => {
                let mut param = serde_json::Map::new();
                param.insert(
                    "method".into(),
                    serde_json::json!(self.cropper.color_method.cv_code()),
                );
                param.insert("lower".into(), serde_json::json!(self.cropper.color_lower));
                param.insert("upper".into(), serde_json::json!(self.cropper.color_upper));
                param.insert(
                    "count".into(),
                    serde_json::json!(self.cropper.color_count.max(1)),
                );
                param.insert(
                    "connected".into(),
                    serde_json::json!(self.cropper.color_connected),
                );
                let roi = match self.cropper.selection {
                    Some(selection) => {
                        self.cropper_computed_roi(frame_w, frame_h, selection, short_side)
                    }
                    None => None,
                };
                if let Some(roi) = roi {
                    param.insert("roi".into(), serde_json::json!(roi));
                }
                (
                    "ColorMatch".to_owned(),
                    serde_json::to_string(&param).unwrap_or_else(|_| "{}".to_owned()),
                )
            }
            CropperToolMode::Crop | CropperToolMode::MaskBrush => {
                let Some(selection) = self.cropper.selection else {
                    self.set_toast(LogLevel::Warning, "请先在画面上框选模板区域");
                    return;
                };
                let masked_pixels = match self.cropper.mask_source_key {
                    Some(key) if key == (selection, target_short) => {
                        self.cropper.mask_editor.as_ref().map(|editor| {
                            (
                                editor.width(),
                                editor.height(),
                                editor.export_rgba(),
                                editor.has_mask(),
                            )
                        })
                    }
                    _ => None,
                };
                let pixels = match masked_pixels {
                    Some(pixels) => pixels,
                    None => {
                        let built = self.cropper.frame.as_ref().map(|frame| {
                            TemplateMaskEditor::from_cropped_rgba(
                                &frame.rgba,
                                frame.width,
                                frame.height,
                                selection,
                                target_short,
                            )
                        });
                        match built {
                            Some(Ok(editor)) => (
                                editor.width(),
                                editor.height(),
                                editor.base_rgba().to_vec(),
                                false,
                            ),
                            Some(Err(err)) => {
                                self.push_log(LogLevel::Error, "取图", err.clone());
                                self.set_toast(LogLevel::Error, err);
                                return;
                            }
                            None => return,
                        }
                    }
                };
                let (preview_w, preview_h, rgba, has_mask) = pixels;
                let name = cropper::sanitize_relative_png_path(&self.cropper.target_rel_path)
                    .unwrap_or_else(|_| "__cropper_preview__.png".to_owned());
                let mut param = serde_json::Map::new();
                param.insert("template".into(), serde_json::json!([name.clone()]));
                param.insert(
                    "threshold".into(),
                    serde_json::json!(f64::from(self.cropper.threshold)),
                );
                param.insert("green_mask".into(), serde_json::json!(has_mask));
                if let Some(roi) =
                    self.cropper_computed_roi(frame_w, frame_h, selection, short_side)
                {
                    param.insert("roi".into(), serde_json::json!(roi));
                }
                override_images.push(OverrideImageSpec {
                    name,
                    width: preview_w,
                    height: preview_h,
                    rgba,
                });
                (
                    "TemplateMatch".to_owned(),
                    serde_json::to_string(&param).unwrap_or_else(|_| "{}".to_owned()),
                )
            }
        };

        let request_id = self.next_test_request_id;
        self.next_test_request_id = self.next_test_request_id.saturating_add(1);
        self.cropper.pending_reco_test = true;
        let node_label = if self.cropper.node_name.trim().is_empty() {
            self.cropper.target_rel_path.clone()
        } else {
            self.cropper.node_name.clone()
        };
        self.engine
            .send(EngineCommand::TestRecognition(RecognitionTestRequest {
                request_id,
                target: RecognitionTestTarget::CropperPreview,
                label: format!("取图预览 · {node_label}"),
                reco_type,
                reco_param_json,
                frame: self.cropper.frame.clone(),
                use_live_screencap: false,
                display_short_side: display_short,
                display_long_side: display_long,
                display_raw,
                resource_label: self.active_resource_label(),
                bundle_paths: self.active_bundle_paths(),
                override_images,
                request_draw,
            }));
    }

    fn render_cropper_live_test(&mut self, ui: &mut egui::Ui) {
        let mut run_test = false;
        page_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("单步识别自测").size(15.5).strong());
                status_pill(ui, self.cropper.tool_mode.label(), theme::blue());
                if self.cropper.pending_reco_test {
                    status_pill(ui, "识别中", theme::blue());
                }
            });
            ui.label(
                RichText::new(
                    "使用当前画面（含框选 / 绿幕 / 取色参数）在引擎中真实执行一次识别，不写回流程。",
                )
                .size(11.5)
                .color(theme::tertiary_label()),
            );
            ui.add_space(6.0);

            let needs_selection = self.cropper.tool_mode != CropperToolMode::ColorPicker;
            let can_test = self.runtime_state.is_ready()
                && !self.run_state.is_busy()
                && self.cropper.frame.is_some()
                && !self.cropper.pending_reco_test
                && (!needs_selection || self.cropper.selection.is_some());
            ui.horizontal_wrapped(|ui| {
                let label = if self.cropper.pending_reco_test {
                    "识别中…"
                } else {
                    "立即测试识别"
                };
                if ui
                    .add_enabled(can_test, theme::primary_button(label))
                    .clicked()
                {
                    run_test = true;
                }
                ui.checkbox(&mut self.cropper.test_request_draw, "绘制调试框");
                if !self.runtime_state.is_ready() {
                    ui.label(
                        RichText::new("引擎未就绪")
                            .size(11.5)
                            .color(theme::orange()),
                    );
                } else if self.cropper.frame.is_none() {
                    ui.label(
                        RichText::new("请先载入画面")
                            .size(11.5)
                            .color(theme::orange()),
                    );
                } else if needs_selection && self.cropper.selection.is_none() {
                    ui.label(
                        RichText::new("请先框选模板区域")
                            .size(11.5)
                            .color(theme::orange()),
                    );
                }
            });

            if self.cropper.pending_reco_test {
                ui.ctx().request_repaint_after(Duration::from_millis(120));
            }

            if let Some(result) = self.cropper.last_reco_test.clone() {
                ui.add_space(8.0);
                self.render_cropper_test_result(ui, &result);
            }
        });

        if run_test {
            let request_draw = self.cropper.test_request_draw;
            self.request_cropper_reco_test(request_draw);
        }
    }

    fn render_cropper_test_result(&mut self, ui: &mut egui::Ui, result: &RecognitionTestResult) {
        let (pill, color) = if !result.ok {
            ("错误", theme::red())
        } else if result.hit {
            ("命中", theme::green())
        } else {
            ("未命中", theme::orange())
        };
        let (scaled_w, scaled_h) = result.scaled_resolution;
        ui.horizontal_wrapped(|ui| {
            status_pill(ui, pill, color);
            ui.label(
                RichText::new(format!(
                    "{} · {} ms · 缩放 {scaled_w}×{scaled_h}",
                    result.reco_type, result.elapsed_ms
                ))
                .size(11.5)
                .color(theme::secondary_label()),
            );
        });
        if let Some(err) = &result.error {
            ui.label(RichText::new(err).size(11.5).color(theme::red()));
        }
        if result.ok {
            let mut adopt_threshold: Option<f64> = None;
            if result.reco_type.eq_ignore_ascii_case("ColorMatch") {
                ui.horizontal_wrapped(|ui| {
                    if let Some(count) = result.best_count {
                        ui.label(
                            RichText::new(format!("命中像素 {count}"))
                                .size(11.5)
                                .color(theme::secondary_label()),
                        );
                    }
                    let rect = result.box_rect;
                    ui.label(
                        RichText::new(format!(
                            "区域 [{}, {}, {}×{}]",
                            rect[0], rect[1], rect[2], rect[3]
                        ))
                        .monospace()
                        .size(11.0)
                        .color(theme::tertiary_label()),
                    );
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    if let Some(best) = result.best_score {
                        ui.label(
                            RichText::new(format!("最佳分数 {best:.4}"))
                                .size(11.5)
                                .color(theme::green()),
                        );
                    }
                    if let Some(second) = result.second_score {
                        ui.label(
                            RichText::new(format!("次佳 {second:.4}"))
                                .size(11.5)
                                .color(theme::tertiary_label()),
                        );
                    }
                    if let Some(suggested) = result.suggested_threshold
                        && ui
                            .add(theme::secondary_button(format!(
                                "采用推荐阈值 ({suggested:.2})"
                            )))
                            .clicked()
                    {
                        adopt_threshold = Some(suggested);
                    }
                });
            }
            if let Some(threshold) = adopt_threshold {
                self.cropper.threshold = (threshold as f32).clamp(0.50, 0.98);
                self.set_toast(
                    LogLevel::Success,
                    format!("阈值已更新为 {:.2}", self.cropper.threshold),
                );
            }
        }
        if result.draw_png.is_some()
            && let Some(texture) = self.cropper.last_reco_draw_tex.as_ref()
        {
            ui.add_space(4.0);
            ui.add(egui::Image::new(texture).max_height(220.0));
        }
    }

    // -----------------------------------------------------------------------
    // Tab 3: Logs
    // -----------------------------------------------------------------------

    fn render_logs_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let ctx = ui.ctx().clone();

        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("MaaFramework 事件与诊断流")
                            .size(12.0)
                            .color(theme::gold())
                            .strong(),
                    );
                    ui.label(RichText::new("运行日志").size(22.0).strong());
                    ui.label(
                        RichText::new(format!(
                            "完整底层日志与识别截图位于：{}",
                            self.paths.debug_dir().display()
                        ))
                        .size(11.5)
                        .color(theme::tertiary_label()),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Image::new(self.mascots.get(ui.ctx(), MascotId::OgierSalute))
                            .fit_to_exact_size(Vec2::splat(68.0)),
                    );
                });
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for (opt, label) in [
                    (None, "全部"),
                    (Some(LogLevel::Info), "信息"),
                    (Some(LogLevel::Success), "成功"),
                    (Some(LogLevel::Warning), "警告"),
                    (Some(LogLevel::Error), "错误"),
                ] {
                    let active = self.log_filter == opt;
                    if ui.selectable_label(active, label).clicked() {
                        self.log_filter = opt;
                    }
                }
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut self.log_search)
                        .hint_text("筛选关键词…")
                        .desired_width(180.0),
                );
                ui.checkbox(&mut self.log_auto_scroll, "自动滚底");
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(theme::secondary_button("打开 debug 目录")).clicked()
                    && let Err(e) = paths::open_in_file_manager(&self.paths.debug_dir())
                {
                    self.set_toast(LogLevel::Warning, e);
                }
                if ui.add(theme::secondary_button("复制日志")).clicked() {
                    let joined = self
                        .filtered_logs()
                        .into_iter()
                        .map(|e| {
                            format!(
                                "[{}] [{}] [{}] {}",
                                e.timestamp,
                                e.level.label(),
                                e.source,
                                e.message
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    ctx.copy_text(joined);
                    self.set_toast(LogLevel::Success, "已复制筛选后的日志");
                }
                if ui.add(theme::small_danger_button("清空")).clicked() {
                    self.logs.clear();
                }
            });
        });

        ui.add_space(12.0);

        // Recent debug screenshots from debug/on_error and debug/vision.
        let debug_entries = self.debug_images.clone();
        let mut open_debug_path: Option<PathBuf> = None;
        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("调试截图（{}）", debug_entries.len()))
                        .size(14.5)
                        .strong(),
                );
                ui.label(
                    RichText::new(
                        "自动扫描 debug/on_error 与 debug/vision，可一键送入「取图」修正模板",
                    )
                    .size(11.5)
                    .color(theme::tertiary_label()),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(theme::secondary_button("刷新截图")).clicked() {
                        self.refresh_debug_images();
                    }
                });
            });
            if !debug_entries.is_empty() {
                ui.add_space(6.0);
                for item in &debug_entries {
                    ui.horizontal_wrapped(|ui| {
                        let cat_color = if item.category == "异常截图" {
                            theme::red()
                        } else if item.category == "识别绘制" {
                            theme::blue()
                        } else {
                            theme::secondary_label()
                        };
                        status_pill(ui, item.category, cat_color);
                        ui.label(
                            RichText::new(&item.rel_path)
                                .monospace()
                                .size(11.5)
                                .color(theme::label()),
                        );
                        ui.label(
                            RichText::new(&item.modified_label)
                                .monospace()
                                .size(11.0)
                                .color(theme::tertiary_label()),
                        );
                        if ui.small_button("送去取图").clicked() {
                            open_debug_path = Some(item.path.clone());
                        }
                    });
                }
            }
        });
        if let Some(path) = open_debug_path {
            self.active_tab = AppTab::Cropper;
            self.open_local_screenshot(&ctx, &path);
        }

        ui.add_space(12.0);

        let entries: Vec<LogEntry> = self.filtered_logs().into_iter().cloned().collect();
        theme::card().show(ui, |ui| {
            if entries.is_empty() {
                ui.vertical_centered(|ui| {
                    ui.add_space(24.0);
                    ui.add(
                        egui::Image::new(self.mascots.get(ui.ctx(), MascotId::TuruSleep))
                            .fit_to_exact_size(Vec2::splat(64.0)),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("暂无符合条件的日志记录")
                            .size(13.0)
                            .color(theme::secondary_label()),
                    );
                    ui.add_space(24.0);
                });
                return;
            }

            egui::ScrollArea::vertical()
                .id_salt("maa5771-log-list")
                .max_height(470.0)
                .stick_to_bottom(self.log_auto_scroll)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for entry in &entries {
                        let color = level_color(entry.level);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(&entry.timestamp)
                                    .monospace()
                                    .size(11.5)
                                    .color(theme::tertiary_label()),
                            );
                            ui.label(
                                RichText::new(format!("[{}]", entry.level.label()))
                                    .monospace()
                                    .size(11.5)
                                    .color(color)
                                    .strong(),
                            );
                            ui.label(
                                RichText::new(format!("[{}]", entry.source))
                                    .monospace()
                                    .size(11.5)
                                    .color(theme::secondary_label()),
                            );
                            ui.label(
                                RichText::new(&entry.message)
                                    .size(12.0)
                                    .color(theme::label()),
                            );
                        });
                        ui.add_space(2.0);
                    }
                });
        });
    }

    fn filtered_logs(&self) -> Vec<&LogEntry> {
        let needle = self.log_search.trim().to_ascii_lowercase();
        self.logs
            .iter()
            .filter(|e| self.log_filter.is_none_or(|f| e.level == f))
            .filter(|e| {
                needle.is_empty()
                    || e.message.to_ascii_lowercase().contains(&needle)
                    || e.source.to_ascii_lowercase().contains(&needle)
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Tab 4: Settings
    // -----------------------------------------------------------------------

    fn render_settings_page(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let mut dirty = false;
        let mut apply_debug_opts = false;
        let mut reload_runtime = false;
        let mut apply_inference = false;
        let mut reload_resources = false;

        theme::card().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("外观、立绘、Win32 与引擎设置")
                            .size(12.0)
                            .color(theme::gold())
                            .strong(),
                    );
                    ui.label(RichText::new("设置").size(22.0).strong());
                    ui.label(
                        RichText::new("所有更改会自动保存到 config/config.json。")
                            .size(12.0)
                            .color(theme::secondary_label()),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Image::new(self.mascots.get(ui.ctx(), MascotId::KeeperMe))
                            .fit_to_exact_size(Vec2::splat(68.0)),
                    );
                });
            });
        });

        ui.add_space(12.0);

        // Theme & skin card.
        page_card(ui, |ui| {
            ui.label(
                RichText::new("主题配色（4 套内置皮肤）")
                    .size(15.5)
                    .strong(),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                for skin in &theme::SKINS {
                    let selected = self.config.ui.skin_id == skin.id;
                    let pal = if self.applied_dark {
                        skin.dark
                    } else {
                        skin.light
                    };
                    let frame = egui::Frame::new()
                        .fill(pal.surface)
                        .stroke(Stroke::new(
                            if selected { 2.0 } else { 1.0 },
                            if selected { pal.gold } else { pal.separator },
                        ))
                        .corner_radius(12.0)
                        .inner_margin(egui::Margin::symmetric(12, 8));
                    let resp = frame
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                for swatch in [pal.blue, pal.gold, pal.background] {
                                    let (r, _) =
                                        ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                    ui.painter().circle_filled(r.center(), 5.5, swatch);
                                }
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(skin.name)
                                        .size(12.5)
                                        .color(pal.label)
                                        .strong(),
                                );
                            });
                        })
                        .response
                        .interact(Sense::click());
                    if resp.clicked() {
                        self.config.ui.skin_id = skin.id.to_owned();
                        dirty = true;
                    }
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if theme::switch(ui, &mut self.config.ui.follow_system_dark).changed() {
                    dirty = true;
                }
                ui.label("跟随系统深浅色");
                ui.add_space(18.0);
                ui.add_enabled_ui(!self.config.ui.follow_system_dark, |ui| {
                    if theme::switch(ui, &mut self.config.ui.dark_mode).changed() {
                        dirty = true;
                    }
                    ui.label("深色模式");
                });
                ui.add_space(18.0);
                if theme::switch(ui, &mut self.config.ui.native_titlebar).changed() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::Decorations(
                            self.config.ui.native_titlebar,
                        ));
                    dirty = true;
                }
                ui.label("使用系统原生标题栏");
            });
        });

        ui.add_space(12.0);

        // Background portrait card.
        page_card(ui, |ui| {
            ui.label(
                RichText::new("侧边角色立绘（12 张内置卡面）")
                    .size(15.5)
                    .strong(),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if theme::switch(ui, &mut self.config.ui.show_portrait).changed() {
                    dirty = true;
                }
                ui.label("显示侧边立绘");
                ui.add_space(14.0);
                ui.add_enabled_ui(self.config.ui.show_portrait, |ui| {
                    ui.label(RichText::new("位置").color(theme::secondary_label()));
                    if ui
                        .selectable_label(self.config.ui.portrait_left, "左侧")
                        .clicked()
                    {
                        self.config.ui.portrait_left = true;
                        dirty = true;
                    }
                    if ui
                        .selectable_label(!self.config.ui.portrait_left, "右侧")
                        .clicked()
                    {
                        self.config.ui.portrait_left = false;
                        dirty = true;
                    }
                    ui.add_space(14.0);
                    ui.label(RichText::new("显色强度").color(theme::secondary_label()));
                    for s in PortraitStrength::ALL {
                        if ui
                            .selectable_label(self.config.ui.portrait_strength == s, s.label())
                            .clicked()
                        {
                            self.config.ui.portrait_strength = s;
                            dirty = true;
                        }
                    }
                });
            });

            let count = self.background_art.len();
            if count > 0 {
                ui.add_space(8.0);
                let current_id = self
                    .background_art
                    .id(self.portrait_index)
                    .unwrap_or_default()
                    .to_owned();
                let ids: Vec<String> = self
                    .background_art
                    .ids()
                    .into_iter()
                    .map(str::to_owned)
                    .collect();

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("当前角色").color(theme::secondary_label()));
                    egui::ComboBox::from_id_salt("settings-portrait-picker")
                        .selected_text(format_portrait_label(&current_id))
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for (i, id) in ids.iter().enumerate() {
                                if ui
                                    .selectable_label(
                                        i == self.portrait_index,
                                        format_portrait_label(id),
                                    )
                                    .clicked()
                                {
                                    self.portrait_index = i;
                                    self.config.ui.portrait_id = id.clone();
                                    dirty = true;
                                }
                            }
                        });
                    if ui.add(theme::secondary_button("上一张")).clicked() {
                        self.portrait_index = (self.portrait_index + count - 1) % count;
                        if let Some(id) = self.background_art.id(self.portrait_index) {
                            self.config.ui.portrait_id = id.to_owned();
                        }
                        dirty = true;
                    }
                    if ui.add(theme::secondary_button("下一张")).clicked() {
                        self.portrait_index = (self.portrait_index + 1) % count;
                        if let Some(id) = self.background_art.id(self.portrait_index) {
                            self.config.ui.portrait_id = id.to_owned();
                        }
                        dirty = true;
                    }
                });
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "提示：窗口宽度 ≥ 1000 px 时会自动留出独立立绘栏，避免遮挡正文卡片。",
                )
                .size(11.5)
                .color(theme::tertiary_label()),
            );
        });

        ui.add_space(12.0);

        // Chibi emoji gallery card (retaining the beloved Morimens sticker squad).
        page_card(ui, |ui| {
            ui.label(
                RichText::new("守密人表情包小队（17 枚）")
                    .size(15.5)
                    .strong(),
            );
            ui.label(
                RichText::new(
                    "它们会随运行状态（待命 / 奔跑 / 成功 / 失败 / 急停 / 缺引擎）自动切换情绪。",
                )
                .size(11.5)
                .color(theme::tertiary_label()),
            );
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let ctx = ui.ctx().clone();
                for &(id, caption) in MascotId::ALL_LABELED {
                    let tex = self.mascots.get(&ctx, id);
                    ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(44.0)))
                        .on_hover_text(caption);
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("版权提示：内置 Q 版表情与角色立绘仅限个人同人非商用展示。")
                    .size(11.0)
                    .color(theme::tertiary_label()),
            );
        });

        ui.add_space(12.0);

        // Win32 controller method overrides.
        page_card(ui, |ui| {
            ui.label(RichText::new("Win32 控制器高级覆盖").size(15.5).strong());
            ui.label(
                RichText::new("留空时遵循 interface.json 中所选控制器预设；修改后请重新连接窗口。")
                    .size(11.5)
                    .color(theme::tertiary_label()),
            );
            ui.add_space(8.0);

            egui::Grid::new("settings-win32-grid")
                .num_columns(2)
                .spacing([14.0, 8.0])
                .show(ui, |ui| {
                    ui.label("截图方式");
                    if method_combo(
                        ui,
                        "override-screencap",
                        &mut self.config.screencap_override,
                        SCREENCAP_CHOICES,
                    ) {
                        dirty = true;
                    }
                    ui.end_row();

                    ui.label("鼠标输入");
                    if method_combo(
                        ui,
                        "override-mouse",
                        &mut self.config.mouse_override,
                        MOUSE_CHOICES,
                    ) {
                        dirty = true;
                    }
                    ui.end_row();

                    ui.label("键盘输入");
                    if method_combo(
                        ui,
                        "override-keyboard",
                        &mut self.config.keyboard_override,
                        KEYBOARD_CHOICES,
                    ) {
                        dirty = true;
                    }
                    ui.end_row();
                });
        });

        ui.add_space(12.0);

        // MaaFramework runtime & debug options.
        page_card(ui, |ui| {
            ui.label(
                RichText::new("MaaFramework 运行时与调试")
                    .size(15.5)
                    .strong(),
            );
            ui.add_space(6.0);

            match &self.runtime_state {
                RuntimeState::Ready { path, version } => {
                    ui.label(
                        RichText::new(format!("状态：已就绪 ({version})"))
                            .color(theme::green())
                            .strong(),
                    );
                    ui.label(
                        RichText::new(format!("动态库：{}", path.display()))
                            .monospace()
                            .size(11.0)
                            .color(theme::tertiary_label()),
                    );
                }
                RuntimeState::Missing { .. } => {
                    ui.label(RichText::new("状态：未找到动态库").color(theme::orange()));
                }
                RuntimeState::LoadFailed { path, error } => {
                    ui.label(
                        RichText::new(format!("状态：加载失败 ({}) — {error}", path.display()))
                            .color(theme::red()),
                    );
                }
                RuntimeState::NotChecked => {
                    ui.label(RichText::new("状态：尚未检测").color(theme::tertiary_label()));
                }
            }

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label("自定义引擎路径");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut self.config.custom_runtime_path)
                            .hint_text("留空自动搜索 runtime/ 与 MAA_SDK_PATH")
                            .desired_width(320.0),
                    )
                    .changed()
                {
                    dirty = true;
                }
                if ui
                    .add_enabled(
                        !self.run_state.is_busy(),
                        theme::secondary_button("保存并检测"),
                    )
                    .clicked()
                {
                    dirty = true;
                    reload_runtime = true;
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if theme::switch(ui, &mut self.config.debug_save_on_error).changed() {
                    dirty = true;
                    apply_debug_opts = true;
                }
                ui.label("识别/执行出错时保存截图（SaveOnError）");
                ui.add_space(16.0);
                if theme::switch(ui, &mut self.config.debug_save_draw).changed() {
                    dirty = true;
                    apply_debug_opts = true;
                }
                ui.label("保存每步识别标注图（SaveDraw，较占磁盘）");
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(
                RichText::new("推理加速后端 (Execution Provider)")
                    .size(13.5)
                    .strong(),
            );
            ui.label(
                RichText::new("MaaFramework 在加载资源时据此初始化 ONNX Runtime 执行提供器。")
                    .size(11.5)
                    .color(theme::tertiary_label()),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for backend in InferenceBackend::ALL {
                    let selected = self.config.inference_backend == *backend;
                    let button =
                        egui::Button::new(RichText::new(backend.short_label()).size(12.0).color(
                            if selected {
                                Color32::WHITE
                            } else {
                                theme::secondary_label()
                            },
                        ))
                        .fill(if selected {
                            theme::blue()
                        } else {
                            theme::control_fill()
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if selected {
                                theme::blue()
                            } else {
                                theme::separator()
                            },
                        ))
                        .corner_radius(10.0)
                        .min_size(Vec2::new(84.0, 28.0));
                    if ui
                        .add(button)
                        .on_hover_text(backend.description())
                        .clicked()
                        && !selected
                    {
                        self.config.inference_backend = *backend;
                        dirty = true;
                        apply_inference = true;
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(self.config.inference_backend.description())
                    .size(11.5)
                    .color(theme::secondary_label()),
            );
            if self.config.inference_backend.needs_device_id() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("GPU 设备编号");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.config.inference_device_id).range(0..=8),
                        )
                        .changed()
                    {
                        dirty = true;
                        apply_inference = true;
                    }
                    ui.label(
                        RichText::new("（0 为默认设备，多显卡时按系统枚举顺序选择）")
                            .size(11.0)
                            .color(theme::tertiary_label()),
                    );
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("切换后端后会自动生效（如资源已加载，将在下次重载资源时应用）")
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
                if ui
                    .add_enabled(
                        self.runtime_state.is_ready() && !self.run_state.is_busy(),
                        theme::secondary_button("立即重载资源"),
                    )
                    .clicked()
                {
                    dirty = true;
                    apply_inference = true;
                    reload_resources = true;
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                for (label, path) in [
                    ("打开项目根目录", self.paths.root.clone()),
                    ("打开 runtime 目录", self.paths.runtime_dir()),
                    ("打开 debug 目录", self.paths.debug_dir()),
                    (
                        "打开 config 目录",
                        self.paths
                            .config_path()
                            .parent()
                            .unwrap_or(&self.paths.root)
                            .to_path_buf(),
                    ),
                ] {
                    if ui.add(theme::secondary_button(label)).clicked()
                        && let Err(e) = paths::open_in_file_manager(&path)
                    {
                        self.set_toast(LogLevel::Warning, e);
                    }
                }
            });
        });

        ui.add_space(12.0);

        // About & license card.
        page_subtle_card(ui, |ui| {
            let pkg_ver = env!("CARGO_PKG_VERSION");
            ui.label(
                RichText::new(format!(
                    "Maa5771 v{pkg_ver} · MIT 开源壳层 + MaaFramework v6 (LGPL-3.0 动态链接)"
                ))
                .size(12.5)
                .strong(),
            );
            if let Some(manifest) = &self.manifest
                && let Some(desc) = &manifest.description
            {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(desc)
                        .size(11.5)
                        .color(theme::secondary_label()),
                );
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "说明：采用 maa-framework 2.0 dynamic 模式按需加载官方动态库，可自由替换 runtime/ 下的 MaaFramework 版本。",
                )
                .size(11.0)
                .color(theme::tertiary_label()),
            );
        });

        if dirty {
            self.mark_dirty();
        }
        if apply_inference {
            self.apply_inference_backend();
            if reload_resources {
                self.request_load_resources();
                self.set_toast(
                    LogLevel::Info,
                    format!(
                        "已切换推理后端为 {}，正在重载资源",
                        self.config.inference_backend.short_label()
                    ),
                );
            }
        }
        if apply_debug_opts && self.runtime_state.is_ready() {
            self.engine.send(EngineCommand::ApplyDebugOptions {
                save_draw: self.config.debug_save_draw,
                save_on_error: self.config.debug_save_on_error,
            });
        }
        if reload_runtime {
            self.flush_config_if_dirty(true);
            self.pending_auto_load_resource = true;
            self.request_init_runtime();
        }
    }

    fn render_toast(&mut self, ctx: &egui::Context) {
        let Some(toast) = self.toast.clone() else {
            return;
        };
        if Instant::now() >= toast.expires_at {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let accent = level_color(toast.level);
        egui::Area::new(egui::Id::new("maa5771-toast"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -78.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::surface())
                    .stroke(Stroke::new(1.2, accent.gamma_multiply(0.75)))
                    .corner_radius(14.0)
                    .shadow(theme::window_shadow())
                    .inner_margin(egui::Margin::symmetric(16, 9))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("●").size(10.0).color(accent));
                            ui.label(
                                RichText::new(&toast.message)
                                    .size(12.5)
                                    .color(theme::label()),
                            );
                        });
                    });
            });
    }
}

impl eframe::App for Maa5771App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.pending_deferred_init && self.rendered_first_frame {
            self.pending_deferred_init = false;
            theme::spawn_system_font_loader(ctx.clone());
            self.refresh_cropper_assets();
            self.refresh_debug_images();
            self.request_init_runtime();
        }
        self.sync_theme(ctx);
        self.process_engine_events(ctx);
        self.drain_file_picker(ctx);
        self.flush_config_if_dirty(false);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.render(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.flush_config_if_dirty(true);
        if self.run_state.is_busy() {
            self.engine.request_stop();
        }
    }
}

// ---------------------------------------------------------------------------
// Option rendering (supports select, switch, checkbox, input + nested case options)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn render_option_list(
    ui: &mut egui::Ui,
    scope_id: &str,
    manifest: &InterfaceManifest,
    option_keys: &[String],
    ctrl_name: &str,
    res_name: &str,
    values: &mut BTreeMap<String, OptionValue>,
    depth: usize,
) -> bool {
    if depth >= MAX_OPTION_DEPTH {
        return false;
    }
    let mut changed = false;
    for key in option_keys {
        let Some(def) = manifest.option.get(key) else {
            continue;
        };
        if !def.applies_to(ctrl_name, res_name) {
            continue;
        }
        let val = values
            .entry(key.clone())
            .or_insert_with(|| def.default_value())
            .clone();
        let (next_val, did_change, nested_keys) = render_single_option(ui, scope_id, key, def, val);
        if did_change {
            values.insert(key.clone(), next_val);
            changed = true;
        }
        if !nested_keys.is_empty() {
            ui.indent((scope_id, key, depth), |ui| {
                if render_option_list(
                    ui,
                    &format!("{scope_id}.{key}"),
                    manifest,
                    &nested_keys,
                    ctrl_name,
                    res_name,
                    values,
                    depth + 1,
                ) {
                    changed = true;
                }
            });
        }
        ui.add_space(4.0);
    }
    changed
}

fn render_single_option(
    ui: &mut egui::Ui,
    scope_id: &str,
    key: &str,
    def: &OptionDef,
    current: OptionValue,
) -> (OptionValue, bool, Vec<String>) {
    let mut changed = false;
    let mut nested = Vec::new();
    let label = def.display_name(key);

    match def.kind.as_str() {
        "switch" => {
            let first = def.cases.first().map(|c| c.name.as_str()).unwrap_or("yes");
            let second = def.cases.get(1).map(|c| c.name.as_str()).unwrap_or("no");
            let mut cur_name = match current {
                OptionValue::Single(s) => s,
                _ => match def.default_value() {
                    OptionValue::Single(s) => s,
                    _ => first.to_owned(),
                },
            };
            let is_on_is_first = first.eq_ignore_ascii_case("yes")
                || first.eq_ignore_ascii_case("on")
                || first.eq_ignore_ascii_case("true")
                || !(second.eq_ignore_ascii_case("yes")
                    || second.eq_ignore_ascii_case("on")
                    || second.eq_ignore_ascii_case("true"));
            let (on_name, off_name) = if is_on_is_first {
                (first, second)
            } else {
                (second, first)
            };
            let mut flag = cur_name == on_name;
            ui.horizontal_wrapped(|ui| {
                if theme::switch(ui, &mut flag).changed() {
                    cur_name = if flag { on_name } else { off_name }.to_owned();
                    changed = true;
                }
                ui.label(RichText::new(label).size(12.5));
                if let Some(case) = def.cases.iter().find(|c| c.name == cur_name) {
                    ui.label(
                        RichText::new(format!("（{}）", case.display_name()))
                            .size(11.5)
                            .color(theme::tertiary_label()),
                    );
                    nested.extend(case.option.iter().cloned());
                }
            });
            if let Some(desc) = &def.description {
                ui.label(
                    RichText::new(desc)
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
            }
            (OptionValue::Single(cur_name), changed, nested)
        }
        "checkbox" => {
            let mut selected = match current {
                OptionValue::Multi(v) => v,
                _ => match def.default_value() {
                    OptionValue::Multi(v) => v,
                    _ => Vec::new(),
                },
            };
            ui.label(RichText::new(label).size(12.5));
            if let Some(desc) = &def.description {
                ui.label(
                    RichText::new(desc)
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
            }
            ui.horizontal_wrapped(|ui| {
                for case in &def.cases {
                    let mut checked = selected.iter().any(|s| s == &case.name);
                    if ui.checkbox(&mut checked, case.display_name()).changed() {
                        if checked {
                            if !selected.contains(&case.name) {
                                selected.push(case.name.clone());
                            }
                        } else {
                            selected.retain(|s| s != &case.name);
                        }
                        changed = true;
                    }
                    if checked {
                        nested.extend(case.option.iter().cloned());
                    }
                }
            });
            if let Some(min) = def.min_count
                && selected.len() < min
            {
                ui.label(
                    RichText::new(format!("至少选择 {min} 项"))
                        .size(11.0)
                        .color(theme::red()),
                );
            }
            if let Some(max) = def.max_count
                && selected.len() > max
            {
                ui.label(
                    RichText::new(format!("最多选择 {max} 项"))
                        .size(11.0)
                        .color(theme::red()),
                );
            }
            (OptionValue::Multi(selected), changed, nested)
        }
        "input" => {
            let mut map = match current {
                OptionValue::Inputs(m) => m,
                _ => match def.default_value() {
                    OptionValue::Inputs(m) => m,
                    _ => BTreeMap::new(),
                },
            };
            ui.label(RichText::new(label).size(12.5));
            if let Some(desc) = &def.description {
                ui.label(
                    RichText::new(desc)
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
            }
            for item in &def.inputs {
                let entry = map
                    .entry(item.name.clone())
                    .or_insert_with(|| item.default.clone().unwrap_or_default());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(item.display_name())
                            .size(12.0)
                            .color(theme::secondary_label()),
                    );
                    let mut edit = egui::TextEdit::singleline(entry).desired_width(180.0);
                    if item.password {
                        edit = edit.password(true);
                    }
                    if ui.add(edit).changed() {
                        changed = true;
                    }
                    if let Some(pattern) = &item.verify
                        && let Ok(re) = Regex::new(pattern)
                        && !re.is_match(entry)
                    {
                        let msg = item
                            .pattern_msg
                            .as_deref()
                            .unwrap_or("输入格式不符合校验规则");
                        ui.label(RichText::new(msg).size(11.0).color(theme::red()));
                    }
                });
            }
            (OptionValue::Inputs(map), changed, nested)
        }
        _ => {
            // Default: `select`.
            let mut cur_name = match current {
                OptionValue::Single(s) => s,
                _ => match def.default_value() {
                    OptionValue::Single(s) => s,
                    _ => def
                        .cases
                        .first()
                        .map(|c| c.name.clone())
                        .unwrap_or_default(),
                },
            };
            let selected_label = def
                .cases
                .iter()
                .find(|c| c.name == cur_name)
                .map(|c| c.display_name().to_owned())
                .unwrap_or_else(|| cur_name.clone());
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(label).size(12.5));
                egui::ComboBox::from_id_salt(("opt-select", scope_id, key))
                    .selected_text(selected_label)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for case in &def.cases {
                            if ui
                                .selectable_value(
                                    &mut cur_name,
                                    case.name.clone(),
                                    case.display_name(),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            if let Some(case) = def.cases.iter().find(|c| c.name == cur_name) {
                nested.extend(case.option.iter().cloned());
            }
            if let Some(desc) = &def.description {
                ui.label(
                    RichText::new(desc)
                        .size(11.0)
                        .color(theme::tertiary_label()),
                );
            }
            (OptionValue::Single(cur_name), changed, nested)
        }
    }
}

// ---------------------------------------------------------------------------
// Small UI helpers & frameless window chrome
// ---------------------------------------------------------------------------

fn method_combo(ui: &mut egui::Ui, id: &str, value: &mut String, choices: &[(&str, &str)]) -> bool {
    let selected_label = choices
        .iter()
        .find(|(k, _)| *k == value.as_str())
        .map(|(_, l)| *l)
        .unwrap_or(value.as_str());
    let mut changed = false;
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected_label)
        .width(340.0)
        .show_ui(ui, |ui| {
            for (k, lbl) in choices {
                if ui.selectable_value(value, (*k).to_owned(), *lbl).changed() {
                    changed = true;
                }
            }
        });
    changed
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

fn level_color(level: LogLevel) -> Color32 {
    match level {
        LogLevel::Info => theme::blue(),
        LogLevel::Success => theme::green(),
        LogLevel::Warning => theme::orange(),
        LogLevel::Error => theme::red(),
    }
}

/// Decode MaaFramework `draw_images` PNG bytes into an egui texture.
fn decode_draw_texture(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory(png).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(name.to_owned(), color_image, egui::TextureOptions::LINEAR))
}

/// Compact log level + Chinese summary for one recognition test result.
fn recognition_test_summary(res: &RecognitionTestResult) -> (LogLevel, String) {
    if !res.ok {
        return (
            LogLevel::Error,
            format!(
                "识别「{}」出错：{}",
                res.label,
                res.error.clone().unwrap_or_else(|| "未知错误".to_owned())
            ),
        );
    }
    let detail = if res.reco_type.eq_ignore_ascii_case("ColorMatch") {
        res.best_count
            .map(|count| format!("命中 {count} 像素"))
            .unwrap_or_default()
    } else {
        res.best_score
            .map(|score| format!("最佳分数 {score:.3}"))
            .unwrap_or_default()
    };
    let state = if res.hit { "命中" } else { "未命中" };
    let level = if res.hit {
        LogLevel::Success
    } else {
        LogLevel::Warning
    };
    let tail = if detail.is_empty() {
        String::new()
    } else {
        format!(" · {detail}")
    };
    (
        level,
        format!(
            "识别「{}」{state}{tail}（{} ms）",
            res.label, res.elapsed_ms
        ),
    )
}

fn format_portrait_label(id: &str) -> String {
    match id {
        "agrippa-portrait-card" => "阿格里帕 · Agrippa".to_owned(),
        "aigis-portrait-card" => "艾吉斯 · Aigis".to_owned(),
        "alva-portrait-card" => "阿尔瓦 · Alva".to_owned(),
        "aurita-portrait-card" => "奥瑞塔 · Aurita".to_owned(),
        "casiah-portrait-card" => "卡西娅 · Casiah".to_owned(),
        "castor-portrait-card" => "卡斯托尔 · Castor".to_owned(),
        "celeste-portrait-card" => "赛蕾丝特 · Celeste".to_owned(),
        "clementine-portrait-card" => "克莱门汀 · Clementine".to_owned(),
        "daffodil-portrait-card" => "水仙 · Daffodil".to_owned(),
        "ogier-portrait-card" => "奥吉尔 · Ogier".to_owned(),
        "ramona-timeworn-portrait-card" => "拉蒙娜（溯时）· Ramona".to_owned(),
        "wanda-portrait-card" => "旺达 · Wanda".to_owned(),
        other => other.trim_end_matches("-portrait-card").to_owned(),
    }
}

fn window_control_button(ui: &mut egui::Ui, control: WindowControl) -> egui::Response {
    let response = ui.add(
        egui::Button::new("")
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::NONE)
            .min_size(Vec2::new(34.0, 28.0)),
    );
    let is_close = matches!(control, WindowControl::Close);
    if response.hovered() {
        let hover_color = if is_close {
            theme::red()
        } else {
            theme::surface_muted()
        };
        ui.painter().rect_filled(response.rect, 9.0, hover_color);
    }
    let color = if is_close && response.hovered() {
        Color32::WHITE
    } else {
        theme::secondary_label()
    };
    let center = response.rect.center();
    let stroke = Stroke::new(1.5, color);
    match control {
        WindowControl::Minimize => {
            ui.painter().line_segment(
                [center + Vec2::new(-5.0, 3.0), center + Vec2::new(5.0, 3.0)],
                stroke,
            );
        }
        WindowControl::Maximize => {
            ui.painter().rect_stroke(
                egui::Rect::from_center_size(center, Vec2::new(10.0, 9.0)),
                1.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        WindowControl::Restore => {
            let back =
                egui::Rect::from_min_size(center + Vec2::new(-3.0, -5.0), Vec2::new(9.0, 8.0));
            let front =
                egui::Rect::from_min_size(center + Vec2::new(-6.0, -2.0), Vec2::new(9.0, 8.0));
            ui.painter()
                .rect_stroke(back, 1.0, stroke, egui::StrokeKind::Inside);
            ui.painter().rect_filled(front, 1.0, theme::surface());
            ui.painter()
                .rect_stroke(front, 1.0, stroke, egui::StrokeKind::Inside);
        }
        WindowControl::Close => {
            ui.painter().line_segment(
                [center + Vec2::new(-4.5, -4.5), center + Vec2::new(4.5, 4.5)],
                stroke,
            );
            ui.painter().line_segment(
                [center + Vec2::new(-4.5, 4.5), center + Vec2::new(4.5, -4.5)],
                stroke,
            );
        }
    }
    response
}

fn nav_icon(painter: &egui::Painter, tab: AppTab, center: egui::Pos2, color: Color32) {
    match tab {
        AppTab::Run => {
            painter.add(egui::Shape::convex_polygon(
                vec![
                    center + Vec2::new(-4.0, -6.5),
                    center + Vec2::new(-4.0, 6.5),
                    center + Vec2::new(7.0, 0.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        AppTab::Flow => {
            let stroke = Stroke::new(1.6, color);
            let top =
                egui::Rect::from_center_size(center + Vec2::new(-4.0, -4.5), Vec2::new(6.0, 4.5));
            let mid =
                egui::Rect::from_center_size(center + Vec2::new(4.0, 0.0), Vec2::new(6.0, 4.5));
            let bot =
                egui::Rect::from_center_size(center + Vec2::new(-4.0, 4.5), Vec2::new(6.0, 4.5));
            painter.rect_stroke(top, 1.5, stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(mid, 1.5, stroke, egui::StrokeKind::Inside);
            painter.rect_stroke(bot, 1.5, stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    center + Vec2::new(-1.0, -4.5),
                    center + Vec2::new(1.0, -1.5),
                ],
                stroke,
            );
            painter.line_segment(
                [center + Vec2::new(1.0, 1.5), center + Vec2::new(-1.0, 4.5)],
                stroke,
            );
        }
        AppTab::Cropper => {
            let rect = egui::Rect::from_center_size(center, Vec2::splat(15.0));
            painter.rect_stroke(rect, 3.0, Stroke::new(1.6, color), egui::StrokeKind::Inside);
            painter.circle_filled(center + Vec2::new(-3.0, -3.0), 1.6, color);
            for (from, to) in [
                (Vec2::new(-5.5, 5.5), Vec2::new(-0.5, 0.5)),
                (Vec2::new(-0.5, 0.5), Vec2::new(2.5, 3.5)),
                (Vec2::new(2.5, 3.5), Vec2::new(5.5, 0.5)),
            ] {
                painter.line_segment([center + from, center + to], Stroke::new(1.6, color));
            }
        }
        AppTab::Logs => {
            let rect = egui::Rect::from_center_size(center, Vec2::new(13.0, 16.0));
            painter.rect_stroke(rect, 2.5, Stroke::new(1.6, color), egui::StrokeKind::Inside);
            for index in 0..3 {
                let y = center.y + (index as f32 - 1.0) * 4.5;
                painter.line_segment(
                    [
                        egui::Pos2::new(center.x - 3.5, y),
                        egui::Pos2::new(center.x + 3.5, y),
                    ],
                    Stroke::new(1.4, color),
                );
            }
        }
        AppTab::Settings => {
            painter.circle_stroke(center, 4.5, Stroke::new(1.8, color));
            for index in 0..8 {
                let dir = Vec2::angled(index as f32 * std::f32::consts::TAU / 8.0);
                painter.line_segment(
                    [center + dir * 6.5, center + dir * 8.5],
                    Stroke::new(1.6, color),
                );
            }
        }
    }
}

/// Interactive invisible edge/corner resize strips for the frameless window.
fn render_resize_handles(ctx: &egui::Context) {
    let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if maximized {
        return;
    }
    let rect = ctx.content_rect();
    if rect.width() < 64.0 || rect.height() < 64.0 {
        return;
    }

    let zones = [
        (
            "n",
            egui::Rect::from_min_max(
                egui::Pos2::new(rect.min.x + RESIZE_CORNER, rect.min.y),
                egui::Pos2::new(rect.max.x - RESIZE_CORNER, rect.min.y + RESIZE_BORDER),
            ),
            egui::ResizeDirection::North,
            egui::CursorIcon::ResizeVertical,
        ),
        (
            "s",
            egui::Rect::from_min_max(
                egui::Pos2::new(rect.min.x + RESIZE_CORNER, rect.max.y - RESIZE_BORDER),
                egui::Pos2::new(rect.max.x - RESIZE_CORNER, rect.max.y),
            ),
            egui::ResizeDirection::South,
            egui::CursorIcon::ResizeVertical,
        ),
        (
            "w",
            egui::Rect::from_min_max(
                egui::Pos2::new(rect.min.x, rect.min.y + RESIZE_CORNER),
                egui::Pos2::new(rect.min.x + RESIZE_BORDER, rect.max.y - RESIZE_CORNER),
            ),
            egui::ResizeDirection::West,
            egui::CursorIcon::ResizeHorizontal,
        ),
        (
            "e",
            egui::Rect::from_min_max(
                egui::Pos2::new(rect.max.x - RESIZE_BORDER, rect.min.y + RESIZE_CORNER),
                egui::Pos2::new(rect.max.x, rect.max.y - RESIZE_CORNER),
            ),
            egui::ResizeDirection::East,
            egui::CursorIcon::ResizeHorizontal,
        ),
        (
            "nw",
            egui::Rect::from_min_size(rect.min, Vec2::splat(RESIZE_CORNER)),
            egui::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNwSe,
        ),
        (
            "ne",
            egui::Rect::from_min_size(
                egui::Pos2::new(rect.max.x - RESIZE_CORNER, rect.min.y),
                Vec2::splat(RESIZE_CORNER),
            ),
            egui::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNeSw,
        ),
        (
            "sw",
            egui::Rect::from_min_size(
                egui::Pos2::new(rect.min.x, rect.max.y - RESIZE_CORNER),
                Vec2::splat(RESIZE_CORNER),
            ),
            egui::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeNeSw,
        ),
        (
            "se",
            egui::Rect::from_min_size(
                egui::Pos2::new(rect.max.x - RESIZE_CORNER, rect.max.y - RESIZE_CORNER),
                Vec2::splat(RESIZE_CORNER),
            ),
            egui::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeNwSe,
        ),
    ];

    egui::Area::new(egui::Id::new("maa5771-resize-handles"))
        .order(egui::Order::Foreground)
        .fixed_pos(rect.min)
        .show(ctx, |ui| {
            for (tag, zone, dir, cursor) in zones {
                let resp = ui.interact(zone, egui::Id::new(("maa5771-resize", tag)), Sense::drag());
                if resp.hovered() {
                    ctx.set_cursor_icon(cursor);
                }
                if resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_five_tabs_headlessly_without_panic() {
        let ctx = egui::Context::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));
        app.runtime_state = RuntimeState::Missing {
            searched: vec![PathBuf::from("runtime/MaaFramework.dll")],
        };
        app.logs.push(LogEntry::now(
            LogLevel::Info,
            "测试",
            "headless smoke check",
        ));

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1180.0, 760.0),
            )),
            ..Default::default()
        };

        for tab in AppTab::ALL {
            app.set_active_tab(tab);
            let output = ctx.run_ui(raw_input.clone(), |ui| {
                app.render(ui);
            });
            assert!(
                !output.shapes.is_empty(),
                "tab {:?} produced no egui shapes",
                tab
            );
        }
    }

    #[test]
    fn stop_transition_and_hero_mood_do_not_duplicate_round_counts() {
        let ctx = egui::Context::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));
        app.runtime_state = RuntimeState::Ready {
            path: PathBuf::from("runtime/MaaFramework.dll"),
            version: "v6.0.0".into(),
        };
        app.run_state = RunState::Running {
            task_index: 1,
            task_total: 1,
            task_label: "自检".into(),
            run_index: 1,
            run_total: 2,
            current_node: "M5771_StartupCheck".into(),
        };
        app.request_stop_queue("已触发 F9 紧急停止");
        assert!(matches!(app.run_state, RunState::Stopping));
        let (_, title, _, _) = app.hero_mood();
        assert_eq!(title, "正在安全停止…");

        app.run_state = RunState::Idle;
        app.last_run = Some(LastRunSummary {
            outcome: QueueOutcome::Succeeded,
            summary: "全部任务完成（共 2/2 轮）".into(),
        });
        let (_, _, detail, _) = app.hero_mood();
        assert_eq!(detail.matches("轮").count(), 1);
    }

    #[test]
    fn flow_workspace_loads_lazily_and_cropper_jump_tracks_return_target() {
        let ctx = egui::Context::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));

        // Startup must NOT eagerly parse all pipeline JSONs into FlowUiState.
        assert!(app.flow_ui.workspace.is_none());
        assert!(!app.rendered_first_frame);

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1180.0, 760.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run_ui(raw_input.clone(), |ui| app.render(ui));
        assert!(app.rendered_first_frame);
        assert!(app.flow_ui.workspace.is_none());

        // Switching to Flow tab triggers lazy workspace load.
        app.set_active_tab(AppTab::Flow);
        let _ = ctx.run_ui(raw_input, |ui| app.render(ui));
        assert!(app.flow_ui.workspace.is_some());
        assert!(!app.flow_ui.is_dirty());

        // JumpToCropper action pre-fills Cropper target and remembers return node.
        app.handle_flow_actions(vec![FlowUiAction::JumpToCropper {
            node_name: "M5771_Event_Start".into(),
            step_label: "开始挑战".into(),
            suggested_rel_path: "event/start.png".into(),
            threshold: 0.82,
        }]);
        assert_eq!(app.active_tab(), AppTab::Cropper);
        assert_eq!(app.cropper.node_name, "M5771_Event_Start");
        assert_eq!(app.cropper.target_rel_path, "event/start.png");
        assert_eq!(
            app.cropper
                .return_target
                .as_ref()
                .map(|t| t.node_name.as_str()),
            Some("M5771_Event_Start")
        );
    }

    fn sample_reco_result(target: RecognitionTestTarget) -> RecognitionTestResult {
        RecognitionTestResult {
            request_id: 7,
            target,
            label: "测试节点".into(),
            reco_type: "TemplateMatch".into(),
            ok: true,
            error: None,
            hit: true,
            box_rect: [4, 4, 16, 16],
            best_score: Some(0.92),
            second_score: Some(0.61),
            suggested_threshold: Some(0.85),
            best_count: None,
            ocr_text: None,
            candidates: vec![crate::engine::RecoCandidate {
                box_rect: [4, 4, 16, 16],
                score: Some(0.92),
                count: None,
                text: None,
                is_best: true,
                passed: true,
            }],
            sub_summaries: Vec::new(),
            detail_json: "{}".into(),
            draw_png: None,
            captured_frame: None,
            source_resolution: (64, 64),
            scaled_resolution: (64, 64),
            elapsed_ms: 12,
        }
    }

    fn synthetic_frame(width: u32, height: u32) -> CapturedFrame {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            for x in 0..width {
                rgba.extend_from_slice(&[
                    ((x * 4) % 256) as u8,
                    ((y * 4) % 256) as u8,
                    (((x + y) * 2) % 256) as u8,
                    255,
                ]);
            }
        }
        CapturedFrame {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn cropper_color_jump_and_test_events_route_to_state() {
        let ctx = egui::Context::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));

        app.handle_flow_actions(vec![FlowUiAction::JumpToCropperColor {
            node_name: "M5771_Color_Node".into(),
            step_label: "扫描蓝色按钮".into(),
            method: 40,
            lower: vec![95],
            upper: vec![125],
        }]);
        assert_eq!(app.active_tab(), AppTab::Cropper);
        assert_eq!(app.cropper.tool_mode, CropperToolMode::ColorPicker);
        assert_eq!(app.cropper.color_method, ColorSpaceMethod::Hsv);
        assert_eq!(app.cropper.color_lower.len(), 3);
        assert_eq!(app.cropper.color_upper.len(), 3);
        assert_eq!(app.cropper.color_lower[0], 95);
        assert!(app.cropper.color_overlay_dirty);
        assert_eq!(
            app.cropper
                .return_target
                .as_ref()
                .map(|t| t.node_name.as_str()),
            Some("M5771_Color_Node")
        );

        // Flow-node recognition results land in FlowUiState.
        app.flow_ui
            .pending_reco_test_nodes
            .insert("M5771_Color_Node".into());
        app.handle_recognition_tested(
            &ctx,
            sample_reco_result(RecognitionTestTarget::FlowNode {
                node_name: "M5771_Color_Node".into(),
            }),
        );
        assert!(
            !app.flow_ui
                .pending_reco_test_nodes
                .contains("M5771_Color_Node")
        );
        assert!(
            app.flow_ui
                .reco_test_results
                .contains_key("M5771_Color_Node")
        );
        assert!(app.flow_ui.reco_test_textures.is_empty());

        // Cropper preview results land in CropperState.
        app.cropper.pending_reco_test = true;
        app.handle_recognition_tested(
            &ctx,
            sample_reco_result(RecognitionTestTarget::CropperPreview),
        );
        assert!(!app.cropper.pending_reco_test);
        assert!(app.cropper.last_reco_test.is_some());

        // Action results land in FlowUiState.
        app.flow_ui
            .pending_action_test_nodes
            .insert("M5771_Color_Node".into());
        app.handle_action_tested(ActionTestResult {
            request_id: 9,
            node_name: "M5771_Color_Node".into(),
            label: "扫描蓝色按钮".into(),
            action_type: "Click".into(),
            success: true,
            box_rect: [1, 2, 3, 4],
            message: "动作「扫描蓝色按钮」成功（Click，状态码 0）。".into(),
            detail_json: "{}".into(),
            elapsed_ms: 5,
        });
        assert!(
            !app.flow_ui
                .pending_action_test_nodes
                .contains("M5771_Color_Node")
        );
        assert!(
            app.flow_ui
                .action_test_results
                .contains_key("M5771_Color_Node")
        );
    }

    #[test]
    fn renders_cropper_modes_and_settings_backend_headlessly() {
        let ctx = egui::Context::default();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));
        app.runtime_state = RuntimeState::Ready {
            path: PathBuf::from("runtime/MaaFramework.dll"),
            version: "v6.0.0".into(),
        };
        app.set_cropper_frame(&ctx, synthetic_frame(64, 64), "测试画面 (64×64)".into());
        app.cropper.selection = PixelRect::from_points(8.0, 8.0, 40.0, 40.0, 64, 64);
        app.cropper.resize_to_short_side = false;
        app.cropper.include_roi = false;

        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1180.0, 760.0),
            )),
            ..Default::default()
        };

        for mode in CropperToolMode::ALL {
            app.cropper.tool_mode = mode;
            app.set_active_tab(AppTab::Cropper);
            let output = ctx.run_ui(raw_input.clone(), |ui| app.render(ui));
            assert!(
                !output.shapes.is_empty(),
                "cropper mode {:?} produced no egui shapes",
                mode
            );
        }
        // Rendering the MaskBrush mode must have built a mask editor for the selection.
        assert!(app.cropper.mask_editor.is_some());
        assert!(app.cropper.mask_texture.is_some());

        app.config.inference_backend = InferenceBackend::DirectMl;
        app.config.inference_device_id = 1;
        app.set_active_tab(AppTab::Settings);
        let output = ctx.run_ui(raw_input, |ui| app.render(ui));
        assert!(
            !output.shapes.is_empty(),
            "settings tab with DirectML backend produced no egui shapes"
        );
    }

    #[test]
    #[ignore = "software CPU rasterizer (~5s); run with: cargo test writes_headless_page_previews -- --ignored"]
    fn writes_headless_page_previews() {
        let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("preview");
        std::fs::create_dir_all(&out_dir).expect("create target/preview");

        let size = [1180usize, 760usize];
        let raw_input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(size[0] as f32, size[1] as f32),
            )),
            ..Default::default()
        };

        let render_case = |dark: bool, tabs: &[(AppTab, &str)]| {
            let ctx = egui::Context::default();
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));
            app.config.ui.follow_system_dark = false;
            app.config.ui.dark_mode = dark;
            app.sync_theme(&ctx);
            app.runtime_state = RuntimeState::Ready {
                path: PathBuf::from("runtime/MaaFramework.dll"),
                version: "v6.0.0".into(),
            };
            app.connection_state = ConnectionState::Connected {
                label: "桌面端（后台优先）".into(),
                resolution: Some((1280, 720)),
            };
            app.loaded_nodes = (0..10).map(|i| format!("M5771_Node_{i}")).collect();
            app.logs.push(LogEntry::now(
                LogLevel::Success,
                "资源",
                "已加载资源「标准中文资源（Base）」，共 10 个 Pipeline 节点。",
            ));
            let mut raster = crate::preview_render::FrameRenderer::new();
            let mut sim_time = 0.0_f64;
            for &(tab, stem) in tabs {
                app.set_active_tab(tab);
                // Warm-up frames settle layout & tab transitions while uploading texture deltas.
                for _ in 0..2 {
                    sim_time += 0.5;
                    let mut input = raw_input.clone();
                    input.time = Some(sim_time);
                    let warmup = ctx.run_ui(input, |ui| {
                        app.render(ui);
                    });
                    raster.upload_textures(&warmup);
                }
                sim_time += 0.5;
                let mut input = raw_input.clone();
                input.time = Some(sim_time);
                let output = ctx.run_ui(input, |ui| {
                    app.render(ui);
                });
                let img = raster.draw(&ctx, &output, size);
                // Verify rendered image has rich color variance (not blank/transparent).
                let unique_samples: BTreeSet<[u8; 3]> = img
                    .pixels()
                    .step_by(37)
                    .map(|p| [p[0], p[1], p[2]])
                    .collect();
                assert!(
                    unique_samples.len() > 40,
                    "preview {stem} looked unexpectedly flat ({} colors)",
                    unique_samples.len()
                );
                let dest = out_dir.join(format!("{stem}.png"));
                img.save(&dest).expect("save preview png");
            }
        };

        render_case(
            false,
            &[
                (AppTab::Run, "run-light"),
                (AppTab::Flow, "flow-light"),
                (AppTab::Cropper, "cropper-light"),
                (AppTab::Logs, "logs-light"),
                (AppTab::Settings, "settings-light"),
            ],
        );
        render_case(
            true,
            &[
                (AppTab::Run, "run-dark"),
                (AppTab::Flow, "flow-dark"),
                (AppTab::Settings, "settings-dark"),
            ],
        );

        // Render dedicated P1 feature previews so visual QA covers the new panels directly.
        {
            let ctx = egui::Context::default();
            let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let mut app = Maa5771App::new_headless(&ctx, AppPaths::from_root(root));
            app.config.ui.follow_system_dark = false;
            app.config.ui.dark_mode = false;
            app.sync_theme(&ctx);
            app.runtime_state = RuntimeState::Ready {
                path: PathBuf::from("runtime/MaaFramework.dll"),
                version: "v6.0.0".into(),
            };
            app.connection_state = ConnectionState::Connected {
                label: "桌面端（后台优先）".into(),
                resolution: Some((1280, 720)),
            };
            app.config.inference_backend = InferenceBackend::DirectMl;
            app.ocr_issues = vec![cropper::OcrModelCheck {
                model_subdir: String::new(),
                dir: app.paths.root.join("resource/base/model/ocr"),
                health: cropper::OcrModelHealth::MissingFiles,
                present_files: Vec::new(),
                missing_files: vec![
                    "det.onnx".to_owned(),
                    "rec.onnx".to_owned(),
                    "keys.txt".to_owned(),
                ],
                requires_det: true,
                invalid_path: false,
            }];

            // Synthetic 640x360 frame with colored regions for Cropper visual previews.
            let (fw, fh) = (640u32, 360u32);
            let mut rgba = vec![0u8; (fw * fh * 4) as usize];
            for y in 0..fh {
                for x in 0..fw {
                    let i = ((y * fw + x) * 4) as usize;
                    let (r, g, b) = if (120..260).contains(&x) && (90..170).contains(&y) {
                        (212, 162, 76) // gold button
                    } else if (360..520).contains(&x) && (180..270).contains(&y) {
                        (46, 138, 214) // blue card
                    } else {
                        ((28 + (x * 24 / fw)) as u8, (34 + (y * 28 / fh)) as u8, 52)
                    };
                    rgba[i] = r;
                    rgba[i + 1] = g;
                    rgba[i + 2] = b;
                    rgba[i + 3] = 255;
                }
            }
            app.set_cropper_frame(
                &ctx,
                CapturedFrame {
                    width: fw,
                    height: fh,
                    rgba,
                },
                "预览测试画面 (640×360)".to_owned(),
            );
            app.cropper.selection = Some(PixelRect {
                x: 120,
                y: 90,
                width: 140,
                height: 80,
            });

            let tall_size = [1180usize, 1360usize];
            let tall_input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(tall_size[0] as f32, tall_size[1] as f32),
                )),
                ..Default::default()
            };
            let mut raster = crate::preview_render::FrameRenderer::new();
            let mut sim_time = 0.0_f64;
            let mut snap = |app: &mut Maa5771App, stem: &str| {
                for _ in 0..2 {
                    sim_time += 0.5;
                    let mut input = tall_input.clone();
                    input.time = Some(sim_time);
                    let warmup = ctx.run_ui(input, |ui| app.render(ui));
                    raster.upload_textures(&warmup);
                }
                sim_time += 0.5;
                let mut input = tall_input.clone();
                input.time = Some(sim_time);
                let output = ctx.run_ui(input, |ui| app.render(ui));
                let img = raster.draw(&ctx, &output, tall_size);
                img.save(out_dir.join(format!("{stem}.png")))
                    .expect("save P1 preview png");
            };

            app.set_active_tab(AppTab::Run);
            snap(&mut app, "p1-run-ocr-warn");

            app.set_active_tab(AppTab::Flow);
            app.ensure_flow_workspace_loaded();
            app.flow_ui.select_task_by_name("EventRepeat");
            app.flow_ui.show_flowchart = true;
            app.flow_ui.show_options_panel = true;
            snap(&mut app, "p1-flow-graph-opts");

            app.set_active_tab(AppTab::Cropper);
            app.cropper.tool_mode = CropperToolMode::MaskBrush;
            snap(&mut app, "p1-cropper-mask");

            app.cropper.tool_mode = CropperToolMode::ColorPicker;
            app.cropper.color_method = cropper::ColorSpaceMethod::Rgb;
            app.cropper.color_lower = vec![190, 140, 50];
            app.cropper.color_upper = vec![235, 185, 100];
            app.cropper.include_roi = false;
            app.cropper.mark_color_overlay_dirty();
            snap(&mut app, "p1-cropper-color");

            app.set_active_tab(AppTab::Settings);
            snap(&mut app, "p1-settings-ep");
        }
    }
}
