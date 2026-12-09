//! Background worker wrapping `maa-framework` v2 (`MaaFramework` v6, dynamic mode).
//!
//! All blocking FFI operations (`post_connection().wait()`, `post_bundle().wait()`,
//! `post_screencap().wait()`, `post_task().wait()`) run on a dedicated thread so the
//! `egui` render loop stays responsive. Stopping a running queue bypasses the worker
//! queue via an `AtomicBool` + `Tasker::post_stop()`.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};

use chrono::Local;
use eframe::egui;
use maa_framework::controller::Controller;
use maa_framework::resource::Resource;
use maa_framework::sys;
use maa_framework::tasker::Tasker;
use maa_framework::toolkit::Toolkit;
use maa_framework::{MaaStatus, load_library, maa_version};
use regex::Regex;
use serde_json::Value;

use crate::paths::AppPaths;

// Exact Win32 screencap / input bitmasks from MaaFramework v6 `MaaDef.h`.
// Defining these explicitly avoids `bindgen` skipping compound `#define` expressions.
pub const WIN32_SCREENCAP_NONE: u64 = 0;
pub const WIN32_SCREENCAP_GDI: u64 = 1;
pub const WIN32_SCREENCAP_FRAME_POOL: u64 = 1 << 1;
pub const WIN32_SCREENCAP_DXGI_DESKTOP_DUP: u64 = 1 << 2;
pub const WIN32_SCREENCAP_DXGI_DESKTOP_DUP_WINDOW: u64 = 1 << 3;
pub const WIN32_SCREENCAP_PRINT_WINDOW: u64 = 1 << 4;
pub const WIN32_SCREENCAP_SCREEN_DC: u64 = 1 << 5;
pub const WIN32_SCREENCAP_FOREGROUND: u64 =
    WIN32_SCREENCAP_DXGI_DESKTOP_DUP_WINDOW | WIN32_SCREENCAP_SCREEN_DC;
pub const WIN32_SCREENCAP_BACKGROUND: u64 =
    WIN32_SCREENCAP_FRAME_POOL | WIN32_SCREENCAP_PRINT_WINDOW;

pub const WIN32_INPUT_SEIZE: u64 = 1;
pub const WIN32_INPUT_SEND_MESSAGE: u64 = 1 << 1;
pub const WIN32_INPUT_POST_MESSAGE: u64 = 1 << 2;
pub const WIN32_INPUT_LEGACY_EVENT: u64 = 1 << 3;
pub const WIN32_INPUT_SEND_MESSAGE_WITH_CURSOR_POS: u64 = 1 << 5;
pub const WIN32_INPUT_POST_MESSAGE_WITH_CURSOR_POS: u64 = 1 << 6;
pub const WIN32_INPUT_SEND_MESSAGE_WITH_WINDOW_POS: u64 = 1 << 7;
pub const WIN32_INPUT_POST_MESSAGE_WITH_WINDOW_POS: u64 = 1 << 8;
pub const WIN32_INPUT_INTERCEPTION: u64 = 1 << 9;
pub const WIN32_INPUT_ANCHORED_TOUCH: u64 = 1 << 10;

pub const SCREENCAP_CHOICES: &[(&str, &str)] = &[
    ("", "跟随 interface.json 预设"),
    (
        "Background",
        "Background（后台自动：FramePool / PrintWindow）",
    ),
    ("FramePool", "FramePool（WGC 推荐）"),
    ("PrintWindow", "PrintWindow（后台兼容）"),
    ("GDI", "GDI"),
    ("Foreground", "Foreground（前台自动）"),
    ("DXGI_DesktopDup_Window", "DXGI_DesktopDup_Window"),
    ("ScreenDC", "ScreenDC"),
];

pub const MOUSE_CHOICES: &[(&str, &str)] = &[
    ("", "跟随 interface.json 预设"),
    (
        "SendMessageWithCursorPos",
        "SendMessageWithCursorPos（后台推荐）",
    ),
    ("PostMessageWithCursorPos", "PostMessageWithCursorPos"),
    ("SendMessage", "SendMessage"),
    ("PostMessage", "PostMessage"),
    ("Seize", "Seize（前台接管）"),
    ("LegacyEvent", "LegacyEvent"),
    ("SendMessageWithWindowPos", "SendMessageWithWindowPos"),
    ("PostMessageWithWindowPos", "PostMessageWithWindowPos"),
    ("AnchoredTouch", "AnchoredTouch"),
    ("Interception", "Interception"),
];

pub const KEYBOARD_CHOICES: &[(&str, &str)] = &[
    ("", "跟随 interface.json 预设"),
    ("SendMessage", "SendMessage（后台推荐）"),
    ("PostMessage", "PostMessage"),
    ("Seize", "Seize（前台接管）"),
    ("LegacyEvent", "LegacyEvent"),
    ("SendMessageWithCursorPos", "SendMessageWithCursorPos"),
    ("PostMessageWithCursorPos", "PostMessageWithCursorPos"),
    ("SendMessageWithWindowPos", "SendMessageWithWindowPos"),
    ("PostMessageWithWindowPos", "PostMessageWithWindowPos"),
    ("Interception", "Interception"),
];

pub fn parse_screencap_method(name: &str) -> u64 {
    match name.trim() {
        "GDI" => WIN32_SCREENCAP_GDI,
        "FramePool" => WIN32_SCREENCAP_FRAME_POOL,
        "DXGI_DesktopDup" => WIN32_SCREENCAP_DXGI_DESKTOP_DUP,
        "DXGI_DesktopDup_Window" => WIN32_SCREENCAP_DXGI_DESKTOP_DUP_WINDOW,
        "PrintWindow" => WIN32_SCREENCAP_PRINT_WINDOW,
        "ScreenDC" => WIN32_SCREENCAP_SCREEN_DC,
        "Foreground" => WIN32_SCREENCAP_FOREGROUND,
        "Background" | "" => WIN32_SCREENCAP_BACKGROUND,
        _ => WIN32_SCREENCAP_BACKGROUND,
    }
}

