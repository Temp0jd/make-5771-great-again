//! Persistent user configuration stored in `config/config.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::art::PortraitStrength;
use crate::interface::{InterfaceManifest, OptionValue};
use crate::theme::DEFAULT_SKIN_ID;

pub const CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceBackend {
    #[default]
    Auto,
    Cpu,
    DirectMl,
    WebGpu,
}

impl InferenceBackend {
    pub const ALL: &'static [Self] = &[Self::Auto, Self::Cpu, Self::DirectMl, Self::WebGpu];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动选择 (Auto)",
            Self::Cpu => "CPU（最稳妥兼容）",
            Self::DirectMl => "DirectML（Windows GPU）",
            Self::WebGpu => "WebGPU（跨平台 GPU）",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Cpu => "CPU",
            Self::DirectMl => "DirectML",
            Self::WebGpu => "WebGPU",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Auto => "自动探测可用 GPU，不可用时回退 CPU。",
            Self::Cpu => "使用 CPU 推理，兼容性最好，速度较慢。",
            Self::DirectMl => "使用 Windows DirectML GPU 加速。",
            Self::WebGpu => "使用 WebGPU GPU 加速，支持跨平台。",
        }
    }

    pub fn needs_device_id(self) -> bool {
        matches!(self, Self::DirectMl | Self::WebGpu)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserConfig {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub selected_controller: String,
    #[serde(default)]
    pub selected_resource: String,
    /// Optional explicit window title override (empty = use controller regex / discovered window).
    #[serde(default)]
    pub window_title_filter: String,
    /// Optional explicit Win32 method overrides (empty = inherit from `interface.json`).
    #[serde(default)]
    pub screencap_override: String,
    #[serde(default)]
    pub mouse_override: String,
    #[serde(default)]
    pub keyboard_override: String,
    /// Optional custom path to `runtime/` folder or `MaaFramework.dll` / `libMaaFramework.so`.
    #[serde(default)]
    pub custom_runtime_path: String,
    /// Inference execution provider; applies when resources are (re)loaded.
    #[serde(default)]
    pub inference_backend: InferenceBackend,
    /// GPU index used by DirectML / WebGPU.
    #[serde(default)]
    pub inference_device_id: i32,
    /// Ordered task queue mirroring tasks declared in `interface.json`.
    #[serde(default)]
    pub tasks: Vec<TaskRunConfig>,
    /// Global option values (shared across all tasks).
    #[serde(default)]
    pub global_options: BTreeMap<String, OptionValue>,
    /// Controller-level option values (`controller_name -> option_name -> value`).
    #[serde(default)]
    pub controller_options: BTreeMap<String, BTreeMap<String, OptionValue>>,
    /// Resource-level option values (`resource_name -> option_name -> value`).
    #[serde(default)]
    pub resource_options: BTreeMap<String, BTreeMap<String, OptionValue>>,
    /// Diagnostics & MaaFramework global options.
    #[serde(default)]
    pub debug_save_draw: bool,
    #[serde(default = "default_true")]
    pub debug_save_on_error: bool,
    /// Visual appearance (reusing the original 5771 skins, dark mode, and portrait deck).
    #[serde(default)]
    pub ui: UiSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRunConfig {
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_repeat")]
    pub repeat: u32,
    #[serde(default)]
    pub options: BTreeMap<String, OptionValue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiSettings {
    #[serde(default = "default_skin_id")]
    pub skin_id: String,
    #[serde(default)]
    pub dark_mode: bool,
    #[serde(default = "default_true")]
    pub follow_system_dark: bool,
    #[serde(default = "default_true")]
    pub show_portrait: bool,
    #[serde(default)]
    pub portrait_left: bool,
    #[serde(default)]
    pub portrait_strength: PortraitStrength,
    /// Pinned portrait stem from `assets/art/portraits/`; empty picks the default entry.
    #[serde(default)]
    pub portrait_id: String,
    /// Use OS native window decorations instead of the custom frameless glass titlebar.
    #[serde(default)]
    pub native_titlebar: bool,
    /// Persisted inner window size `[width, height]` in logical points.
    #[serde(default)]
    pub window_size: Option<[f32; 2]>,
}

impl UiSettings {
    pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [1180.0, 760.0];
    pub const MIN_WINDOW_SIZE: [f32; 2] = [900.0, 640.0];

    /// Returns a safe initial window size clamped to sensible desktop bounds.
    pub fn resolved_window_size(&self) -> [f32; 2] {
        match self.window_size {
            Some([w, h]) if w.is_finite() && h.is_finite() => [
                w.clamp(Self::MIN_WINDOW_SIZE[0], 3840.0),
                h.clamp(Self::MIN_WINDOW_SIZE[1], 2160.0),
            ],
            _ => Self::DEFAULT_WINDOW_SIZE,
        }
    }
}

fn default_version() -> u32 {
    CONFIG_VERSION
}

fn default_true() -> bool {
    true
}

fn default_repeat() -> u32 {
    1
}

fn default_skin_id() -> String {
    DEFAULT_SKIN_ID.to_owned()
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            skin_id: DEFAULT_SKIN_ID.to_owned(),
            dark_mode: false,
            follow_system_dark: true,
            show_portrait: true,
            portrait_left: false,
            portrait_strength: PortraitStrength::default(),
            portrait_id: String::new(),
            native_titlebar: false,
            window_size: None,
        }
    }
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            selected_controller: String::new(),
            selected_resource: String::new(),
            window_title_filter: String::new(),
            screencap_override: String::new(),
            mouse_override: String::new(),
            keyboard_override: String::new(),
            custom_runtime_path: String::new(),
            inference_backend: InferenceBackend::default(),
            inference_device_id: 0,
            tasks: Vec::new(),
            global_options: BTreeMap::new(),
            controller_options: BTreeMap::new(),
            resource_options: BTreeMap::new(),
            debug_save_draw: false,
            debug_save_on_error: true,
            ui: UiSettings::default(),
        }
    }
}