pub fn parse_input_method(name: &str, default_value: u64) -> u64 {
    match name.trim() {
        "Seize" => WIN32_INPUT_SEIZE,
        "SendMessage" => WIN32_INPUT_SEND_MESSAGE,
        "PostMessage" => WIN32_INPUT_POST_MESSAGE,
        "LegacyEvent" => WIN32_INPUT_LEGACY_EVENT,
        "SendMessageWithCursorPos" => WIN32_INPUT_SEND_MESSAGE_WITH_CURSOR_POS,
        "PostMessageWithCursorPos" => WIN32_INPUT_POST_MESSAGE_WITH_CURSOR_POS,
        "SendMessageWithWindowPos" => WIN32_INPUT_SEND_MESSAGE_WITH_WINDOW_POS,
        "PostMessageWithWindowPos" => WIN32_INPUT_POST_MESSAGE_WITH_WINDOW_POS,
        "Interception" => WIN32_INPUT_INTERCEPTION,
        "AnchoredTouch" => WIN32_INPUT_ANCHORED_TOUCH,
        _ => default_value,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Success,
    Warning,
    Error,
}

impl LogLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "信息",
            Self::Success => "成功",
            Self::Warning => "警告",
            Self::Error => "错误",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: LogLevel,
    pub source: String,
    pub message: String,
}