impl UserConfig {
    /// Load user config from disk, returning defaults if missing.
    pub fn load_or_default(path: &Path) -> Result<Self, String> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("无法读取配置文件 {}: {err}", path.display()))?;
        serde_json::from_str(&raw)
            .map_err(|err| format!("配置文件 {} 解析失败: {err}", path.display()))
    }

    /// Persist config atomically (write temp file then rename) so crashes never truncate it.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("无法创建配置目录 {}: {err}", parent.display()))?;
        }
        let body =
            serde_json::to_string_pretty(self).map_err(|err| format!("序列化配置失败: {err}"))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, body)
            .map_err(|err| format!("写入临时配置 {} 失败: {err}", tmp.display()))?;
        fs::rename(&tmp, path)
            .or_else(|_| {
                let _ = fs::remove_file(path);
                fs::rename(&tmp, path)
            })
            .map_err(|err| format!("保存配置 {} 失败: {err}", path.display()))
    }

    /// Reconcile saved config against a loaded `interface.json` manifest:
    /// - ensures selected controller/resource point to existing items;
    /// - preserves saved task ordering, enabled flag, repeat count, and option values;
    /// - appends newly added tasks from the manifest and seeds missing option defaults.
    pub fn reconcile(&mut self, manifest: &InterfaceManifest) {
        if !manifest
            .controller
            .iter()
            .any(|c| c.name == self.selected_controller)
        {
            self.selected_controller = manifest
                .controller
                .first()
                .map(|c| c.name.clone())
                .unwrap_or_default();
        }
        if !manifest
            .resource
            .iter()
            .any(|r| r.name == self.selected_resource)
        {
            self.selected_resource = manifest
                .resource
                .first()
                .map(|r| r.name.clone())
                .unwrap_or_default();
        }

        // Seed global options.
        for opt_name in &manifest.global_option {
            if let Some(def) = manifest.option.get(opt_name) {
                self.global_options
                    .entry(opt_name.clone())
                    .or_insert_with(|| def.default_value());
            }
        }

        // Seed controller-level options.
        for ctrl in &manifest.controller {
            let entry = self
                .controller_options
                .entry(ctrl.name.clone())
                .or_default();
            for opt_name in &ctrl.option {
                if let Some(def) = manifest.option.get(opt_name) {
                    entry
                        .entry(opt_name.clone())
                        .or_insert_with(|| def.default_value());
                }
            }
        }

        // Seed resource-level options.
        for res in &manifest.resource {
            let entry = self.resource_options.entry(res.name.clone()).or_default();
            for opt_name in &res.option {
                if let Some(def) = manifest.option.get(opt_name) {
                    entry
                        .entry(opt_name.clone())
                        .or_insert_with(|| def.default_value());
                }
            }
        }

        // Retain known tasks in user-chosen order and seed any newly added options.
        let mut retained = Vec::with_capacity(manifest.task.len());
        for mut saved in std::mem::take(&mut self.tasks) {
            if let Some(spec) = manifest.find_task(&saved.name) {
                saved.repeat = saved.repeat.clamp(1, 9999);
                for opt_name in &spec.option {
                    if let Some(def) = manifest.option.get(opt_name) {
                        saved
                            .options
                            .entry(opt_name.clone())
                            .or_insert_with(|| def.default_value());
                    }
                }
                retained.push(saved);
            }
        }

        // Append tasks newly introduced by `interface.json`.
        for spec in &manifest.task {
            if retained.iter().any(|t| t.name == spec.name) {
                continue;
            }
            let mut options = BTreeMap::new();
            for opt_name in &spec.option {
                if let Some(def) = manifest.option.get(opt_name) {
                    options.insert(opt_name.clone(), def.default_value());
                }
            }
            retained.push(TaskRunConfig {
                name: spec.name.clone(),
                enabled: spec.default_check,
                repeat: 1,
                options,
            });
        }
        self.tasks = retained;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconcile_preserves_order_and_appends_new_tasks() {
        let json = r#"{
            "interface_version": 2,
            "name": "Demo",
            "controller": [{"name": "c1", "type": "Win32"}],
            "resource": [{"name": "r1", "path": ["{PROJECT_DIR}/resource/base"]}],
            "task": [
                {"name": "A", "entry": "NodeA", "default_check": true},
                {"name": "B", "entry": "NodeB", "default_check": false},
                {"name": "C", "entry": "NodeC", "default_check": true}
            ]
        }"#;
        let manifest = InterfaceManifest::from_json_str(json).expect("valid manifest");
        let mut cfg = UserConfig {
            tasks: vec![
                TaskRunConfig {
                    name: "B".into(),
                    enabled: true,
                    repeat: 5,
                    options: BTreeMap::new(),
                },
                TaskRunConfig {
                    name: "Removed".into(),
                    enabled: true,
                    repeat: 1,
                    options: BTreeMap::new(),
                },
            ],
            ..Default::default()
        };
        cfg.reconcile(&manifest);

        assert_eq!(cfg.selected_controller, "c1");
        assert_eq!(cfg.selected_resource, "r1");
        let names: Vec<_> = cfg.tasks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["B", "A", "C"]);
        assert!(cfg.tasks[0].enabled);
        assert_eq!(cfg.tasks[0].repeat, 5);
        assert!(cfg.tasks[1].enabled);
        assert!(cfg.tasks[2].enabled);
    }

    #[test]
    fn save_and_reload_roundtrip() {
        let dir = std::env::temp_dir().join(format!("maa5771-cfg-test-{}", std::process::id()));
        let path = dir.join("config.json");
        let mut cfg = UserConfig {
            selected_controller: "win32_bg".into(),
            ..UserConfig::default()
        };
        cfg.ui.dark_mode = true;
        cfg.save(&path).expect("save");
        let loaded = UserConfig::load_or_default(&path).expect("load");
        assert_eq!(loaded.selected_controller, "win32_bg");
        assert!(loaded.ui.dark_mode);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inference_settings_are_backward_compatible_and_roundtrip() {
        let old: UserConfig = serde_json::from_str(r#"{"selected_controller":"c1"}"#)
            .expect("old config without inference settings");
        assert_eq!(old.inference_backend, InferenceBackend::Auto);
        assert_eq!(old.inference_device_id, 0);

        for backend in InferenceBackend::ALL {
            let cfg = UserConfig {
                inference_backend: *backend,
                inference_device_id: 2,
                ..Default::default()
            };
            let json = serde_json::to_string(&cfg).expect("serialize");
            let value: serde_json::Value = serde_json::from_str(&json).expect("json");
            assert_eq!(value["inference_device_id"], 2);
            let loaded: UserConfig = serde_json::from_value(value).expect("deserialize");
            assert_eq!(loaded.inference_backend, *backend);
            assert_eq!(loaded.inference_device_id, 2);
        }
        assert_eq!(InferenceBackend::default(), InferenceBackend::Auto);
        assert!(InferenceBackend::DirectMl.needs_device_id());
        assert!(InferenceBackend::WebGpu.needs_device_id());
        assert!(!InferenceBackend::Auto.needs_device_id());
        assert!(!InferenceBackend::Cpu.needs_device_id());
        assert_eq!(InferenceBackend::Cpu.short_label(), "CPU");
        assert_eq!(InferenceBackend::Auto.label(), "自动选择 (Auto)");
        assert!(!InferenceBackend::WebGpu.description().is_empty());
    }

    #[test]
    fn resolved_window_size_clamps_bounds() {
        let mut ui = UiSettings::default();
        assert_eq!(ui.resolved_window_size(), UiSettings::DEFAULT_WINDOW_SIZE);
        ui.window_size = Some([400.0, 300.0]);
        assert_eq!(ui.resolved_window_size(), UiSettings::MIN_WINDOW_SIZE);
        ui.window_size = Some([9999.0, 5000.0]);
        assert_eq!(ui.resolved_window_size(), [3840.0, 2160.0]);
        ui.window_size = Some([f32::NAN, 800.0]);
        assert_eq!(ui.resolved_window_size(), UiSettings::DEFAULT_WINDOW_SIZE);
        ui.window_size = Some([1320.0, 820.0]);
        assert_eq!(ui.resolved_window_size(), [1320.0, 820.0]);
    }
}