impl LogEntry {
    pub fn now(level: LogLevel, source: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level,
            source: source.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct WindowInfo {
    pub hwnd: usize,
    pub title: String,
    pub class_name: String,
    pub matched: bool,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub enum RuntimeState {
    #[default]
    NotChecked,
    Missing {
        searched: Vec<PathBuf>,
    },
    LoadFailed {
        path: PathBuf,
        error: String,
    },
    Ready {
        path: PathBuf,
        version: String,
    },
}

impl RuntimeState {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

#[derive(Debug, Clone, Default)]
pub enum ConnectionState {
    #[default]
    Disconnected,
    Connecting,
    Connected {
        label: String,
        resolution: Option<(i32, i32)>,
    },
}

impl ConnectionState {
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected { .. })
    }
}

#[derive(Debug, Clone, Default)]
pub enum RunState {
    #[default]
    Idle,
    Running {
        task_index: usize,
        task_total: usize,
        task_label: String,
        run_index: u32,
        run_total: u32,
        current_node: String,
    },
    Stopping,
}

impl RunState {
    pub fn is_busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueOutcome {
    Succeeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct ConnectRequest {
    pub controller_label: String,
    pub hwnd: usize,
    pub window_title: String,
    pub screencap: String,
    pub mouse: String,
    pub keyboard: String,
    pub display_short_side: Option<i32>,
    pub display_long_side: Option<i32>,
    pub display_raw: bool,
}

#[derive(Debug, Clone)]
pub struct QueuedTask {
    pub name: String,
    pub label: String,
    pub entry: String,
    pub repeat: u32,
    pub pipeline_override_json: String,
}

#[derive(Debug)]
pub enum EngineCommand {
    InitRuntime {
        custom_path: String,
        save_draw: bool,
        save_on_error: bool,
    },
    ApplyDebugOptions {
        save_draw: bool,
        save_on_error: bool,
    },
    DiscoverWindows {
        window_regex: Option<String>,
        class_regex: Option<String>,
        title_filter: String,
    },
    ConnectWin32(ConnectRequest),
    Disconnect,
    LoadResources {
        resource_label: String,
        bundle_paths: Vec<PathBuf>,
    },
    Screencap,
    StartQueue {
        tasks: Vec<QueuedTask>,
        resource_label: String,
        bundle_paths: Vec<PathBuf>,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum EngineEvent {
    RuntimeChanged(RuntimeState),
    WindowsDiscovered(Vec<WindowInfo>),
    ConnectionChanged(ConnectionState),
    ResourcesLoaded {
        label: String,
        nodes: Vec<String>,
    },
    ResourcesError(String),
    FrameCaptured(CapturedFrame),
    ScreencapFailed(String),
    RunStateChanged(RunState),
    CurrentNodeChanged(String),
    QueueFinished {
        outcome: QueueOutcome,
        completed: usize,
        total: usize,
        summary: String,
    },
    Log(LogEntry),
}

pub struct EngineHandle {
    cmd_tx: mpsc::Sender<EngineCommand>,
    evt_rx: mpsc::Receiver<EngineEvent>,
    stop_flag: Arc<AtomicBool>,
    active_tasker: Arc<Mutex<Option<Tasker>>>,
    repaint_ctx: Option<egui::Context>,
    worker: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn spawn(paths: AppPaths, repaint_ctx: Option<egui::Context>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let active_tasker: Arc<Mutex<Option<Tasker>>> = Arc::new(Mutex::new(None));

        let worker_stop = Arc::clone(&stop_flag);
        let worker_tasker = Arc::clone(&active_tasker);
        let worker_ctx = repaint_ctx.clone();

        let worker = thread::Builder::new()
            .name("maa5771-engine".into())
            .spawn(move || {
                let mut state = WorkerState {
                    paths,
                    emitter: Emitter {
                        tx: evt_tx,
                        ctx: worker_ctx,
                    },
                    stop_flag: worker_stop,
                    active_tasker: worker_tasker,
                    loaded_path: None,
                    controller: None,
                    resource: None,
                    loaded_bundles: Vec::new(),
                };
                for cmd in cmd_rx {
                    if matches!(cmd, EngineCommand::Shutdown) {
                        break;
                    }
                    state.handle(cmd);
                }
            })
            .expect("spawn maa5771-engine thread");

        Self {
            cmd_tx,
            evt_rx,
            stop_flag,
            active_tasker,
            repaint_ctx,
            worker: Some(worker),
        }
    }

    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    /// Reset cancellation flag atomically right before enqueuing a new run so an
    /// immediate stop pressed before the worker picks up `StartQueue` is never lost.
    pub fn start_queue(
        &self,
        tasks: Vec<QueuedTask>,
        resource_label: String,
        bundle_paths: Vec<PathBuf>,
    ) {
        self.stop_flag.store(false, Ordering::SeqCst);
        let _ = self.cmd_tx.send(EngineCommand::StartQueue {
            tasks,
            resource_label,
            bundle_paths,
        });
    }

    /// Immediately signal cancellation to the active `Tasker` without blocking on the worker queue.
    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Ok(guard) = self.active_tasker.lock()
            && let Some(tasker) = guard.as_ref()
        {
            let _ = tasker.post_stop();
        }
        if let Some(ctx) = &self.repaint_ctx {
            ctx.request_repaint();
        }
    }

    pub fn drain_events(&self) -> Vec<EngineEvent> {
        let mut out = Vec::new();
        while let Ok(evt) = self.evt_rx.try_recv() {
            out.push(evt);
        }
        out
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.request_stop();
        let _ = self.cmd_tx.send(EngineCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone)]
struct Emitter {
    tx: mpsc::Sender<EngineEvent>,
    ctx: Option<egui::Context>,
}

impl Emitter {
    fn emit(&self, evt: EngineEvent) {
        let _ = self.tx.send(evt);
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
        }
    }

    fn log(&self, level: LogLevel, source: impl Into<String>, message: impl Into<String>) {
        self.emit(EngineEvent::Log(LogEntry::now(level, source, message)));
    }
}

struct WorkerState {
    paths: AppPaths,
    emitter: Emitter,
    stop_flag: Arc<AtomicBool>,
    active_tasker: Arc<Mutex<Option<Tasker>>>,
    loaded_path: Option<PathBuf>,
    controller: Option<Controller>,
    resource: Option<Resource>,
    loaded_bundles: Vec<PathBuf>,
}

impl WorkerState {
    fn handle(&mut self, cmd: EngineCommand) {
        match cmd {
            EngineCommand::InitRuntime {
                custom_path,
                save_draw,
                save_on_error,
            } => self.init_runtime(&custom_path, save_draw, save_on_error),
            EngineCommand::ApplyDebugOptions {
                save_draw,
                save_on_error,
            } => self.apply_debug_options(save_draw, save_on_error),
            EngineCommand::DiscoverWindows {
                window_regex,
                class_regex,
                title_filter,
            } => self.discover_windows(
                window_regex.as_deref(),
                class_regex.as_deref(),
                &title_filter,
            ),
            EngineCommand::ConnectWin32(req) => self.connect_win32(req),
            EngineCommand::Disconnect => {
                self.controller = None;
                self.emitter.emit(EngineEvent::ConnectionChanged(
                    ConnectionState::Disconnected,
                ));
                self.emitter
                    .log(LogLevel::Info, "控制器", "已断开窗口连接。");
            }
            EngineCommand::LoadResources {
                resource_label,
                bundle_paths,
            } => {
                let _ = self.ensure_resources(&resource_label, &bundle_paths, true);
            }
            EngineCommand::Screencap => self.screencap(),
            EngineCommand::StartQueue {
                tasks,
                resource_label,
                bundle_paths,
            } => self.run_queue(tasks, &resource_label, &bundle_paths),
            EngineCommand::Shutdown => {}
        }
    }

    fn init_runtime(&mut self, custom_path: &str, save_draw: bool, save_on_error: bool) {
        if sys::loaded_library().is_some() {
            let ver = maa_version().to_owned();
            let path = self.loaded_path.clone().unwrap_or_else(|| {
                self.paths
                    .runtime_dir()
                    .join(AppPaths::maa_library_filename())
            });
            self.apply_debug_options(save_draw, save_on_error);
            self.emitter
                .emit(EngineEvent::RuntimeChanged(RuntimeState::Ready {
                    path,
                    version: ver.clone(),
                }));
            self.emitter.log(
                LogLevel::Info,
                "引擎",
                format!("MaaFramework {ver} 已加载（如需切换 DLL/SO 路径请重启程序）。"),
            );
            return;
        }

        let candidates = self.paths.runtime_library_candidates(custom_path);
        let Some(found) = candidates.iter().find(|p| p.is_file()).cloned() else {
            self.emitter
                .emit(EngineEvent::RuntimeChanged(RuntimeState::Missing {
                    searched: candidates,
                }));
            self.emitter.log(
                LogLevel::Warning,
                "引擎",
                format!(
                    "未检测到 {}，请将 MaaFramework v6 发行包中的 bin 内容放入 {}",
                    AppPaths::maa_library_filename(),
                    self.paths.runtime_dir().display()
                ),
            );
            return;
        };

        let load_started = std::time::Instant::now();
        match load_library(&found) {
            Ok(()) => {
                self.loaded_path = Some(found.clone());
                let debug_dir = self.paths.debug_dir();
                let _ = std::fs::create_dir_all(&debug_dir);
                let _ = Toolkit::init_option(&self.paths.root.to_string_lossy(), "{}");
                let _ = maa_framework::configure_logging(&debug_dir.to_string_lossy());
                let _ = maa_framework::set_stdout_level(
                    sys::MaaLoggingLevelEnum_MaaLoggingLevel_Warn as sys::MaaLoggingLevel,
                );
                self.apply_debug_options(save_draw, save_on_error);

                let ver = maa_version().to_owned();
                let elapsed_ms = load_started.elapsed().as_millis();
                self.emitter
                    .emit(EngineEvent::RuntimeChanged(RuntimeState::Ready {
                        path: found.clone(),
                        version: ver.clone(),
                    }));
                self.emitter.log(
                    LogLevel::Success,
                    "引擎",
                    format!(
                        "已动态加载 MaaFramework {ver}（{}，耗时 {elapsed_ms} ms）",
                        found.display()
                    ),
                );
            }
            Err(error) => {
                self.emitter
                    .emit(EngineEvent::RuntimeChanged(RuntimeState::LoadFailed {
                        path: found.clone(),
                        error: error.clone(),
                    }));
                self.emitter.log(
                    LogLevel::Error,
                    "引擎",
                    format!("加载 {} 失败：{error}", found.display()),
                );
            }
        }
    }

    fn apply_debug_options(&self, save_draw: bool, save_on_error: bool) {
        if sys::loaded_library().is_none() {
            return;
        }
        let _ = maa_framework::set_save_draw(save_draw);
        let _ = maa_framework::set_save_on_error(save_on_error);
        let _ = maa_framework::set_debug_mode(save_draw);
    }

    fn discover_windows(
        &self,
        window_regex: Option<&str>,
        class_regex: Option<&str>,
        title_filter: &str,
    ) {
        if sys::loaded_library().is_none() {
            self.emitter.log(
                LogLevel::Warning,
                "窗口",
                "引擎尚未加载，无法扫描桌面窗口。",
            );
            return;
        }
        match Toolkit::find_desktop_windows() {
            Ok(raw) => {
                let win_re = window_regex.and_then(|p| Regex::new(p).ok());
                let cls_re = class_regex.and_then(|p| Regex::new(p).ok());
                let filter_lower = title_filter.trim().to_ascii_lowercase();

                let mut windows: Vec<WindowInfo> = raw
                    .into_iter()
                    .filter(|w| !w.window_name.trim().is_empty())
                    .map(|w| {
                        let matched_title = if !filter_lower.is_empty() {
                            w.window_name.to_ascii_lowercase().contains(&filter_lower)
                        } else if let Some(re) = &win_re {
                            re.is_match(&w.window_name)
                        } else {
                            false
                        };
                        let matched_class =
                            cls_re.as_ref().is_none_or(|re| re.is_match(&w.class_name));
                        let matched = matched_title && matched_class;
                        WindowInfo {
                            hwnd: w.hwnd,
                            title: w.window_name,
                            class_name: w.class_name,
                            matched,
                        }
                    })
                    .collect();

                windows.sort_by(|a, b| {
                    b.matched
                        .cmp(&a.matched)
                        .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
                });

                let matched_count = windows.iter().filter(|w| w.matched).count();
                self.emitter.log(
                    LogLevel::Info,
                    "窗口",
                    format!(
                        "共扫描到 {} 个可见窗口，其中 {} 个匹配当前规则。",
                        windows.len(),
                        matched_count
                    ),
                );
                self.emitter.emit(EngineEvent::WindowsDiscovered(windows));
            }
            Err(err) => {
                self.emitter
                    .log(LogLevel::Error, "窗口", format!("扫描桌面窗口失败：{err}"));
            }
        }
    }

    fn connect_win32(&mut self, req: ConnectRequest) {
        if sys::loaded_library().is_none() {
            self.emitter
                .log(LogLevel::Error, "控制器", "请先加载 MaaFramework 运行时。");
            return;
        }
        if !cfg!(target_os = "windows") {
            self.emitter.log(
                LogLevel::Warning,
                "控制器",
                "Win32 控制器仅支持在 Windows 环境下连接真实游戏窗口。",
            );
            self.emitter.emit(EngineEvent::ConnectionChanged(
                ConnectionState::Disconnected,
            ));
            return;
        }
        if req.hwnd == 0 {
            self.emitter
                .log(LogLevel::Warning, "控制器", "请先扫描并选择一个目标窗口。");
            return;
        }

        self.emitter
            .emit(EngineEvent::ConnectionChanged(ConnectionState::Connecting));

        let screencap = parse_screencap_method(&req.screencap);
        let mouse = parse_input_method(&req.mouse, WIN32_INPUT_SEND_MESSAGE_WITH_CURSOR_POS);
        let keyboard = parse_input_method(&req.keyboard, WIN32_INPUT_SEND_MESSAGE);

        let ctrl = match Controller::new_win32(
            req.hwnd as *mut c_void,
            screencap as sys::MaaWin32ScreencapMethod,
            mouse as sys::MaaWin32InputMethod,
            keyboard as sys::MaaWin32InputMethod,
        ) {
            Ok(c) => c,
            Err(err) => {
                self.controller = None;
                self.emitter.emit(EngineEvent::ConnectionChanged(
                    ConnectionState::Disconnected,
                ));
                self.emitter.log(
                    LogLevel::Error,
                    "控制器",
                    format!("创建 Win32 控制器失败：{err}"),
                );
                return;
            }
        };

        if req.display_raw {
            let _ = ctrl.set_screenshot_use_raw_size(true);
        } else if let Some(short) = req.display_short_side {
            let _ = ctrl.set_screenshot_target_short_side(short);
        } else if let Some(long) = req.display_long_side {
            let _ = ctrl.set_screenshot_target_long_side(long);
        }

        let conn_status = match ctrl.post_connection() {
            Ok(id) => ctrl.wait(id),
            Err(err) => {
                self.controller = None;
                self.emitter.emit(EngineEvent::ConnectionChanged(
                    ConnectionState::Disconnected,
                ));
                self.emitter
                    .log(LogLevel::Error, "控制器", format!("发起连接失败：{err}"));
                return;
            }
        };

        if conn_status != MaaStatus::SUCCEEDED {
            self.controller = None;
            self.emitter.emit(EngineEvent::ConnectionChanged(
                ConnectionState::Disconnected,
            ));
            self.emitter.log(
                LogLevel::Error,
                "控制器",
                format!(
                    "连接窗口「{}」(HWND=0x{:X}) 失败，状态码={}。若窗口处于管理员权限，请尝试以管理员身份启动 Maa5771。",
                    req.window_title, req.hwnd, conn_status.0
                ),
            );
            return;
        }

        let resolution = ctrl.resolution().ok().filter(|(w, h)| *w > 0 && *h > 0);
        let label = format!("{} · {}", req.window_title, req.controller_label);
        self.controller = Some(ctrl);
        self.emitter
            .emit(EngineEvent::ConnectionChanged(ConnectionState::Connected {
                label: label.clone(),
                resolution,
            }));
        let res_text = resolution
            .map(|(w, h)| format!("{w}×{h}"))
            .unwrap_or_else(|| "待首次截屏获取".into());
        self.emitter.log(
            LogLevel::Success,
            "控制器",
            format!("已连接 {label}（分辨率：{res_text}）"),
        );
    }

    fn ensure_resources(
        &mut self,
        label: &str,
        bundle_paths: &[PathBuf],
        force_reload: bool,
    ) -> Result<Resource, String> {
        if sys::loaded_library().is_none() {
            return Err("MaaFramework 运行时未加载".into());
        }
        if !force_reload
            && self.loaded_bundles == bundle_paths
            && let Some(existing) = &self.resource
            && existing.loaded()
        {
            return Ok(existing.clone());
        }

        let res = Resource::new().map_err(|e| format!("创建 Resource 失败：{e}"))?;
        if bundle_paths.is_empty() {
            return Err(format!("资源「{label}」未配置任何 path"));
        }
        for path in bundle_paths {
            if !path.exists() {
                let msg = format!("资源路径不存在：{}", path.display());
                self.emitter.emit(EngineEvent::ResourcesError(msg.clone()));
                self.emitter.log(LogLevel::Error, "资源", msg.clone());
                return Err(msg);
            }
            let job = res
                .post_bundle(&path.to_string_lossy())
                .map_err(|e| format!("加载资源 {} 失败：{e}", path.display()))?;
            let st = job.wait();
            if st != MaaStatus::SUCCEEDED {
                let details = res
                    .get_load_detail(job.id)
                    .ok()
                    .flatten()
                    .and_then(|d| d.errors)
                    .map(|errs| format_resource_load_errors(&errs))
                    .unwrap_or_default();
                for line in &details {
                    self.emitter.log(LogLevel::Error, "资源校验", line.clone());
                }
                let msg = if let Some(first) = details.first() {
                    format!(
                        "资源 {} 加载失败（状态码={}）：{first}",
                        path.display(),
                        st.0
                    )
                } else {
                    format!(
                        "资源 {} 加载失败（状态码={}），请检查 pipeline JSON 语法。",
                        path.display(),
                        st.0
                    )
                };
                self.emitter.emit(EngineEvent::ResourcesError(msg.clone()));
                self.emitter.log(LogLevel::Error, "资源", msg.clone());
                return Err(msg);
            }
        }

        let mut nodes = res.node_list().unwrap_or_default();
        nodes.sort();
        self.emitter.log(
            LogLevel::Success,
            "资源",
            format!(
                "已加载资源「{label}」，共 {} 个 Pipeline 节点。",
                nodes.len()
            ),
        );
        self.emitter.emit(EngineEvent::ResourcesLoaded {
            label: label.to_owned(),
            nodes,
        });
        self.loaded_bundles = bundle_paths.to_vec();
        self.resource = Some(res.clone());
        Ok(res)
    }

    fn fail_screencap(&self, level: LogLevel, msg: impl Into<String>) {
        let msg = msg.into();
        self.emitter.log(level, "截屏", msg.clone());
        self.emitter.emit(EngineEvent::ScreencapFailed(msg));
    }

    fn screencap(&self) {
        let Some(ctrl) = &self.controller else {
            self.fail_screencap(LogLevel::Warning, "尚未连接游戏窗口，无法截屏。");
            return;
        };
        let status = match ctrl.post_screencap() {
            Ok(id) => ctrl.wait(id),
            Err(err) => {
                self.fail_screencap(LogLevel::Error, format!("发起截屏失败：{err}"));
                return;
            }
        };
        if status != MaaStatus::SUCCEEDED {
            self.fail_screencap(
                LogLevel::Error,
                format!(
                    "截屏失败（状态码={}）。若游戏最小化请先还原，或切换「前台兼容 / PrintWindow」模式。",
                    status.0
                ),
            );
            return;
        }
        let buf = match ctrl.cached_image() {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => {
                self.fail_screencap(LogLevel::Error, "截屏缓冲区为空。");
                return;
            }
            Err(err) => {
                self.fail_screencap(LogLevel::Error, format!("读取截屏缓冲区失败：{err}"));
                return;
            }
        };

        match decode_image_buffer(&buf) {
            Ok(frame) => {
                self.emitter.log(
                    LogLevel::Success,
                    "截屏",
                    format!("截屏成功：{}×{}", frame.width, frame.height),
                );
                self.emitter.emit(EngineEvent::FrameCaptured(frame));
            }
            Err(err) => {
                self.fail_screencap(LogLevel::Error, format!("解码截图失败：{err}"));
            }
        }
    }

    fn abort_queue_early(&self, total: usize, level: LogLevel, summary: impl Into<String>) {
        let summary = summary.into();
        self.emitter.log(level, "执行", summary.clone());
        self.emitter
            .emit(EngineEvent::RunStateChanged(RunState::Idle));
        self.emitter.emit(EngineEvent::QueueFinished {
            outcome: QueueOutcome::Failed,
            completed: 0,
            total,
            summary,
        });
    }

    fn run_queue(
        &mut self,
        tasks: Vec<QueuedTask>,
        resource_label: &str,
        bundle_paths: &[PathBuf],
    ) {
        let total_runs: usize = tasks.iter().map(|t| t.repeat.max(1) as usize).sum();
        if tasks.is_empty() {
            self.abort_queue_early(0, LogLevel::Warning, "任务队列为空，请先勾选至少一项任务。");
            return;
        }
        let Some(ctrl) = self.controller.clone() else {
            self.abort_queue_early(
                total_runs,
                LogLevel::Warning,
                "请先连接游戏窗口后再启动任务。",
            );
            return;
        };
        if self.stop_flag.load(Ordering::SeqCst) {
            self.stop_flag.store(false, Ordering::SeqCst);
            let summary = format!("已手动停止（已完成 0/{total_runs} 轮）");
            self.emitter.log(LogLevel::Warning, "执行", summary.clone());
            self.emitter
                .emit(EngineEvent::RunStateChanged(RunState::Idle));
            self.emitter.emit(EngineEvent::QueueFinished {
                outcome: QueueOutcome::Cancelled,
                completed: 0,
                total: total_runs,
                summary,
            });
            return;
        }
        let res = match self.ensure_resources(resource_label, bundle_paths, false) {
            Ok(r) => r,
            Err(err) => {
                self.emitter
                    .emit(EngineEvent::RunStateChanged(RunState::Idle));
                self.emitter.emit(EngineEvent::QueueFinished {
                    outcome: QueueOutcome::Failed,
                    completed: 0,
                    total: total_runs,
                    summary: err,
                });
                return;
            }
        };

        let tasker = match Tasker::new() {
            Ok(t) => t,
            Err(err) => {
                self.abort_queue_early(
                    total_runs,
                    LogLevel::Error,
                    format!("创建 Tasker 失败：{err}"),
                );
                return;
            }
        };
        if let Err(err) = tasker.bind_resource(&res) {
            self.abort_queue_early(total_runs, LogLevel::Error, format!("绑定资源失败：{err}"));
            return;
        }
        if let Err(err) = tasker.bind_controller(&ctrl) {
            self.abort_queue_early(
                total_runs,
                LogLevel::Error,
                format!("绑定控制器失败：{err}"),
            );
            return;
        }

        let sink_emitter = self.emitter.clone();
        let _ = tasker.add_sink(move |msg, details| {
            handle_tasker_notification(&sink_emitter, msg, details);
        });
        let ctx_emitter = self.emitter.clone();
        let _ = tasker.add_context_sink(move |msg, details| {
            handle_context_notification(&ctx_emitter, msg, details);
        });

        if let Ok(mut slot) = self.active_tasker.lock() {
            *slot = Some(tasker.clone());
        }
        let mut completed_runs: usize = 0;
        let mut outcome = QueueOutcome::Succeeded;
        let mut summary = String::new();

        'outer: for (task_idx, task) in tasks.iter().enumerate() {
            let repeats = task.repeat.max(1);
            for run_idx in 1..=repeats {
                if self.stop_flag.load(Ordering::SeqCst) {
                    outcome = QueueOutcome::Cancelled;
                    summary = format!("已手动停止（已完成 {completed_runs}/{total_runs} 轮）");
                    break 'outer;
                }
                self.emitter
                    .emit(EngineEvent::RunStateChanged(RunState::Running {
                        task_index: task_idx + 1,
                        task_total: tasks.len(),
                        task_label: task.label.clone(),
                        run_index: run_idx,
                        run_total: repeats,
                        current_node: task.entry.clone(),
                    }));
                self.emitter.log(
                    LogLevel::Info,
                    "执行",
                    format!(
                        "开始任务「{}」（第 {run_idx}/{repeats} 轮，入口 {}）",
                        task.label, task.entry
                    ),
                );

                let status = match tasker.post_task(&task.entry, &task.pipeline_override_json) {
                    Ok(job) => job.wait(),
                    Err(err) => {
                        outcome = QueueOutcome::Failed;
                        summary = format!("提交任务「{}」失败：{err}", task.label);
                        self.emitter.log(LogLevel::Error, "执行", summary.clone());
                        break 'outer;
                    }
                };

                if status == MaaStatus::SUCCEEDED {
                    completed_runs += 1;
                    self.emitter.log(
                        LogLevel::Success,
                        "执行",
                        format!("任务「{}」第 {run_idx}/{repeats} 轮完成。", task.label),
                    );
                } else if status == MaaStatus::CANCELLED || self.stop_flag.load(Ordering::SeqCst) {
                    outcome = QueueOutcome::Cancelled;
                    summary = format!(
                        "任务「{}」已取消（已完成 {completed_runs}/{total_runs} 轮）",
                        task.label
                    );
                    self.emitter.log(LogLevel::Warning, "执行", summary.clone());
                    break 'outer;
                } else {
                    outcome = QueueOutcome::Failed;
                    summary = format!(
                        "任务「{}」第 {run_idx}/{repeats} 轮失败（状态码={}）",
                        task.label, status.0
                    );
                    self.emitter.log(LogLevel::Error, "执行", summary.clone());
                    break 'outer;
                }
            }
        }

        if outcome == QueueOutcome::Succeeded {
            summary = format!("全部任务完成（共 {completed_runs}/{total_runs} 轮）");
            self.emitter.log(LogLevel::Success, "执行", summary.clone());
        }

        if let Ok(mut slot) = self.active_tasker.lock() {
            *slot = None;
        }
        self.stop_flag.store(false, Ordering::SeqCst);
        self.emitter
            .emit(EngineEvent::RunStateChanged(RunState::Idle));
        self.emitter.emit(EngineEvent::QueueFinished {
            outcome,
            completed: completed_runs,
            total: total_runs,
            summary,
        });
    }
}

fn decode_raw_bgr_or_bgra(raw: &[u8], w: i32, h: i32, c: i32) -> Option<CapturedFrame> {
    if w <= 0 || h <= 0 || (c != 3 && c != 4) {
        return None;
    }
    let pixels = (w as usize).checked_mul(h as usize)?;
    let expected_bytes = pixels.checked_mul(c as usize)?;
    if raw.len() != expected_bytes {
        return None;
    }
    let mut rgba = Vec::with_capacity(pixels.checked_mul(4)?);
    if c == 3 {
        for bgr in raw.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[bgr[2], bgr[1], bgr[0], 255]);
        }
    } else {
        for bgra in raw.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[bgra[2], bgra[1], bgra[0], bgra[3]]);
        }
    }
    Some(CapturedFrame {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

fn decode_image_buffer(
    buf: &maa_framework::buffer::MaaImageBuffer,
) -> Result<CapturedFrame, String> {
    if let Some(raw) = buf.raw_data()
        && let Some(frame) = decode_raw_bgr_or_bgra(raw, buf.width(), buf.height(), buf.channels())
    {
        return Ok(frame);
    }

    if let Some(encoded) = buf.to_vec() {
        let img =
            image::load_from_memory(&encoded).map_err(|err| format!("PNG 内存解码失败：{err}"))?;
        let rgba = img.to_rgba8();
        return Ok(CapturedFrame {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        });
    }

    Err("截图缓冲区不含有效像素数据".into())
}

fn format_resource_load_errors(
    errors: &[maa_framework::notification::ResourceLoadError],
) -> Vec<String> {
    errors
        .iter()
        .map(|err| {
            let mut parts = vec![err.code.clone()];
            if let Some(file) = &err.file {
                parts.push(format!("文件={file}"));
            }
            if let Some(node) = &err.node {
                parts.push(format!("节点={node}"));
            }
            if let Some(field) = &err.field {
                parts.push(format!("字段={field}"));
            }
            if let Some(pointer) = &err.pointer {
                parts.push(format!("位置={pointer}"));
            }
            if let Some(target) = &err.target {
                parts.push(format!("目标={target}"));
            }
            parts.join(" · ")
        })
        .collect()
}

fn handle_tasker_notification(emitter: &Emitter, msg: &str, details: &str) {
    let parsed: Value = serde_json::from_str(details).unwrap_or(Value::Null);
    let entry = parsed
        .get("entry")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let reason_suffix = parsed
        .get("reason")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
        .map(|r| format!("（原因：{r}）"))
        .unwrap_or_default();

    match msg {
        "Tasker.Task.Failed" => {
            emitter.log(
                LogLevel::Error,
                "Tasker",
                format!("流水线失败：{entry}{reason_suffix}"),
            );
        }
        "Tasker.Task.Cancelled" => {
            emitter.log(
                LogLevel::Warning,
                "Tasker",
                format!("流水线已取消：{entry}{reason_suffix}"),
            );
        }
        _ => {}
    }
}

fn handle_context_notification(emitter: &Emitter, msg: &str, details: &str) {
    let parsed: Value = serde_json::from_str(details).unwrap_or(Value::Null);
    let node_name = parsed
        .get("name")
        .or_else(|| parsed.get("node"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let reason_suffix = parsed
        .get("reason")
        .and_then(Value::as_str)
        .filter(|r| !r.is_empty())
        .map(|r| format!("（{r}）"))
        .unwrap_or_default();

    if node_name.is_empty() {
        return;
    }

    match msg {
        "Node.PipelineNode.Starting" | "Node.NextList.Starting" => {
            emitter.emit(EngineEvent::CurrentNodeChanged(node_name.to_owned()));
            emitter.log(LogLevel::Info, "节点", format!("进入节点：{node_name}"));
        }
        "Node.PipelineNode.Succeeded" => {
            emitter.log(LogLevel::Success, "节点", format!("节点完成：{node_name}"));
        }
        "Node.PipelineNode.Failed" => {
            emitter.log(
                LogLevel::Warning,
                "节点",
                format!("节点未通过：{node_name}{reason_suffix}"),
            );
        }
        "Node.PipelineNode.Cancelled" => {
            emitter.log(
                LogLevel::Warning,
                "节点",
                format!("节点已取消：{node_name}{reason_suffix}"),
            );
        }
        "Node.Recognition.Succeeded" => {
            emitter.log(LogLevel::Info, "识别", format!("命中：{node_name}"));
        }
        "Node.Action.Starting" => {
            emitter.log(LogLevel::Info, "动作", format!("执行动作：{node_name}"));
        }
        "Node.Action.Failed" => {
            emitter.log(
                LogLevel::Warning,
                "动作",
                format!("动作失败：{node_name}{reason_suffix}"),
            );
        }
        "Node.Action.Cancelled" => {
            emitter.log(
                LogLevel::Warning,
                "动作",
                format!("动作已取消：{node_name}{reason_suffix}"),
            );
        }
        "Node.WaitFreezes.Starting" => {
            emitter.log(LogLevel::Info, "等待", format!("等待画面稳定：{node_name}"));
        }
        "Node.WaitFreezes.Failed" => {
            emitter.log(
                LogLevel::Warning,
                "等待",
                format!("等待稳定超时：{node_name}{reason_suffix}"),
            );
        }
        "Node.WaitFreezes.Cancelled" => {
            emitter.log(
                LogLevel::Warning,
                "等待",
                format!("等待稳定已取消：{node_name}{reason_suffix}"),
            );
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn win32_bitflags_match_sdk_headers() {
        assert_eq!(WIN32_SCREENCAP_GDI, sys::MaaWin32ScreencapMethod_GDI as u64);
        assert_eq!(
            WIN32_SCREENCAP_FRAME_POOL,
            sys::MaaWin32ScreencapMethod_FramePool as u64
        );
        assert_eq!(
            WIN32_SCREENCAP_PRINT_WINDOW,
            sys::MaaWin32ScreencapMethod_PrintWindow as u64
        );
        assert_eq!(WIN32_INPUT_SEIZE, sys::MaaWin32InputMethod_Seize as u64);
        assert_eq!(
            WIN32_INPUT_SEND_MESSAGE_WITH_CURSOR_POS,
            sys::MaaWin32InputMethod_SendMessageWithCursorPos as u64
        );
    }

    #[test]
    fn parses_method_names_with_safe_defaults() {
        assert_eq!(
            parse_screencap_method("Background"),
            WIN32_SCREENCAP_BACKGROUND
        );
        assert_eq!(
            parse_screencap_method("FramePool"),
            WIN32_SCREENCAP_FRAME_POOL
        );
        assert_eq!(
            parse_screencap_method("PrintWindow"),
            WIN32_SCREENCAP_PRINT_WINDOW
        );
        assert_eq!(
            parse_screencap_method("unknown"),
            WIN32_SCREENCAP_BACKGROUND
        );
        assert_eq!(
            parse_input_method("Seize", WIN32_INPUT_SEND_MESSAGE),
            WIN32_INPUT_SEIZE
        );
        assert_eq!(
            parse_input_method("", WIN32_INPUT_SEND_MESSAGE),
            WIN32_INPUT_SEND_MESSAGE
        );
    }

    struct DummyController {
        png: Vec<u8>,
    }

    impl maa_framework::custom_controller::CustomControllerCallback for DummyController {
        fn connect(&self) -> bool {
            true
        }
        fn request_uuid(&self) -> Option<String> {
            Some("maa5771-test-dummy".into())
        }
        fn screencap(&self) -> Option<Vec<u8>> {
            Some(self.png.clone())
        }
        fn click(&self, _x: i32, _y: i32) -> bool {
            true
        }
    }

    #[test]
    fn loads_runtime_bundle_and_runs_startup_check_when_sdk_present() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let paths = AppPaths::from_root(root);
        let Some(lib_path) = paths.locate_maa_library("") else {
            // Allow `cargo test` to pass on machines without MaaFramework dynamic library installed.
            return;
        };
        if sys::loaded_library().is_none() {
            load_library(&lib_path).expect("load MaaFramework dynamic library");
        }
        assert!(maa_version().starts_with("v6."));

        // Encode a 160x90 synthetic PNG for the headless CustomController.
        let img = image::RgbaImage::from_pixel(160, 90, image::Rgba([24, 42, 64, 255]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut cursor, image::ImageFormat::Png)
            .expect("encode png");

        let ctrl = Controller::new_custom(DummyController {
            png: cursor.into_inner(),
        })
        .expect("create custom controller");
        let cid = ctrl.post_connection().expect("post_connection");
        assert_eq!(ctrl.wait(cid), MaaStatus::SUCCEEDED);

        let sid = ctrl.post_screencap().expect("post_screencap");
        assert_eq!(ctrl.wait(sid), MaaStatus::SUCCEEDED);
        let buf = ctrl.cached_image().expect("cached_image");
        let frame = decode_image_buffer(&buf).expect("decode buffer");
        assert!(frame.width > 0 && frame.height > 0);

        let res = Resource::new().expect("create resource");
        let bundle = root.join("resource").join("base");
        let job = res
            .post_bundle(&bundle.to_string_lossy())
            .expect("post_bundle");
        assert_eq!(job.wait(), MaaStatus::SUCCEEDED);
        let nodes = res.node_list().expect("node_list");
        assert!(nodes.iter().any(|n| n == "M5771_StartupCheck"));
        assert!(nodes.iter().any(|n| n == "M5771_EventRepeat_Entry"));

        let tasker = Tasker::new().expect("create tasker");
        tasker.bind_resource(&res).expect("bind_resource");
        tasker.bind_controller(&ctrl).expect("bind_controller");
        assert!(tasker.inited());

        let tjob = tasker
            .post_task("M5771_StartupCheck", "{}")
            .expect("post_task");
        assert_eq!(tjob.wait(), MaaStatus::SUCCEEDED);
    }

    #[test]
    fn decode_raw_bgr_and_bgra_validates_stride_length() {
        let bgr = [10u8, 20, 30, 40, 50, 60];
        let frame = decode_raw_bgr_or_bgra(&bgr, 2, 1, 3).expect("valid 2x1 BGR");
        assert_eq!(frame.rgba, vec![30, 20, 10, 255, 60, 50, 40, 255]);

        let bgra = [1u8, 2, 3, 200];
        let frame4 = decode_raw_bgr_or_bgra(&bgra, 1, 1, 4).expect("valid 1x1 BGRA");
        assert_eq!(frame4.rgba, vec![3, 2, 1, 200]);

        // Padded row stride (8 bytes instead of 6) must be rejected so caller falls back to PNG.
        let padded = [0u8; 8];
        assert!(decode_raw_bgr_or_bgra(&padded, 2, 1, 3).is_none());
        assert!(decode_raw_bgr_or_bgra(&bgr, 0, 1, 3).is_none());
        assert!(decode_raw_bgr_or_bgra(&bgr, 2, 1, 1).is_none());
    }

    #[test]
    fn formats_resource_load_diagnostics_and_routes_v6_notifications() {
        let errs = vec![maa_framework::notification::ResourceLoadError {
            code: "node_reference_not_found".into(),
            file: Some("pipeline/starter.json".into()),
            node: Some("NodeA".into()),
            pointer: Some("/NodeA/next/0".into()),
            field: Some("next".into()),
            target: Some("MissingNode".into()),
        }];
        let formatted = format_resource_load_errors(&errs);
        assert_eq!(formatted.len(), 1);
        assert!(formatted[0].contains("node_reference_not_found"));
        assert!(formatted[0].contains("MissingNode"));

        let (tx, rx) = mpsc::channel();
        let emitter = Emitter { tx, ctx: None };
        handle_tasker_notification(
            &emitter,
            "Tasker.Task.Cancelled",
            r#"{"entry":"M5771_EventRepeat_Entry","reason":"user_stop"}"#,
        );
        handle_context_notification(
            &emitter,
            "Node.WaitFreezes.Failed",
            r#"{"name":"M5771_Event_Result","reason":"timeout"}"#,
        );
        let evts: Vec<EngineEvent> = rx.try_iter().collect();
        assert_eq!(evts.len(), 2);
        assert!(matches!(&evts[0], EngineEvent::Log(e) if e.message.contains("user_stop")));
        assert!(matches!(&evts[1], EngineEvent::Log(e) if e.message.contains("等待稳定超时")));
    }
}
