//! Lossless visual workflow workspace backed directly by standard
//! MAA ProjectInterface V2 (`interface.json`) and Pipeline v2 (`pipeline/**/*.json`).
//!
//! Editing tasks and nodes in the built-in「流程」tab modifies only the fields
//! the user touches and preserves unknown/advanced JSON keys (`controller`,
//! `resource`, `option`, `global_option`, `focus`, `attach`, `And`/`Or`, etc.)
//! so external tools like VS Code and MaaPipelineEditor remain 100% compatible.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Starter presets offered in the「新建流程」wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlowTemplateKind {
    Blank,
    SequentialClick,
    FarmingLoop,
}

impl FlowTemplateKind {
    pub const ALL: [Self; 3] = [Self::Blank, Self::SequentialClick, Self::FarmingLoop];

    pub fn label(self) -> &'static str {
        match self {
            Self::Blank => "空白起步（1 步）",
            Self::SequentialClick => "顺序点击（3 步）",
            Self::FarmingLoop => "循环刷关骨架（5 步）",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Blank => "创建 1 个找图并点击步骤，随后自由追加任意步骤或分支。",
            Self::SequentialClick => "依次点击步骤 1 → 步骤 2 → 步骤 3，适合领奖、签到、固定操作。",
            Self::FarmingLoop => {
                "内置「入口检测 → 开始挑战 → 等待结算 → 再次挑战循环 + 体力不足停止」完整骨架。"
            }
        }
    }
}

/// Quick-add presets in the step toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepPreset {
    TemplateClick,
    OcrClick,
    WaitDelay,
    PressKey,
    StopTask,
}

impl StepPreset {
    pub fn button_label(self) -> &'static str {
        match self {
            Self::TemplateClick => "+ 找图点击",
            Self::OcrClick => "+ 识字点击",
            Self::WaitDelay => "+ 等待/分支",
            Self::PressKey => "+ 键盘按键",
            Self::StopTask => "+ 停止任务",
        }
    }
}

/// Result of reordering a step inside a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReorderOutcome {
    SwappedChain,
    ReorderedFileOnly,
    NoOp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticLevel {
    Error,
    Warning,
}

#[derive(Debug, Clone)]
pub struct FlowDiagnostic {
    pub level: DiagnosticLevel,
    pub message: String,
    pub node_name: Option<String>,
    pub missing_template: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SaveReport {
    pub saved_interface: bool,
    pub saved_files: Vec<String>,
    pub removed_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct GroupSummary {
    pub name: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct TaskEntry {
    pub name: String,
    pub label: String,
    pub description: String,
    pub entry: String,
    pub default_check: bool,
    pub group: Vec<String>,
    /// Preserved optional task fields (`option`, `resource`, `controller`, `pipeline_override`, etc.).
    pub extra: Map<String, Value>,
}

impl TaskEntry {
    pub fn display_name(&self) -> &str {
        if self.label.trim().is_empty() {
            &self.name
        } else {
            &self.label
        }
    }

    fn from_value(val: &Value) -> Option<Self> {
        let obj = val.as_object()?;
        let name = obj.get("name")?.as_str()?.to_owned();
        let entry = obj
            .get("entry")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let label = obj
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .or_else(|| obj.get("doc").and_then(Value::as_str))
            .or_else(|| obj.get("desc").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned();
        let default_check = obj
            .get("default_check")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let group = match obj.get("group") {
            Some(Value::String(s)) if !s.trim().is_empty() => vec![s.clone()],
            Some(Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .filter(|s| !s.trim().is_empty())
                .collect(),
            _ => Vec::new(),
        };

        let mut extra = obj.clone();
        for key in [
            "name",
            "label",
            "entry",
            "default_check",
            "description",
            "group",
        ] {
            extra.remove(key);
        }

        Some(Self {
            name,
            label,
            description,
            entry,
            default_check,
            group,
            extra,
        })
    }

    fn to_value(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("name".into(), Value::String(self.name.clone()));
        if !self.label.trim().is_empty() {
            obj.insert("label".into(), Value::String(self.label.trim().to_owned()));
        }
        obj.insert("entry".into(), Value::String(self.entry.clone()));
        obj.insert("default_check".into(), Value::Bool(self.default_check));
        if !self.group.is_empty() {
            obj.insert(
                "group".into(),
                Value::Array(self.group.iter().cloned().map(Value::String).collect()),
            );
        }
        if !self.description.trim().is_empty() {
            obj.insert(
                "description".into(),
                Value::String(self.description.trim().to_owned()),
            );
        }
        for (k, v) in &self.extra {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(obj)
    }
}

/// Target coordinate/node specification for `Click`, `LongPress`, and `Swipe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetDraft {
    SelfMatch,
    Point([i32; 2]),
    Rect([i32; 4]),
    NodeRef(String),
}

impl TargetDraft {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::SelfMatch => "命中位置（自动）",
            Self::Point(_) => "固定坐标 [x, y]",
            Self::Rect(_) => "固定区域 [x, y, w, h]",
            Self::NodeRef(_) => "引用其他步骤结果",
        }
    }

    fn from_value(val: Option<&Value>) -> Self {
        match val {
            None | Some(Value::Bool(true)) => Self::SelfMatch,
            Some(Value::String(s)) => Self::NodeRef(s.clone()),
            Some(Value::Array(arr)) if arr.len() == 2 => {
                let x = arr[0].as_i64().unwrap_or(0) as i32;
                let y = arr[1].as_i64().unwrap_or(0) as i32;
                Self::Point([x, y])
            }
            Some(Value::Array(arr)) if arr.len() == 4 => {
                let x = arr[0].as_i64().unwrap_or(0) as i32;
                let y = arr[1].as_i64().unwrap_or(0) as i32;
                let w = arr[2].as_i64().unwrap_or(0) as i32;
                let h = arr[3].as_i64().unwrap_or(0) as i32;
                Self::Rect([x, y, w, h])
            }
            _ => Self::SelfMatch,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::SelfMatch => Value::Bool(true),
            Self::Point([x, y]) => json!([x, y]),
            Self::Rect([x, y, w, h]) => json!([x, y, w, h]),
            Self::NodeRef(s) => Value::String(s.clone()),
        }
    }
}

/// Supported visual recognition editors plus lossless raw fallback.
#[derive(Debug, Clone)]
pub enum RecognitionDraft {
    DirectHit {
        roi: Option<[i32; 4]>,
        extra: Map<String, Value>,
    },
    TemplateMatch {
        templates: Vec<String>,
        threshold: f64,
        roi: Option<[i32; 4]>,
        green_mask: bool,
        extra: Map<String, Value>,
    },
    Ocr {
        expected: Vec<String>,
        threshold: Option<f64>,
        roi: Option<[i32; 4]>,
        only_rec: bool,
        condition: String,
        color_filter: String,
        replace: Vec<(String, String)>,
        model: String,
        engine: String,
        extra: Map<String, Value>,
    },
    And {
        all_of: Vec<Value>,
        box_index: Option<i32>,
        extra: Map<String, Value>,
    },
    Or {
        any_of: Vec<Value>,
        extra: Map<String, Value>,
    },
    ColorMatch {
        method: i32,
        lower: Vec<i32>,
        upper: Vec<i32>,
        count: u32,
        roi: Option<[i32; 4]>,
        connected: bool,
        extra: Map<String, Value>,
    },
    CustomRaw {
        kind: String,
        raw: Value,
    },
}

impl RecognitionDraft {
    pub fn kind_id(&self) -> &str {
        match self {
            Self::DirectHit { .. } => "DirectHit",
            Self::TemplateMatch { .. } => "TemplateMatch",
            Self::Ocr { .. } => "OCR",
            Self::ColorMatch { .. } => "ColorMatch",
            Self::And { .. } => "And",
            Self::Or { .. } => "Or",
            Self::CustomRaw { kind, .. } => kind.as_str(),
        }
    }

    pub fn kind_label_zh(&self) -> String {
        match self {
            Self::DirectHit { .. } => "直接执行（DirectHit）".to_owned(),
            Self::TemplateMatch { .. } => "找图匹配（TemplateMatch）".to_owned(),
            Self::Ocr { .. } => "文字识别（OCR）".to_owned(),
            Self::ColorMatch { .. } => "颜色匹配（ColorMatch）".to_owned(),
            Self::And { .. } => "全部满足（And）".to_owned(),
            Self::Or { .. } => "任一满足（Or）".to_owned(),
            Self::CustomRaw { kind, .. } => format!("高级识别（{kind}）"),
        }
    }

    pub fn roi(&self) -> Option<[i32; 4]> {
        match self {
            Self::DirectHit { roi, .. }
            | Self::TemplateMatch { roi, .. }
            | Self::Ocr { roi, .. }
            | Self::ColorMatch { roi, .. } => *roi,
            Self::And { .. } | Self::Or { .. } => None,
            Self::CustomRaw { .. } => None,
        }
    }

    pub fn switch_kind(&mut self, target_kind: &str, default_template: &str) {
        if self.kind_id() == target_kind {
            return;
        }
        let prev_roi = self.roi();
        *self = match target_kind {
            "DirectHit" => Self::DirectHit {
                roi: prev_roi,
                extra: Map::new(),
            },
            "TemplateMatch" => Self::TemplateMatch {
                templates: vec![default_template.to_owned()],
                threshold: 0.80,
                roi: prev_roi,
                green_mask: false,
                extra: Map::new(),
            },
            "OCR" => Self::Ocr {
                expected: vec!["确认".to_owned()],
                threshold: Some(0.30),
                roi: prev_roi,
                only_rec: false,
                condition: String::new(),
                color_filter: String::new(),
                replace: Vec::new(),
                model: String::new(),
                engine: String::new(),
                extra: Map::new(),
            },
            "And" => Self::And {
                all_of: vec![Value::String(default_template.to_owned())],
                box_index: None,
                extra: Map::new(),
            },
            "Or" => Self::Or {
                any_of: vec![Value::String(default_template.to_owned())],
                extra: Map::new(),
            },
            "ColorMatch" => Self::ColorMatch {
                method: 4,
                lower: vec![200, 180, 80],
                upper: vec![255, 240, 160],
                count: 20,
                roi: prev_roi,
                connected: false,
                extra: Map::new(),
            },
            _ => return,
        };
    }

    fn summary_zh(&self) -> String {
        match self {
            Self::DirectHit { .. } => "直接执行".to_owned(),
            Self::TemplateMatch { templates, .. } => {
                let first = templates
                    .first()
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("未选图");
                if templates.len() > 1 {
                    format!("找图 {first} (+{})", templates.len() - 1)
                } else {
                    format!("找图 {first}")
                }
            }
            Self::Ocr { expected, .. } => {
                let first = expected
                    .first()
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("任意文字");
                format!("识字「{first}」")
            }
            Self::And { all_of, .. } => format!("全部满足 {} 项", all_of.len()),
            Self::Or { any_of, .. } => format!("任一满足 {} 项", any_of.len()),
            Self::ColorMatch { method, count, .. } => {
                let space = match method {
                    40 => "HSV",
                    6 => "GRAY",
                    _ => "RGB",
                };
                format!("颜色 {space} ≥{count}px")
            }
            Self::CustomRaw { kind, .. } => format!("高级:{kind}"),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::DirectHit { roi, extra } => {
                let mut param = extra.clone();
                if let Some(r) = roi {
                    param.insert("roi".into(), rect_to_value(*r));
                }
                build_typed_obj("DirectHit", param)
            }
            Self::TemplateMatch {
                templates,
                threshold,
                roi,
                green_mask,
                extra,
            } => {
                let mut param = extra.clone();
                let cleaned: Vec<String> = templates
                    .iter()
                    .map(|s| s.trim().replace('\\', "/"))
                    .filter(|s| !s.is_empty())
                    .collect();
                match cleaned.len() {
                    0 => {}
                    1 => {
                        param.insert("template".into(), Value::String(cleaned[0].clone()));
                    }
                    _ => {
                        param.insert(
                            "template".into(),
                            Value::Array(cleaned.into_iter().map(Value::String).collect()),
                        );
                    }
                }
                param.insert(
                    "threshold".into(),
                    json!(round2(threshold.clamp(0.01, 1.0))),
                );
                if let Some(r) = roi {
                    param.insert("roi".into(), rect_to_value(*r));
                }
                if *green_mask {
                    param.insert("green_mask".into(), Value::Bool(true));
                }
                build_typed_obj("TemplateMatch", param)
            }
            Self::Ocr {
                expected,
                threshold,
                roi,
                only_rec,
                condition,
                color_filter,
                replace,
                model,
                engine,
                extra,
            } => {
                let mut param = extra.clone();
                let cleaned: Vec<String> = expected
                    .iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                match cleaned.len() {
                    0 => {}
                    1 => {
                        param.insert("expected".into(), Value::String(cleaned[0].clone()));
                    }
                    _ => {
                        param.insert(
                            "expected".into(),
                            Value::Array(cleaned.into_iter().map(Value::String).collect()),
                        );
                    }
                }
                if let Some(t) = threshold {
                    param.insert("threshold".into(), json!(round2(t.clamp(0.01, 1.0))));
                }
                if let Some(r) = roi {
                    param.insert("roi".into(), rect_to_value(*r));
                }
                if *only_rec {
                    param.insert("only_rec".into(), Value::Bool(true));
                }
                if !condition.trim().is_empty() {
                    param.insert("condition".into(), Value::String(condition.clone()));
                }
                if !color_filter.trim().is_empty() {
                    param.insert("color_filter".into(), Value::String(color_filter.clone()));
                }
                if !replace.is_empty() {
                    param.insert(
                        "replace".into(),
                        Value::Array(replace.iter().map(|(a, b)| json!([a, b])).collect()),
                    );
                }
                if !model.trim().is_empty() {
                    param.insert("model".into(), Value::String(model.clone()));
                }
                if engine == "WeChatOCR" {
                    param.insert("engine".into(), Value::String(engine.clone()));
                }
                build_typed_obj("OCR", param)
            }
            Self::ColorMatch {
                method,
                lower,
                upper,
                count,
                roi,
                connected,
                extra,
            } => {
                let mut param = extra.clone();
                if *method != 4 {
                    param.insert("method".into(), json!(method));
                }
                let channels = if *method == 6 { 1 } else { 3 };
                let lo: Vec<i32> = (0..channels)
                    .map(|i| lower.get(i).copied().unwrap_or(0).clamp(0, 255))
                    .collect();
                let hi: Vec<i32> = (0..channels)
                    .map(|i| upper.get(i).copied().unwrap_or(255).clamp(0, 255))
                    .collect();
                param.insert("lower".into(), json!(lo));
                param.insert("upper".into(), json!(hi));
                if *count > 1 {
                    param.insert("count".into(), json!(count));
                }
                if let Some(r) = roi {
                    param.insert("roi".into(), rect_to_value(*r));
                }
                if *connected {
                    param.insert("connected".into(), Value::Bool(true));
                }
                build_typed_obj("ColorMatch", param)
            }
            Self::And {
                all_of,
                box_index,
                extra,
            } => {
                let mut param = extra.clone();
                param.insert("all_of".into(), Value::Array(all_of.clone()));
                if let Some(index) = box_index {
                    param.insert("box_index".into(), json!(index));
                }
                build_typed_obj("And", param)
            }
            Self::Or { any_of, extra } => {
                let mut param = extra.clone();
                param.insert("any_of".into(), Value::Array(any_of.clone()));
                build_typed_obj("Or", param)
            }
            Self::CustomRaw { raw, .. } => raw.clone(),
        }
    }

    fn referenced_templates(&self) -> Vec<String> {
        match self {
            Self::TemplateMatch { templates, .. } => templates
                .iter()
                .map(|s| s.trim().replace('\\', "/"))
                .filter(|s| !s.is_empty())
                .collect(),
            Self::And { all_of, .. } => all_of
                .iter()
                .flat_map(inline_recognition_templates)
                .collect(),
            Self::Or { any_of, .. } => any_of
                .iter()
                .flat_map(inline_recognition_templates)
                .collect(),
            _ => Vec::new(),
        }
    }

    fn rewrite_node_ref(&mut self, old_name: &str, new_name: &str) {
        match self {
            Self::And { all_of, .. } => {
                for item in all_of {
                    rewrite_inline_recognition(item, old_name, new_name);
                }
            }
            Self::Or { any_of, .. } => {
                for item in any_of {
                    rewrite_inline_recognition(item, old_name, new_name);
                }
            }
            Self::Ocr { color_filter, .. } if color_filter == old_name => {
                *color_filter = new_name.to_owned();
            }
            _ => {}
        }
    }
}

/// Point selection methods supported by Click and Scroll.
pub const POINT_METHODS: &[(&str, &str)] = &[
    ("Gaussian", "中心附近概率更高"),
    ("Uniform", "矩形内均匀随机"),
    ("UniformInset", "内缩四分之一后均匀随机"),
    ("Center", "矩形中心"),
];

/// Supported visual action editors plus lossless raw fallback.
#[derive(Debug, Clone)]
pub enum ActionDraft {
    DoNothing,
    Click {
        target: TargetDraft,
        target_offset: Option<[i32; 4]>,
        target_method: Option<String>,
        extra: Map<String, Value>,
    },
    LongPress {
        target: TargetDraft,
        duration: u32,
        target_offset: Option<[i32; 4]>,
        extra: Map<String, Value>,
    },
    Swipe {
        begin: TargetDraft,
        end: TargetDraft,
        duration: u32,
        extra: Map<String, Value>,
    },
    ClickKey {
        keys: Vec<i32>,
        extra: Map<String, Value>,
    },
    InputText {
        input_text: String,
        extra: Map<String, Value>,
    },
    StopTask,
    StartApp {
        package: String,
        extra: Map<String, Value>,
    },
    StopApp {
        package: String,
        extra: Map<String, Value>,
    },
    Scroll {
        dx: i32,
        dy: i32,
        target: TargetDraft,
        target_offset: Option<[i32; 4]>,
        target_method: Option<String>,
        extra: Map<String, Value>,
    },
    MultiSwipe {
        swipes: Vec<Value>,
        extra: Map<String, Value>,
    },
    BindTarget {
        win32: Option<Value>,
        bind_timeout: Option<u32>,
        extra: Map<String, Value>,
    },
    CustomRaw {
        kind: String,
        raw: Value,
    },
}

impl ActionDraft {
    pub fn kind_id(&self) -> &str {
        match self {
            Self::DoNothing => "DoNothing",
            Self::Click { .. } => "Click",
            Self::LongPress { .. } => "LongPress",
            Self::Swipe { .. } => "Swipe",
            Self::ClickKey { .. } => "ClickKey",
            Self::InputText { .. } => "InputText",
            Self::StopTask => "StopTask",
            Self::StartApp { .. } => "StartApp",
            Self::StopApp { .. } => "StopApp",
            Self::Scroll { .. } => "Scroll",
            Self::MultiSwipe { .. } => "MultiSwipe",
            Self::BindTarget { .. } => "BindTarget",
            Self::CustomRaw { kind, .. } => kind.as_str(),
        }
    }

    pub fn kind_label_zh(&self) -> String {
        match self {
            Self::DoNothing => "仅等待 / 无动作（DoNothing）".to_owned(),
            Self::Click { .. } => "点击（Click）".to_owned(),
            Self::LongPress { .. } => "长按（LongPress）".to_owned(),
            Self::Swipe { .. } => "滑动（Swipe）".to_owned(),
            Self::ClickKey { .. } => "按键（ClickKey）".to_owned(),
            Self::InputText { .. } => "输入文字（InputText）".to_owned(),
            Self::StopTask => "停止任务（StopTask）".to_owned(),
            Self::StartApp { .. } => "启动应用（StartApp）".to_owned(),
            Self::StopApp { .. } => "停止应用（StopApp）".to_owned(),
            Self::Scroll { .. } => "滚动（Scroll）".to_owned(),
            Self::MultiSwipe { .. } => "多段滑动（MultiSwipe）".to_owned(),
            Self::BindTarget { .. } => "绑定目标（BindTarget）".to_owned(),
            Self::CustomRaw { kind, .. } => format!("高级动作（{kind}）"),
        }
    }

    pub fn switch_kind(&mut self, target_kind: &str) {
        if self.kind_id() == target_kind {
            return;
        }
        let prev_target = match self {
            Self::Click { target, .. }
            | Self::LongPress { target, .. }
            | Self::Scroll { target, .. } => Some(target.clone()),
            _ => None,
        };
        *self = match target_kind {
            "DoNothing" => Self::DoNothing,
            "Click" => Self::Click {
                target: prev_target.unwrap_or(TargetDraft::SelfMatch),
                target_offset: None,
                target_method: None,
                extra: Map::new(),
            },
            "LongPress" => Self::LongPress {
                target: prev_target.unwrap_or(TargetDraft::SelfMatch),
                duration: 1000,
                target_offset: None,
                extra: Map::new(),
            },
            "Swipe" => Self::Swipe {
                begin: TargetDraft::Point([640, 520]),
                end: TargetDraft::Point([640, 220]),
                duration: 300,
                extra: Map::new(),
            },
            "ClickKey" => Self::ClickKey {
                keys: vec![27],
                extra: Map::new(),
            },
            "InputText" => Self::InputText {
                input_text: String::new(),
                extra: Map::new(),
            },
            "StopTask" => Self::StopTask,
            "StartApp" => Self::StartApp {
                package: String::new(),
                extra: Map::new(),
            },
            "StopApp" => Self::StopApp {
                package: String::new(),
                extra: Map::new(),
            },
            "Scroll" => Self::Scroll {
                dx: 0,
                dy: 0,
                target: prev_target.unwrap_or(TargetDraft::SelfMatch),
                target_offset: None,
                target_method: None,
                extra: Map::new(),
            },
            "MultiSwipe" => Self::MultiSwipe {
                swipes: Vec::new(),
                extra: Map::new(),
            },
            "BindTarget" => Self::BindTarget {
                win32: None,
                bind_timeout: None,
                extra: Map::new(),
            },
            _ => return,
        };
    }

    fn summary_zh(&self) -> String {
        match self {
            Self::DoNothing => "仅等待".to_owned(),
            Self::Click { target, .. } => match target {
                TargetDraft::SelfMatch => "点击命中".to_owned(),
                TargetDraft::Point([x, y]) => format!("点击 ({x},{y})"),
                TargetDraft::Rect([x, y, w, h]) => format!("点击区域 [{x},{y},{w},{h}]"),
                TargetDraft::NodeRef(n) => format!("点击 {n}"),
            },
            Self::LongPress { duration, .. } => format!("长按 {duration}ms"),
            Self::Swipe { duration, .. } => format!("滑动 {duration}ms"),
            Self::ClickKey { keys, .. } => {
                if keys.is_empty() {
                    "按键（未设）".to_owned()
                } else {
                    let labels: Vec<String> = keys.iter().map(|k| vk_label(*k)).collect();
                    format!("按键 {}", labels.join("+"))
                }
            }
            Self::InputText { input_text, .. } => {
                if input_text.is_empty() {
                    "输入文字".to_owned()
                } else {
                    format!("输入「{input_text}」")
                }
            }
            Self::StopTask => "停止任务".to_owned(),
            Self::StartApp { package, .. } | Self::StopApp { package, .. } => {
                if package.is_empty() {
                    "未填写应用包名".to_owned()
                } else {
                    format!("应用 {package}")
                }
            }
            Self::Scroll { dx, dy, .. } => format!("滚动 ({dx},{dy})"),
            Self::MultiSwipe { swipes, .. } => format!("多段滑动 {} 段", swipes.len()),
            Self::BindTarget { .. } => "绑定目标".to_owned(),
            Self::CustomRaw { kind, .. } => format!("高级:{kind}"),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::DoNothing => build_typed_obj("DoNothing", Map::new()),
            Self::Click {
                target,
                target_offset,
                target_method,
                extra,
            } => {
                let mut param = extra.clone();
                if *target != TargetDraft::SelfMatch {
                    param.insert("target".into(), target.to_value());
                }
                if let Some(off) = target_offset {
                    param.insert("target_offset".into(), rect_to_value(*off));
                }
                if let Some(method) = target_method.as_deref().filter(|m| !m.is_empty()) {
                    param.insert("target_method".into(), Value::String(method.to_owned()));
                }
                build_typed_obj("Click", param)
            }
            Self::LongPress {
                target,
                duration,
                target_offset,
                extra,
            } => {
                let mut param = extra.clone();
                if *target != TargetDraft::SelfMatch {
                    param.insert("target".into(), target.to_value());
                }
                if let Some(off) = target_offset {
                    param.insert("target_offset".into(), rect_to_value(*off));
                }
                param.insert("duration".into(), json!(duration));
                build_typed_obj("LongPress", param)
            }
            Self::Swipe {
                begin,
                end,
                duration,
                extra,
            } => {
                let mut param = extra.clone();
                if *begin != TargetDraft::SelfMatch {
                    param.insert("begin".into(), begin.to_value());
                }
                param.insert("end".into(), end.to_value());
                param.insert("duration".into(), json!(duration));
                build_typed_obj("Swipe", param)
            }
            Self::ClickKey { keys, extra } => {
                let mut param = extra.clone();
                match keys.len() {
                    0 => {}
                    1 => {
                        param.insert("key".into(), json!(keys[0]));
                    }
                    _ => {
                        param.insert("key".into(), json!(keys));
                    }
                }
                build_typed_obj("ClickKey", param)
            }
            Self::InputText { input_text, extra } => {
                let mut param = extra.clone();
                param.insert("input_text".into(), Value::String(input_text.clone()));
                build_typed_obj("InputText", param)
            }
            Self::StopTask => build_typed_obj("StopTask", Map::new()),
            Self::StartApp { package, extra } | Self::StopApp { package, extra } => {
                let mut param = extra.clone();
                param.insert("package".into(), Value::String(package.clone()));
                build_typed_obj(self.kind_id(), param)
            }
            Self::Scroll {
                dx,
                dy,
                target,
                target_offset,
                target_method,
                extra,
            } => {
                let mut param = extra.clone();
                if *target != TargetDraft::SelfMatch {
                    param.insert("target".into(), target.to_value());
                }
                if let Some(off) = target_offset {
                    param.insert("target_offset".into(), rect_to_value(*off));
                }
                if let Some(method) = target_method.as_deref().filter(|m| !m.is_empty()) {
                    param.insert("target_method".into(), Value::String(method.to_owned()));
                }
                param.insert("dx".into(), json!(dx));
                param.insert("dy".into(), json!(dy));
                build_typed_obj("Scroll", param)
            }
            Self::MultiSwipe { swipes, extra } => {
                let mut param = extra.clone();
                param.insert("swipes".into(), Value::Array(swipes.clone()));
                build_typed_obj("MultiSwipe", param)
            }
            Self::BindTarget {
                win32,
                bind_timeout,
                extra,
            } => {
                let mut param = extra.clone();
                if let Some(win32) = win32 {
                    param.insert("win32".into(), win32.clone());
                }
                if let Some(timeout) = bind_timeout {
                    param.insert("bind_timeout".into(), json!(timeout));
                }
                build_typed_obj("BindTarget", param)
            }
            Self::CustomRaw { raw, .. } => raw.clone(),
        }
    }

    fn rewrite_node_ref(&mut self, old_name: &str, new_name: &str) {
        let patch = |t: &mut TargetDraft| {
            if let TargetDraft::NodeRef(n) = t
                && n == old_name
            {
                *n = new_name.to_owned();
            }
        };
        match self {
            Self::Click { target, .. }
            | Self::LongPress { target, .. }
            | Self::Scroll { target, .. } => patch(target),
            Self::Swipe { begin, end, .. } => {
                patch(begin);
                patch(end);
            }
            _ => {}
        }
    }
}

/// One entry in `next` or `on_error` (plain string, `[JumpBack]Node`, or v6 object).
#[derive(Debug, Clone, PartialEq)]
pub enum NextTarget {
    Plain(String),
    Attr(Value),
}

impl NextTarget {
    pub fn plain(node: impl Into<String>) -> Self {
        Self::Plain(node.into())
    }

    /// Underlying pipeline node name when this item targets a node (not an `[Anchor]`).
    pub fn referenced_node(&self) -> Option<&str> {
        match self {
            Self::Plain(s) => {
                if s.starts_with("[Anchor]") {
                    None
                } else {
                    Some(s.strip_prefix("[JumpBack]").unwrap_or(s.as_str()))
                }
            }
            Self::Attr(v) => {
                let obj = v.as_object()?;
                if obj.get("anchor").and_then(Value::as_bool) == Some(true) {
                    return None;
                }
                obj.get("name").and_then(Value::as_str)
            }
        }
    }

    pub fn is_jump_back(&self) -> bool {
        match self {
            Self::Plain(s) => s.starts_with("[JumpBack]"),
            Self::Attr(v) => v.get("jump_back").and_then(Value::as_bool) == Some(true),
        }
    }

    pub fn display_text(&self) -> String {
        match self {
            Self::Plain(s) => s.clone(),
            Self::Attr(v) => {
                if let Some(name) = v.get("name").and_then(Value::as_str) {
                    if v.get("jump_back").and_then(Value::as_bool) == Some(true) {
                        format!("[JumpBack]{name}")
                    } else if v.get("anchor").and_then(Value::as_bool) == Some(true) {
                        format!("[Anchor]{name}")
                    } else {
                        name.to_owned()
                    }
                } else {
                    v.to_string()
                }
            }
        }
    }

    fn rewrite_node_name(&mut self, old_name: &str, new_name: &str) -> bool {
        match self {
            Self::Plain(s) => {
                if s == old_name {
                    *s = new_name.to_owned();
                    true
                } else if let Some(rest) = s.strip_prefix("[JumpBack]")
                    && rest == old_name
                {
                    *s = format!("[JumpBack]{new_name}");
                    true
                } else {
                    false
                }
            }
            Self::Attr(v) => {
                if let Some(obj) = v.as_object_mut()
                    && obj.get("anchor").and_then(Value::as_bool) != Some(true)
                    && obj.get("name").and_then(Value::as_str) == Some(old_name)
                {
                    obj.insert("name".into(), Value::String(new_name.to_owned()));
                    true
                } else {
                    false
                }
            }
        }
    }

    fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::String(s) => Some(Self::Plain(s.clone())),
            Value::Object(_) => Some(Self::Attr(v.clone())),
            _ => None,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Plain(s) => Value::String(s.clone()),
            Self::Attr(v) => v.clone(),
        }
    }
}

/// Editable MAA Pipeline v2 node with lossless round-trip preservation of extra keys.
#[derive(Debug, Clone)]
pub struct NodeDraft {
    pub name: String,
    pub doc: String,
    pub enabled: bool,
    pub explicit_enabled: bool,
    pub inverse: bool,
    pub recognition: RecognitionDraft,
    pub action: ActionDraft,
    pub pre_delay: Option<u32>,
    pub post_delay: Option<u32>,
    pub timeout: Option<u32>,
    pub rate_limit: Option<u32>,
    pub max_hit: Option<u32>,
    pub repeat: Option<u32>,
    pub repeat_delay: Option<u32>,
    pub pre_wait_freezes_ms: Option<u32>,
    pub pre_wait_freezes_extra: Map<String, Value>,
    pub post_wait_freezes_ms: Option<u32>,
    pub post_wait_freezes_extra: Map<String, Value>,
    pub next: Vec<NextTarget>,
    pub explicit_empty_next: bool,
    pub on_error: Vec<NextTarget>,
    /// Preserved unknown/advanced node properties (`interrupt`, `focus`, `attach`, etc.).
    pub extra: Map<String, Value>,
}

impl NodeDraft {
    pub fn display_title(&self) -> &str {
        if self.doc.trim().is_empty() {
            &self.name
        } else {
            self.doc.trim()
        }
    }

    pub fn summary_zh(&self) -> String {
        let mut s = format!(
            "{} → {}",
            self.recognition.summary_zh(),
            self.action.summary_zh()
        );
        if self.inverse {
            s = format!("反向·{s}");
        }
        if !self.enabled {
            s = format!("已禁用 · {s}");
        }
        s
    }

    pub fn from_value(name: String, val: &Value) -> Result<Self, String> {
        let obj = val
            .as_object()
            .ok_or_else(|| format!("节点「{name}」不是有效的 JSON 对象"))?;

        let doc = obj
            .get("doc")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let explicit_enabled = obj.contains_key("enabled");
        let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let inverse = obj.get("inverse").and_then(Value::as_bool).unwrap_or(false);

        let mut extra = obj.clone();
        for key in [
            "doc",
            "enabled",
            "inverse",
            "recognition",
            "action",
            "pre_delay",
            "post_delay",
            "timeout",
            "rate_limit",
            "max_hit",
            "repeat",
            "repeat_delay",
            "pre_wait_freezes",
            "post_wait_freezes",
            "next",
            "on_error",
        ] {
            extra.remove(key);
        }

        let recognition = parse_recognition(obj.get("recognition"), &mut extra);
        let action = parse_action(obj.get("action"), &mut extra);

        let pre_delay = obj.get("pre_delay").and_then(val_to_u32);
        let post_delay = obj.get("post_delay").and_then(val_to_u32);
        let timeout = obj.get("timeout").and_then(val_to_u32);
        let rate_limit = obj.get("rate_limit").and_then(val_to_u32);
        let max_hit = obj.get("max_hit").and_then(val_to_u32);
        let repeat = obj.get("repeat").and_then(val_to_u32);
        let repeat_delay = obj.get("repeat_delay").and_then(val_to_u32);
        let (pre_wait_freezes_ms, pre_wait_freezes_extra) =
            parse_wait_freezes(obj.get("pre_wait_freezes"));
        let (post_wait_freezes_ms, post_wait_freezes_extra) = match obj.get("post_wait_freezes") {
            Some(Value::Number(n)) => (n.as_u64().map(|v| v as u32), Map::new()),
            Some(Value::Object(m)) => {
                let mut rest = m.clone();
                let ms = rest.remove("time").and_then(|v| val_to_u32(&v));
                (ms, rest)
            }
            _ => (None, Map::new()),
        };

        let explicit_empty_next = matches!(obj.get("next"), Some(Value::Array(a)) if a.is_empty());
        let next = parse_next_list(obj.get("next"));
        let on_error = parse_next_list(obj.get("on_error"));

        Ok(Self {
            name,
            doc,
            enabled,
            explicit_enabled,
            inverse,
            recognition,
            action,
            pre_delay,
            post_delay,
            timeout,
            rate_limit,
            max_hit,
            repeat,
            repeat_delay,
            pre_wait_freezes_ms,
            pre_wait_freezes_extra,
            post_wait_freezes_ms,
            post_wait_freezes_extra,
            next,
            explicit_empty_next,
            on_error,
            extra,
        })
    }

    pub fn to_value(&self) -> Value {
        let mut obj = Map::new();
        if !self.doc.trim().is_empty() {
            obj.insert("doc".into(), Value::String(self.doc.trim().to_owned()));
        }
        if !self.enabled || self.explicit_enabled {
            obj.insert("enabled".into(), Value::Bool(self.enabled));
        }
        if self.inverse {
            obj.insert("inverse".into(), Value::Bool(true));
        }
        obj.insert("recognition".into(), self.recognition.to_value());
        obj.insert("action".into(), self.action.to_value());

        if let Some(ms) = self.pre_delay {
            obj.insert("pre_delay".into(), json!(ms));
        }
        if let Some(ms) = self.post_delay {
            obj.insert("post_delay".into(), json!(ms));
        }
        if let Some(ms) = self.timeout {
            obj.insert("timeout".into(), json!(ms));
        }
        if let Some(ms) = self.rate_limit {
            obj.insert("rate_limit".into(), json!(ms));
        }
        if let Some(ms) = self.max_hit {
            obj.insert("max_hit".into(), json!(ms));
        }
        if let Some(count) = self.repeat {
            obj.insert("repeat".into(), json!(count));
        }
        if let Some(ms) = self.repeat_delay {
            obj.insert("repeat_delay".into(), json!(ms));
        }
        if let Some(ms) = self.pre_wait_freezes_ms
            && ms > 0
        {
            let mut wf = self.pre_wait_freezes_extra.clone();
            wf.insert("time".into(), json!(ms));
            obj.insert("pre_wait_freezes".into(), Value::Object(wf));
        }
        if let Some(ms) = self.post_wait_freezes_ms
            && ms > 0
        {
            let mut wf = self.post_wait_freezes_extra.clone();
            wf.insert("time".into(), json!(ms));
            obj.insert("post_wait_freezes".into(), Value::Object(wf));
        }
        if !self.next.is_empty() || self.explicit_empty_next {
            obj.insert(
                "next".into(),
                Value::Array(self.next.iter().map(NextTarget::to_value).collect()),
            );
        }
        if !self.on_error.is_empty() {
            obj.insert(
                "on_error".into(),
                Value::Array(self.on_error.iter().map(NextTarget::to_value).collect()),
            );
        }
        for (k, v) in &self.extra {
            obj.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(obj)
    }

    /// Recognition type and parameter object for standalone test payloads.
    pub fn recognition_type_and_param(&self) -> (String, String) {
        let value = self.recognition.to_value();
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(self.recognition.kind_id())
            .to_owned();
        let param = value.get("param").cloned().unwrap_or_else(|| json!({}));
        let text = serde_json::to_string(&param).unwrap_or_else(|_| "{}".to_owned());
        (kind, text)
    }

    /// Action type and parameter object for standalone test payloads.
    pub fn action_type_and_param(&self) -> (String, String) {
        let value = self.action.to_value();
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(self.action.kind_id())
            .to_owned();
        let param = value.get("param").cloned().unwrap_or_else(|| json!({}));
        let text = serde_json::to_string(&param).unwrap_or_else(|_| "{}".to_owned());
        (kind, text)
    }

    pub fn referenced_templates(&self) -> Vec<String> {
        self.recognition.referenced_templates()
    }
}

#[derive(Debug, Clone)]
pub struct PipelineFileDraft {
    pub rel_path: String,
    pub node_order: Vec<String>,
    pub nodes: BTreeMap<String, NodeDraft>,
    /// Preserved top-level `$*` metadata entries in the pipeline JSON.
    pub top_meta: Map<String, Value>,
    pub dirty: bool,
}

impl PipelineFileDraft {
    fn to_pretty_json(&self) -> Result<String, String> {
        let mut root = Map::new();
        for (k, v) in &self.top_meta {
            root.insert(k.clone(), v.clone());
        }
        let mut emitted = BTreeSet::new();
        for name in &self.node_order {
            if let Some(node) = self.nodes.get(name) {
                root.insert(name.clone(), node.to_value());
                emitted.insert(name.clone());
            }
        }
        for (name, node) in &self.nodes {
            if !emitted.contains(name) {
                root.insert(name.clone(), node.to_value());
            }
        }
        serde_json::to_string_pretty(&Value::Object(root))
            .map(|s| format!("{s}\n"))
            .map_err(|err| format!("序列化 {} 失败：{err}", self.rel_path))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKindDraft {
    Select,
    Switch,
    Checkbox,
    Input,
}

impl OptionKindDraft {
    pub const ALL: [Self; 4] = [Self::Select, Self::Switch, Self::Checkbox, Self::Input];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Select => "select",
            Self::Switch => "switch",
            Self::Checkbox => "checkbox",
            Self::Input => "input",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "select" => Some(Self::Select),
            "switch" => Some(Self::Switch),
            "checkbox" => Some(Self::Checkbox),
            "input" => Some(Self::Input),
            _ => None,
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Select => "单选",
            Self::Switch => "开关",
            Self::Checkbox => "多选",
            Self::Input => "输入",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionCaseDraft {
    pub name: String,
    pub label: String,
    pub description: String,
    pub pipeline_override_json: String,
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionInputDraft {
    pub name: String,
    pub label: String,
    pub description: String,
    pub default: String,
    pub pipeline_type: String,
    pub verify: String,
    pub pattern_msg: String,
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionDraft {
    pub name: String,
    pub kind: OptionKindDraft,
    pub label: String,
    pub description: String,
    pub default_case: String,
    pub default_cases: Vec<String>,
    pub cases: Vec<OptionCaseDraft>,
    pub inputs: Vec<OptionInputDraft>,
    pub pipeline_override_json: String,
    pub extra: Map<String, Value>,
}

impl OptionCaseDraft {
    fn from_value(value: &Value) -> Result<Self, String> {
        let obj = value.as_object().ok_or("选项 case 必须是对象")?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        validate_option_identifier(&name)?;
        let mut extra = obj.clone();
        for key in ["name", "label", "description", "pipeline_override"] {
            extra.remove(key);
        }
        let pipeline_override_json = obj
            .get("pipeline_override")
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| format!("序列化 pipeline_override 失败：{err}"))?
            .unwrap_or_else(|| "{}".to_owned());
        Ok(Self {
            name,
            label: obj
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            pipeline_override_json,
            extra,
        })
    }

    fn to_value(&self) -> Result<Value, String> {
        validate_option_identifier(&self.name)?;
        let mut obj = self.extra.clone();
        obj.insert("name".into(), Value::String(self.name.clone()));
        insert_optional_string(&mut obj, "label", &self.label);
        insert_optional_string(&mut obj, "description", &self.description);
        obj.insert(
            "pipeline_override".into(),
            parse_json_object(&self.pipeline_override_json)?,
        );
        Ok(Value::Object(obj))
    }
}

impl OptionInputDraft {
    fn from_value(value: &Value) -> Result<Self, String> {
        let obj = value.as_object().ok_or("选项 input 必须是对象")?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        validate_option_identifier(&name)?;
        let mut extra = obj.clone();
        for key in [
            "name",
            "label",
            "description",
            "default",
            "pipeline_type",
            "verify",
            "pattern_msg",
        ] {
            extra.remove(key);
        }
        Ok(Self {
            name,
            label: obj
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            default: obj
                .get("default")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            pipeline_type: obj
                .get("pipeline_type")
                .and_then(Value::as_str)
                .unwrap_or("string")
                .to_owned(),
            verify: obj
                .get("verify")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            pattern_msg: obj
                .get("pattern_msg")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            extra,
        })
    }

    fn to_value(&self) -> Result<Value, String> {
        validate_option_identifier(&self.name)?;
        let regex = compile_regex(&self.verify)?;
        if !matches!(self.pipeline_type.as_str(), "string" | "int" | "bool") {
            return Err(format!("输入「{}」的 pipeline_type 无效", self.name));
        }
        let mut obj = self.extra.clone();
        obj.insert("name".into(), Value::String(self.name.clone()));
        insert_optional_string(&mut obj, "label", &self.label);
        insert_optional_string(&mut obj, "description", &self.description);
        if !self.default.is_empty() {
            obj.insert("default".into(), Value::String(self.default.clone()));
        }
        obj.insert(
            "pipeline_type".into(),
            Value::String(self.pipeline_type.clone()),
        );
        if !self.verify.is_empty() {
            obj.insert("verify".into(), Value::String(regex.as_str().to_owned()));
        }
        insert_optional_string(&mut obj, "pattern_msg", &self.pattern_msg);
        Ok(Value::Object(obj))
    }
}

impl OptionDraft {
    fn from_value(name: String, value: &Value) -> Result<Self, String> {
        let obj = value.as_object().ok_or("option 定义必须是对象")?;
        let kind =
            OptionKindDraft::from_str(obj.get("type").and_then(Value::as_str).unwrap_or_default())
                .ok_or_else(|| format!("选项「{name}」类型暂不支持编辑"))?;
        let mut extra = obj.clone();
        for key in [
            "type",
            "label",
            "description",
            "default_case",
            "cases",
            "inputs",
            "pipeline_override",
        ] {
            extra.remove(key);
        }
        let cases = match obj.get("cases") {
            Some(Value::Array(items)) => items
                .iter()
                .map(OptionCaseDraft::from_value)
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        let inputs = match obj.get("inputs") {
            Some(Value::Array(items)) => items
                .iter()
                .map(OptionInputDraft::from_value)
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        let (default_case, default_cases) = match obj.get("default_case") {
            Some(Value::Array(items)) => (
                String::new(),
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            ),
            Some(Value::String(s)) => (s.clone(), Vec::new()),
            _ => (String::new(), Vec::new()),
        };
        let pipeline_override_json = obj
            .get("pipeline_override")
            .map(serde_json::to_string)
            .transpose()
            .map_err(|err| format!("序列化 pipeline_override 失败：{err}"))?
            .unwrap_or_else(|| "{}".to_owned());
        Ok(Self {
            name,
            kind,
            label: obj
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            default_case,
            default_cases,
            cases,
            inputs,
            pipeline_override_json,
            extra,
        })
    }

    fn to_value(&self) -> Result<Value, String> {
        validate_option_identifier(&self.name)?;
        let override_obj = parse_json_object(&self.pipeline_override_json)?;
        if self.kind != OptionKindDraft::Input
            && override_obj.as_object().is_some_and(|o| !o.is_empty())
        {
            return Err("仅 input 类型选项支持顶层 pipeline_override".to_owned());
        }
        let mut obj = self.extra.clone();
        obj.insert("type".into(), Value::String(self.kind.as_str().to_owned()));
        insert_optional_string(&mut obj, "label", &self.label);
        insert_optional_string(&mut obj, "description", &self.description);
        if self.kind == OptionKindDraft::Input {
            obj.insert("pipeline_override".into(), override_obj);
            let inputs = self
                .inputs
                .iter()
                .map(OptionInputDraft::to_value)
                .collect::<Result<Vec<_>, _>>()?;
            obj.insert("inputs".into(), Value::Array(inputs));
        } else {
            let cases = self
                .cases
                .iter()
                .map(OptionCaseDraft::to_value)
                .collect::<Result<Vec<_>, _>>()?;
            obj.insert("cases".into(), Value::Array(cases));
            if self.kind == OptionKindDraft::Checkbox {
                obj.insert("default_case".into(), json!(self.default_cases));
            } else if !self.default_case.is_empty() {
                obj.insert(
                    "default_case".into(),
                    Value::String(self.default_case.clone()),
                );
            }
        }
        Ok(Value::Object(obj))
    }
}

fn insert_optional_string(obj: &mut Map<String, Value>, key: &str, value: &str) {
    if !value.trim().is_empty() {
        obj.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

fn validate_option_identifier(name: &str) -> Result<(), String> {
    let regex = regex::Regex::new(r"^[A-Za-z_][A-Za-z0-9_-]*$")
        .map_err(|err| format!("标识符校验器错误：{err}"))?;
    if regex.is_match(name) {
        Ok(())
    } else {
        Err(format!("「{name}」不是有效的标识符"))
    }
}

fn compile_regex(pattern: &str) -> Result<regex::Regex, String> {
    regex::Regex::new(pattern).map_err(|err| format!("正则表达式无效：{err}"))
}

fn parse_json_object(text: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(text).map_err(|err| format!("JSON 对象无效：{err}"))?;
    if !value.is_object() {
        return Err("pipeline_override 必须是 JSON 对象".to_owned());
    }
    Ok(value)
}

/// Bounded workspace snapshot history. Discrete edits start a new undo boundary;
/// repeated coalesced edits with the same key share the oldest boundary.
pub const MAX_UNDO_STEPS: usize = 50;

#[derive(Debug, Clone, Default)]
pub struct FlowHistory {
    undo_stack: Vec<FlowWorkspace>,
    redo_stack: Vec<FlowWorkspace>,
    coalesce_key: Option<String>,
}

impl FlowHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.break_coalesce();
    }

    pub fn record_discrete(&mut self, before: &FlowWorkspace) {
        self.push(before);
        self.coalesce_key = None;
    }

    pub fn record_coalesced(&mut self, key: &str, before: &FlowWorkspace) {
        if self.coalesce_key.as_deref() == Some(key) {
            return;
        }
        self.push(before);
        self.coalesce_key = Some(key.to_owned());
    }

    fn push(&mut self, before: &FlowWorkspace) {
        self.undo_stack.push(before.clone());
        if self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn break_coalesce(&mut self) {
        self.coalesce_key = None;
    }

    pub fn undo(&mut self, current: &FlowWorkspace) -> Option<FlowWorkspace> {
        let previous = self.undo_stack.pop()?;
        self.redo_stack.push(current.clone());
        self.break_coalesce();
        Some(previous)
    }

    pub fn redo(&mut self, current: &FlowWorkspace) -> Option<FlowWorkspace> {
        let next = self.redo_stack.pop()?;
        self.undo_stack.push(current.clone());
        self.break_coalesce();
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }
}

/// Complete editable ProjectInterface V2 + Pipeline workspace.
#[derive(Debug, Clone, Default)]
pub struct FlowWorkspace {
    interface_doc: Map<String, Value>,
    pub groups: Vec<GroupSummary>,
    pub tasks: Vec<TaskEntry>,
    pub files: BTreeMap<String, PipelineFileDraft>,
    node_file: BTreeMap<String, String>,
    pub interface_dirty: bool,
    pub load_warnings: Vec<String>,
}

impl FlowWorkspace {
    pub fn load(interface_path: &Path, pipeline_dir: &Path) -> Result<Self, String> {
        let raw_iface = fs::read_to_string(interface_path)
            .map_err(|err| format!("读取 {} 失败：{err}", interface_path.display()))?;
        let Value::Object(interface_doc) = serde_json::from_str::<Value>(&raw_iface)
            .map_err(|err| format!("解析 {} 失败：{err}", interface_path.display()))?
        else {
            return Err(format!("{} 顶层必须是 JSON 对象", interface_path.display()));
        };

        let mut groups = Vec::new();
        if let Some(Value::Array(arr)) = interface_doc.get("group") {
            for item in arr {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    let label = item
                        .get("label")
                        .and_then(Value::as_str)
                        .unwrap_or(name)
                        .to_owned();
                    groups.push(GroupSummary {
                        name: name.to_owned(),
                        label,
                    });
                }
            }
        }

        let mut tasks = Vec::new();
        if let Some(Value::Array(arr)) = interface_doc.get("task") {
            for item in arr {
                if let Some(task) = TaskEntry::from_value(item) {
                    tasks.push(task);
                }
            }
        }

        let mut ws = Self {
            interface_doc,
            groups,
            tasks,
            files: BTreeMap::new(),
            node_file: BTreeMap::new(),
            interface_dirty: false,
            load_warnings: Vec::new(),
        };

        let mut json_files = Vec::new();
        collect_json_recursive(pipeline_dir, &mut json_files);
        json_files.sort();

        for path in json_files {
            let rel_path = path
                .strip_prefix(pipeline_dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let raw = match fs::read_to_string(&path) {
                Ok(s) => s,
                Err(err) => {
                    ws.load_warnings
                        .push(format!("无法读取 pipeline/{rel_path}：{err}"));
                    continue;
                }
            };
            let map = match serde_json::from_str::<Value>(&raw) {
                Ok(Value::Object(m)) => m,
                Ok(_) => {
                    ws.load_warnings
                        .push(format!("跳过 pipeline/{rel_path}：顶层不是 JSON 对象"));
                    continue;
                }
                Err(err) => {
                    ws.load_warnings
                        .push(format!("解析 pipeline/{rel_path} 失败：{err}"));
                    continue;
                }
            };

            let mut file_draft = PipelineFileDraft {
                rel_path: rel_path.clone(),
                node_order: Vec::new(),
                nodes: BTreeMap::new(),
                top_meta: Map::new(),
                dirty: false,
            };

            for (key, val) in map {
                if key.starts_with('$') {
                    file_draft.top_meta.insert(key, val);
                    continue;
                }
                match NodeDraft::from_value(key.clone(), &val) {
                    Ok(node) => {
                        if let Some(prev) = ws.node_file.get(&key) {
                            ws.load_warnings.push(format!(
                                "节点「{key}」同时出现在 {prev} 与 {rel_path}，后者覆盖前者"
                            ));
                        }
                        ws.node_file.insert(key.clone(), rel_path.clone());
                        file_draft.node_order.push(key.clone());
                        file_draft.nodes.insert(key, node);
                    }
                    Err(err) => ws.load_warnings.push(format!("{rel_path}: {err}")),
                }
            }

            ws.files.insert(rel_path, file_draft);
        }

        Ok(ws)
    }

    pub fn is_dirty(&self) -> bool {
        self.interface_dirty || self.files.values().any(|f| f.dirty)
    }

    pub fn node(&self, name: &str) -> Option<&NodeDraft> {
        let rel = self.node_file.get(name)?;
        self.files.get(rel)?.nodes.get(name)
    }

    pub fn node_file_path(&self, name: &str) -> Option<&str> {
        self.node_file.get(name).map(String::as_str)
    }

    pub fn node_mut(&mut self, name: &str) -> Option<&mut NodeDraft> {
        let rel = self.node_file.get(name)?.clone();
        let file = self.files.get_mut(&rel)?;
        file.dirty = true;
        file.nodes.get_mut(name)
    }

    /// Borrows a node mutably without eagerly setting the file's dirty flag.
    /// Call `mark_node_dirty` only when the serialized node value actually changes.
    pub fn node_mut_quiet(&mut self, name: &str) -> Option<&mut NodeDraft> {
        let rel = self.node_file.get(name)?.clone();
        self.files.get_mut(&rel)?.nodes.get_mut(name)
    }

    pub fn mark_node_dirty(&mut self, name: &str) {
        if let Some(rel) = self.node_file.get(name).cloned()
            && let Some(file) = self.files.get_mut(&rel)
        {
            file.dirty = true;
        }
    }

    pub fn all_node_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        for file in self.files.values() {
            for name in &file.node_order {
                if file.nodes.contains_key(name) {
                    out.push(name.clone());
                }
            }
        }
        out
    }

    pub fn file_node_names(&self, rel_path: &str) -> Vec<String> {
        let Some(file) = self.files.get(rel_path) else {
            return Vec::new();
        };
        file.node_order
            .iter()
            .filter(|n| file.nodes.contains_key(*n))
            .cloned()
            .collect()
    }

    /// Breadth-first reachable nodes starting from `tasks[task_idx].entry`.
    /// Follows `next` first so linear and primary branches stay in execution order,
    /// then visits `on_error` fallbacks.
    pub fn task_reachable_nodes(&self, task_idx: usize) -> Vec<String> {
        let Some(task) = self.tasks.get(task_idx) else {
            return Vec::new();
        };
        let mut visited = BTreeSet::new();
        let mut order = Vec::new();
        let mut queue = VecDeque::new();

        if self.node(&task.entry).is_some() {
            visited.insert(task.entry.clone());
            queue.push_back(task.entry.clone());
        }

        while let Some(curr) = queue.pop_front() {
            order.push(curr.clone());
            let Some(node) = self.node(&curr) else {
                continue;
            };
            for target in node.next.iter().chain(node.on_error.iter()) {
                if let Some(target_name) = target.referenced_node()
                    && self.node(target_name).is_some()
                    && visited.insert(target_name.to_owned())
                {
                    queue.push_back(target_name.to_owned());
                }
            }
        }
        order
    }

    /// Nodes located in the same pipeline file as `tasks[task_idx].entry` that are
    /// not currently reachable from `entry` (useful so users never lose unlinked steps).
    pub fn task_unlinked_sibling_nodes(&self, task_idx: usize) -> Vec<String> {
        let Some(task) = self.tasks.get(task_idx) else {
            return Vec::new();
        };
        let Some(file_rel) = self.node_file.get(&task.entry) else {
            return Vec::new();
        };
        // Avoid listing starter.json's other tasks as unlinked siblings.
        let other_task_nodes: BTreeSet<String> = (0..self.tasks.len())
            .filter(|&i| i != task_idx)
            .flat_map(|i| self.task_reachable_nodes(i))
            .collect();
        let reachable: BTreeSet<String> = self.task_reachable_nodes(task_idx).into_iter().collect();
        self.file_node_names(file_rel)
            .into_iter()
            .filter(|n| !reachable.contains(n) && !other_task_nodes.contains(n))
            .collect()
    }

    pub fn list_option_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .interface_doc
            .get("option")
            .and_then(Value::as_object)
            .map(|options| options.keys().cloned().collect())
            .unwrap_or_default();
        names.sort();
        names
    }

    pub fn get_option_draft(&self, name: &str) -> Result<Option<OptionDraft>, String> {
        let Some(options) = self.interface_doc.get("option").and_then(Value::as_object) else {
            return Ok(None);
        };
        options
            .get(name)
            .map(|value| OptionDraft::from_value(name.to_owned(), value))
            .transpose()
    }

    pub fn upsert_option_draft(&mut self, draft: &OptionDraft) -> Result<(), String> {
        let value = draft.to_value()?;
        let options = self
            .interface_doc
            .entry("option".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let obj = options
            .as_object_mut()
            .ok_or("interface.json 的 option 必须是对象")?;
        obj.insert(draft.name.clone(), value);
        self.interface_dirty = true;
        Ok(())
    }

    pub fn delete_option(&mut self, name: &str) -> bool {
        let mut removed = false;
        if let Some(options) = self
            .interface_doc
            .get_mut("option")
            .and_then(Value::as_object_mut)
        {
            removed = options.remove(name).is_some();
        }
        let mut changed = removed;
        for task in &mut self.tasks {
            if remove_option_name(
                task.extra
                    .entry("option".to_owned())
                    .or_insert_with(|| json!([])),
                name,
            ) {
                changed = true;
            }
        }
        if remove_option_name(
            self.interface_doc
                .entry("global_option".to_owned())
                .or_insert_with(|| json!([])),
            name,
        ) {
            changed = true;
        }
        if changed {
            self.interface_dirty = true;
        }
        removed
    }

    pub fn task_options(&self, task_idx: usize) -> Vec<String> {
        self.tasks
            .get(task_idx)
            .and_then(|task| task.extra.get("option"))
            .map(option_names)
            .unwrap_or_default()
    }

    pub fn set_task_option_attached(
        &mut self,
        task_idx: usize,
        option_name: &str,
        attached: bool,
    ) -> bool {
        if self.get_option_draft(option_name).ok().flatten().is_none() {
            return false;
        }
        let Some(task) = self.tasks.get_mut(task_idx) else {
            return false;
        };
        let value = task
            .extra
            .entry("option".to_owned())
            .or_insert_with(|| json!([]));
        if update_option_attachment(value, option_name, attached) {
            self.interface_dirty = true;
        }
        true
    }

    pub fn global_options(&self) -> Vec<String> {
        self.interface_doc
            .get("global_option")
            .map(option_names)
            .unwrap_or_default()
    }

    pub fn set_global_option_attached(&mut self, option_name: &str, attached: bool) {
        let value = self
            .interface_doc
            .entry("global_option".to_owned())
            .or_insert_with(|| json!([]));
        if update_option_attachment(value, option_name, attached) {
            self.interface_dirty = true;
        }
    }

    /// Builds a standard pipeline override snippet targeting one recognition field.
    pub fn build_simple_override_snippet(node_name: &str, field: &str, value: Value) -> String {
        let override_value = match field {
            "recognition" | "action" | "next" | "on_error" => json!(value),
            _ => json!({ "recognition": { field: value } }),
        };
        json!({ node_name: override_value }).to_string()
    }

    pub fn ensure_group(&mut self, name: &str, label: &str, description: &str) {
        if self.groups.iter().any(|g| g.name == name) {
            return;
        }
        self.groups.push(GroupSummary {
            name: name.to_owned(),
            label: label.to_owned(),
        });
        let arr = self
            .interface_doc
            .entry("group".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Value::Array(list) = arr {
            list.push(json!({
                "name": name,
                "label": label,
                "description": description,
                "default_expand": true,
            }));
        }
        self.interface_dirty = true;
    }

    /// Creates a new task in `interface.json` together with starter pipeline nodes
    /// in `pipeline/custom_<slug>.json`.
    pub fn create_task(
        &mut self,
        label: &str,
        description: &str,
        group: &str,
        preset: FlowTemplateKind,
    ) -> Result<usize, String> {
        let label = label.trim();
        if label.is_empty() {
            return Err("流程名称不能为空".to_owned());
        }

        let base_slug = make_ascii_slug(label);
        let task_name = self.unique_task_name(&to_pascal_case(&base_slug, "CustomFlow"));
        let prefix = format!("M5771_{task_name}");
        let file_rel = self.unique_custom_file_name(&base_slug);
        let img_prefix = base_slug.trim_matches('_').to_owned();
        let img_dir = if img_prefix.is_empty() {
            format!("custom/{}", task_name.to_ascii_lowercase())
        } else {
            format!("custom/{img_prefix}")
        };

        let group_name = if group.trim().is_empty() {
            "custom"
        } else {
            group.trim()
        };
        if group_name == "custom" {
            self.ensure_group(
                "custom",
                "自定义流程",
                "在软件「流程」页中可视化创建的自定义任务流程。",
            );
        }

        let nodes = build_preset_nodes(&prefix, label, &img_dir, preset, |cand| {
            self.node(cand).is_some()
        });
        let entry = nodes[0].name.clone();

        let mut file_draft = PipelineFileDraft {
            rel_path: file_rel.clone(),
            node_order: Vec::new(),
            nodes: BTreeMap::new(),
            top_meta: Map::new(),
            dirty: true,
        };
        for node in nodes {
            self.node_file.insert(node.name.clone(), file_rel.clone());
            file_draft.node_order.push(node.name.clone());
            file_draft.nodes.insert(node.name.clone(), node);
        }
        self.files.insert(file_rel, file_draft);

        let desc = if description.trim().is_empty() {
            format!("自定义流程：{label}（可在「流程」页随时调整步骤与分支）。")
        } else {
            description.trim().to_owned()
        };
        self.tasks.push(TaskEntry {
            name: task_name,
            label: label.to_owned(),
            description: desc,
            entry,
            default_check: true,
            group: vec![group_name.to_owned()],
            extra: Map::new(),
        });
        self.interface_dirty = true;
        Ok(self.tasks.len() - 1)
    }

    /// Clones a task along with all nodes reachable from its entry into a standalone
    /// custom pipeline file so edits never affect the source flow.
    pub fn duplicate_task(&mut self, task_idx: usize) -> Result<usize, String> {
        let Some(orig) = self.tasks.get(task_idx).cloned() else {
            return Err("未找到要复制的流程".to_owned());
        };
        let reachable = self.task_reachable_nodes(task_idx);
        let new_task_name = self.unique_task_name(&format!("{}_Copy", orig.name));
        let new_label = format!("{}（副本）", orig.display_name());
        let file_rel = self.unique_custom_file_name(&new_task_name.to_ascii_lowercase());

        let mut rename_map = BTreeMap::new();
        for (idx, old_name) in reachable.iter().enumerate() {
            let candidate = format!("M5771_{new_task_name}_Step{}", idx + 1);
            let unique = self.unique_node_name(&candidate, &rename_map);
            rename_map.insert(old_name.clone(), unique);
        }

        let mut file_draft = PipelineFileDraft {
            rel_path: file_rel.clone(),
            node_order: Vec::new(),
            nodes: BTreeMap::new(),
            top_meta: Map::new(),
            dirty: true,
        };

        for old_name in &reachable {
            let Some(mut cloned) = self.node(old_name).cloned() else {
                continue;
            };
            let new_name = rename_map
                .get(old_name)
                .cloned()
                .unwrap_or_else(|| old_name.clone());
            cloned.name = new_name.clone();
            for (from, to) in &rename_map {
                for item in &mut cloned.next {
                    item.rewrite_node_name(from, to);
                }
                for item in &mut cloned.on_error {
                    item.rewrite_node_name(from, to);
                }
                cloned.recognition.rewrite_node_ref(from, to);
                cloned.action.rewrite_node_ref(from, to);
            }
            self.node_file.insert(new_name.clone(), file_rel.clone());
            file_draft.node_order.push(new_name.clone());
            file_draft.nodes.insert(new_name, cloned);
        }

        let new_entry = rename_map
            .get(&orig.entry)
            .cloned()
            .unwrap_or_else(|| orig.entry.clone());

        if !file_draft.nodes.is_empty() {
            self.files.insert(file_rel, file_draft);
        }

        let mut extra = orig.extra.clone();
        // Copied tasks own fresh node names so old option overrides targeting original nodes would be stale.
        extra.remove("option");
        extra.remove("pipeline_override");

        self.tasks.push(TaskEntry {
            name: new_task_name,
            label: new_label,
            description: orig.description,
            entry: new_entry,
            default_check: false,
            group: orig.group,
            extra,
        });
        self.interface_dirty = true;
        Ok(self.tasks.len() - 1)
    }

    /// Removes `tasks[task_idx]`. When `delete_exclusive_nodes` is true, also deletes
    /// nodes reachable only by this task and never referenced by any other task.
    pub fn delete_task(
        &mut self,
        task_idx: usize,
        delete_exclusive_nodes: bool,
    ) -> Result<(), String> {
        if task_idx >= self.tasks.len() {
            return Err("未找到要删除的流程".to_owned());
        }
        let target_nodes: BTreeSet<String> = if delete_exclusive_nodes {
            self.task_reachable_nodes(task_idx).into_iter().collect()
        } else {
            BTreeSet::new()
        };
        let other_nodes: BTreeSet<String> = if delete_exclusive_nodes {
            (0..self.tasks.len())
                .filter(|&i| i != task_idx)
                .flat_map(|i| self.task_reachable_nodes(i))
                .collect()
        } else {
            BTreeSet::new()
        };

        self.tasks.remove(task_idx);
        self.interface_dirty = true;

        if delete_exclusive_nodes {
            for node_name in target_nodes.difference(&other_nodes) {
                self.delete_node(node_name);
            }
        }
        Ok(())
    }

    /// Appends a new step to `tasks[task_idx]`, optionally wiring it onto `after_node.next`.
    pub fn add_step_to_task(
        &mut self,
        task_idx: usize,
        preset: StepPreset,
        after_node: Option<&str>,
        auto_link: bool,
    ) -> Result<String, String> {
        let Some(task) = self.tasks.get(task_idx).cloned() else {
            return Err("请先选择一个流程".to_owned());
        };
        let target_file = self
            .node_file
            .get(&task.entry)
            .cloned()
            .unwrap_or_else(|| self.unique_custom_file_name(&task.name.to_ascii_lowercase()));

        let base_prefix = format!("M5771_{}", sanitize_ident(&task.name, "Flow"));
        let step_num = self.task_reachable_nodes(task_idx).len() + 1;
        let suffix = match preset {
            StepPreset::TemplateClick => format!("Click{step_num}"),
            StepPreset::OcrClick => format!("Ocr{step_num}"),
            StepPreset::WaitDelay => format!("Wait{step_num}"),
            StepPreset::PressKey => format!("Key{step_num}"),
            StepPreset::StopTask => format!("Stop{step_num}"),
        };
        let node_name = self.unique_node_name(&format!("{base_prefix}_{suffix}"), &BTreeMap::new());
        let img_rel = format!(
            "custom/{}/step_{step_num}.png",
            sanitize_ident(&task.name, "flow").to_ascii_lowercase()
        );

        let node = make_preset_step(&node_name, step_num, &img_rel, preset);

        let file = self
            .files
            .entry(target_file.clone())
            .or_insert_with(|| PipelineFileDraft {
                rel_path: target_file.clone(),
                node_order: Vec::new(),
                nodes: BTreeMap::new(),
                top_meta: Map::new(),
                dirty: true,
            });
        if let Some(after) = after_node
            && let Some(pos) = file.node_order.iter().position(|n| n == after)
        {
            file.node_order.insert(pos + 1, node_name.clone());
        } else {
            file.node_order.push(node_name.clone());
        }
        file.nodes.insert(node_name.clone(), node);
        file.dirty = true;
        self.node_file.insert(node_name.clone(), target_file);

        // If task entry was missing, promote this node to entry; otherwise link from `after_node`.
        if self.node(&task.entry).is_none() || task.entry.trim().is_empty() {
            self.tasks[task_idx].entry = node_name.clone();
            self.interface_dirty = true;
        } else if auto_link
            && let Some(after) = after_node
            && let Some(prev_node) = self.node_mut(after)
            && !prev_node
                .next
                .iter()
                .any(|item| item.referenced_node() == Some(node_name.as_str()))
        {
            prev_node.next.push(NextTarget::plain(node_name.clone()));
            prev_node.explicit_empty_next = false;
        }

        Ok(node_name)
    }

    pub fn duplicate_node(
        &mut self,
        source_name: &str,
        link_after_source: bool,
    ) -> Result<String, String> {
        let Some(mut cloned) = self.node(source_name).cloned() else {
            return Err(format!("找不到步骤「{source_name}」"));
        };
        let Some(file_rel) = self.node_file.get(source_name).cloned() else {
            return Err(format!("找不到步骤「{source_name}」所在文件"));
        };
        let new_name = self.unique_node_name(&format!("{source_name}_Copy"), &BTreeMap::new());
        cloned.name = new_name.clone();
        if !cloned.doc.trim().is_empty() {
            cloned.doc = format!("{}（副本）", cloned.doc.trim());
        }

        if let Some(file) = self.files.get_mut(&file_rel) {
            if let Some(pos) = file.node_order.iter().position(|n| n == source_name) {
                file.node_order.insert(pos + 1, new_name.clone());
            } else {
                file.node_order.push(new_name.clone());
            }
            file.nodes.insert(new_name.clone(), cloned);
            file.dirty = true;
        }
        self.node_file.insert(new_name.clone(), file_rel);

        if link_after_source
            && let Some(src) = self.node_mut(source_name)
            && !src
                .next
                .iter()
                .any(|item| item.referenced_node() == Some(new_name.as_str()))
        {
            src.next.push(NextTarget::plain(new_name.clone()));
            src.explicit_empty_next = false;
        }

        Ok(new_name)
    }

    pub fn delete_node(&mut self, node_name: &str) {
        let Some(file_rel) = self.node_file.remove(node_name) else {
            return;
        };
        if let Some(file) = self.files.get_mut(&file_rel) {
            file.nodes.remove(node_name);
            file.node_order.retain(|n| n != node_name);
            file.dirty = true;
        }
        // Remove dangling references from all nodes.
        for file in self.files.values_mut() {
            let mut file_changed = false;
            for node in file.nodes.values_mut() {
                let before_next = node.next.len();
                node.next
                    .retain(|item| item.referenced_node() != Some(node_name));
                if node.next.len() != before_next {
                    file_changed = true;
                }
                let before_err = node.on_error.len();
                node.on_error
                    .retain(|item| item.referenced_node() != Some(node_name));
                if node.on_error.len() != before_err {
                    file_changed = true;
                }
            }
            if file_changed {
                file.dirty = true;
            }
        }
    }

    /// Renames a pipeline node and updates every reference across pipeline files
    /// and `interface.json` (`task[*].entry` and `option[*].pipeline_override`).
    pub fn rename_node(&mut self, old_name: &str, new_name_raw: &str) -> Result<(), String> {
        let new_name = new_name_raw.trim();
        if new_name.is_empty() {
            return Err("节点 ID 不能为空".to_owned());
        }
        if new_name == old_name {
            return Ok(());
        }
        if new_name.starts_with('$') || new_name.starts_with('[') {
            return Err("节点 ID 不能以 `$` 或 `[` 开头（MAA 保留前缀）".to_owned());
        }
        if new_name.chars().any(char::is_whitespace) {
            return Err("节点 ID 不能包含空格或换行".to_owned());
        }
        if self.node_file.contains_key(new_name) {
            return Err(format!("已存在同名节点「{new_name}」"));
        }
        let Some(file_rel) = self.node_file.remove(old_name) else {
            return Err(format!("找不到节点「{old_name}」"));
        };

        if let Some(file) = self.files.get_mut(&file_rel) {
            if let Some(mut node) = file.nodes.remove(old_name) {
                node.name = new_name.to_owned();
                file.nodes.insert(new_name.to_owned(), node);
            }
            for item in &mut file.node_order {
                if item == old_name {
                    *item = new_name.to_owned();
                }
            }
            file.dirty = true;
        }
        self.node_file.insert(new_name.to_owned(), file_rel);

        // Rewrite all references in every pipeline file.
        for file in self.files.values_mut() {
            let mut changed = false;
            for node in file.nodes.values_mut() {
                for item in &mut node.next {
                    if item.rewrite_node_name(old_name, new_name) {
                        changed = true;
                    }
                }
                for item in &mut node.on_error {
                    if item.rewrite_node_name(old_name, new_name) {
                        changed = true;
                    }
                }
                let before = format!("{:?}", node.recognition);
                node.recognition.rewrite_node_ref(old_name, new_name);
                if format!("{:?}", node.recognition) != before {
                    changed = true;
                }
                let before = format!("{:?}", node.action);
                node.action.rewrite_node_ref(old_name, new_name);
                if format!("{:?}", node.action) != before {
                    changed = true;
                }
            }
            if changed {
                file.dirty = true;
            }
        }

        // Rewrite task entries and option pipeline_override keys in interface.json.
        for task in &mut self.tasks {
            if task.entry == old_name {
                task.entry = new_name.to_owned();
                self.interface_dirty = true;
            }
            if let Some(po) = task.extra.get_mut("pipeline_override")
                && rename_json_object_key(po, old_name, new_name)
            {
                self.interface_dirty = true;
            }
        }
        if let Some(Value::Object(opts)) = self.interface_doc.get_mut("option") {
            for opt_val in opts.values_mut() {
                if let Some(opt_obj) = opt_val.as_object_mut() {
                    if let Some(po) = opt_obj.get_mut("pipeline_override")
                        && rename_json_object_key(po, old_name, new_name)
                    {
                        self.interface_dirty = true;
                    }
                    if let Some(Value::Array(cases)) = opt_obj.get_mut("cases") {
                        for c in cases {
                            if let Some(po) = c.get_mut("pipeline_override")
                                && rename_json_object_key(po, old_name, new_name)
                            {
                                self.interface_dirty = true;
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Reorders two adjacent steps in a task. If the pair forms a simple linear link
    /// (`first.next == [second]`), swaps their actual execution chain (including `task.entry`).
    pub fn move_step_in_task(
        &mut self,
        task_idx: usize,
        node_name: &str,
        move_up: bool,
    ) -> ReorderOutcome {
        let ordered = self.task_reachable_nodes(task_idx);
        let Some(pos) = ordered.iter().position(|n| n == node_name) else {
            return ReorderOutcome::NoOp;
        };
        let (first_idx, second_idx) = if move_up {
            if pos == 0 {
                return ReorderOutcome::NoOp;
            }
            (pos - 1, pos)
        } else {
            if pos + 1 >= ordered.len() {
                return ReorderOutcome::NoOp;
            }
            (pos, pos + 1)
        };

        let first = ordered[first_idx].clone();
        let second = ordered[second_idx].clone();

        // Always swap file ordering when both reside in the same pipeline file.
        if let (Some(f1), Some(f2)) = (self.node_file.get(&first), self.node_file.get(&second))
            && f1 == f2
            && let Some(file) = self.files.get_mut(f1)
            && let (Some(i1), Some(i2)) = (
                file.node_order.iter().position(|n| n == &first),
                file.node_order.iter().position(|n| n == &second),
            )
        {
            file.node_order.swap(i1, i2);
            file.dirty = true;
        }

        // Check whether `first -> second` is a clean linear link we can safely swap.
        let is_linear = self.node(&first).is_some_and(|n| {
            n.next.len() == 1
                && n.next[0].referenced_node() == Some(second.as_str())
                && !n.next[0].is_jump_back()
        }) && self.node(&second).is_some_and(|n| {
            !n.next
                .iter()
                .any(|x| x.referenced_node() == Some(second.as_str()))
        });

        if !is_linear {
            return ReorderOutcome::ReorderedFileOnly;
        }

        let second_old_next = self
            .node(&second)
            .map(|n| n.next.clone())
            .unwrap_or_default();

        // Redirect incoming edges targeting `first` (within this task) to `second`.
        if self.tasks[task_idx].entry == first {
            self.tasks[task_idx].entry = second.clone();
            self.interface_dirty = true;
        }
        for other in &ordered {
            if other == &first || other == &second {
                continue;
            }
            if let Some(n) = self.node_mut(other) {
                for item in &mut n.next {
                    item.rewrite_node_name(&first, &second);
                }
            }
        }

        // Wire `second -> first -> second_old_next`.
        if let Some(n2) = self.node_mut(&second) {
            n2.next = vec![NextTarget::plain(first.clone())];
            n2.explicit_empty_next = false;
        }
        if let Some(n1) = self.node_mut(&first) {
            n1.next = second_old_next
                .into_iter()
                .filter(|item| item.referenced_node() != Some(first.as_str()))
                .collect();
            n1.explicit_empty_next = false;
        }

        ReorderOutcome::SwappedChain
    }

    /// Applies a freshly cropped PNG template and optional ROI back into a step.
    pub fn apply_cropped_template(
        &mut self,
        node_name: &str,
        rel_path: &str,
        roi: Option<[i32; 4]>,
        threshold: f64,
    ) -> bool {
        self.apply_cropped_template_with_mask(node_name, rel_path, roi, threshold, None)
    }

    /// Applies a cropped template, optionally setting or preserving its green mask.
    pub fn apply_cropped_template_with_mask(
        &mut self,
        node_name: &str,
        rel_path: &str,
        roi: Option<[i32; 4]>,
        threshold: f64,
        green_mask: Option<bool>,
    ) -> bool {
        let Some(node) = self.node_mut(node_name) else {
            return false;
        };
        let norm = rel_path.trim().replace('\\', "/");
        match &mut node.recognition {
            RecognitionDraft::TemplateMatch {
                templates,
                threshold: th,
                roi: node_roi,
                green_mask: mask,
                ..
            } => {
                if templates.is_empty() {
                    templates.push(norm);
                } else {
                    templates[0] = norm;
                }
                *th = round2(threshold.clamp(0.01, 1.0));
                if let Some(r) = roi {
                    *node_roi = Some(r);
                }
                if let Some(enabled) = green_mask {
                    *mask = enabled;
                }
            }
            _ => {
                node.recognition = RecognitionDraft::TemplateMatch {
                    templates: vec![norm],
                    threshold: round2(threshold.clamp(0.01, 1.0)),
                    roi,
                    green_mask: green_mask.unwrap_or(false),
                    extra: Map::new(),
                };
            }
        }
        true
    }

    /// Replaces a node recognition with a ColorMatch selection.
    #[allow(clippy::too_many_arguments)]
    pub fn apply_color_match(
        &mut self,
        node_name: &str,
        method: i32,
        lower: Vec<i32>,
        upper: Vec<i32>,
        count: u32,
        roi: Option<[i32; 4]>,
        connected: bool,
    ) -> bool {
        let Some(node) = self.node_mut(node_name) else {
            return false;
        };
        node.recognition = RecognitionDraft::ColorMatch {
            method,
            lower,
            upper,
            count,
            roi,
            connected,
            extra: Map::new(),
        };
        true
    }

    pub fn node_pretty_json(&self, node_name: &str) -> Option<String> {
        let node = self.node(node_name)?;
        serde_json::to_string_pretty(&node.to_value()).ok()
    }

    pub fn apply_raw_node_json(&mut self, node_name: &str, raw_json: &str) -> Result<(), String> {
        let parsed: Value =
            serde_json::from_str(raw_json).map_err(|err| format!("JSON 语法错误：{err}"))?;
        let draft = NodeDraft::from_value(node_name.to_owned(), &parsed)?;
        let Some(rel) = self.node_file.get(node_name).cloned() else {
            return Err(format!("找不到节点「{node_name}」"));
        };
        if let Some(file) = self.files.get_mut(&rel) {
            file.nodes.insert(node_name.to_owned(), draft);
            file.dirty = true;
        }
        Ok(())
    }

    /// Validates `tasks[task_idx]` and returns actionable diagnostics.
    #[allow(clippy::single_match)]
    pub fn validate_task(
        &self,
        task_idx: usize,
        image_root: &Path,
        bundle_root: &Path,
    ) -> Vec<FlowDiagnostic> {
        let mut out = Vec::new();
        let Some(task) = self.tasks.get(task_idx) else {
            return out;
        };

        if task.entry.trim().is_empty() || self.node(&task.entry).is_none() {
            out.push(FlowDiagnostic {
                level: DiagnosticLevel::Error,
                message: format!(
                    "入口节点「{}」不存在，请在下方添加步骤或重新指定入口节点。",
                    task.entry
                ),
                node_name: None,
                missing_template: None,
            });
            return out;
        }

        let reachable = self.task_reachable_nodes(task_idx);
        let mut ocr_uses: Vec<(String, bool, String)> = Vec::new();

        for name in &reachable {
            let Some(node) = self.node(name) else {
                continue;
            };
            match &node.recognition {
                RecognitionDraft::TemplateMatch { templates, .. } => {
                    let valid_tpls: Vec<&str> = templates
                        .iter()
                        .map(String::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .collect();
                    if valid_tpls.is_empty() {
                        out.push(FlowDiagnostic {
                            level: DiagnosticLevel::Error,
                            message: format!(
                                "步骤「{}」未填写模板图片路径。",
                                node.display_title()
                            ),
                            node_name: Some(name.clone()),
                            missing_template: Some(format!(
                                "custom/{}.png",
                                sanitize_ident(name, "step").to_ascii_lowercase()
                            )),
                        });
                    } else {
                        for tpl in valid_tpls {
                            let norm = tpl.replace('\\', "/");
                            if !image_root.join(&norm).is_file() {
                                out.push(FlowDiagnostic {
                                    level: DiagnosticLevel::Warning,
                                    message: format!(
                                        "步骤「{}」缺少模板图：{norm}",
                                        node.display_title()
                                    ),
                                    node_name: Some(name.clone()),
                                    missing_template: Some(norm),
                                });
                            }
                        }
                    }
                }
                _ => {}
            }
            collect_ocr_uses(&node.recognition, &mut ocr_uses);
            let mut visited_ocr_refs = BTreeSet::new();
            self.collect_ocr_reference_nodes(
                &node.recognition,
                &mut visited_ocr_refs,
                &mut ocr_uses,
            );
            self.validate_inline_recognition(&node.recognition, name, &mut out);

            for target in node.next.iter().chain(node.on_error.iter()) {
                if let Some(target_name) = target.referenced_node()
                    && self.node(target_name).is_none()
                {
                    out.push(FlowDiagnostic {
                        level: DiagnosticLevel::Error,
                        message: format!(
                            "步骤「{}」引用了不存在的目标节点「{target_name}」。",
                            node.display_title()
                        ),
                        node_name: Some(name.clone()),
                        missing_template: None,
                    });
                }
            }
        }

        validate_ocr_models(bundle_root, &ocr_uses, &mut out);

        out
    }

    fn collect_ocr_reference_nodes(
        &self,
        recognition: &RecognitionDraft,
        visited: &mut BTreeSet<String>,
        uses: &mut Vec<(String, bool, String)>,
    ) {
        let items: &[Value] = match recognition {
            RecognitionDraft::And { all_of, .. } => all_of,
            RecognitionDraft::Or { any_of, .. } => any_of,
            _ => return,
        };
        for item in items {
            if let Some(name) = item.as_str() {
                if visited.insert(name.to_owned())
                    && let Some(node) = self.node(name)
                {
                    collect_ocr_uses(&node.recognition, uses);
                    self.collect_ocr_reference_nodes(&node.recognition, visited, uses);
                }
            } else {
                let mut dummy = Map::new();
                self.collect_ocr_reference_nodes(
                    &parse_recognition(Some(item), &mut dummy),
                    visited,
                    uses,
                );
            }
        }
    }

    fn validate_inline_recognition(
        &self,
        recognition: &RecognitionDraft,
        node_name: &str,
        out: &mut Vec<FlowDiagnostic>,
    ) {
        match recognition {
            RecognitionDraft::Ocr {
                color_filter,
                condition,
                ..
            } => {
                let filter = color_filter.trim();
                if !filter.is_empty() {
                    match self.node(filter) {
                        None => out.push(FlowDiagnostic {
                            level: DiagnosticLevel::Warning,
                            message: format!(
                                "步骤「{node_name}」OCR color_filter 引用了不存在的节点「{filter}」"
                            ),
                            node_name: Some(node_name.to_owned()),
                            missing_template: None,
                        }),
                        Some(target) if target.recognition.kind_id() != "ColorMatch" => {
                            out.push(FlowDiagnostic {
                                level: DiagnosticLevel::Warning,
                                message: format!(
                                    "步骤「{node_name}」OCR color_filter「{filter}」不是 ColorMatch 节点"
                                ),
                                node_name: Some(node_name.to_owned()),
                                missing_template: None,
                            });
                        }
                        _ => {}
                    }
                }
                if !condition.trim().is_empty() && !valid_ocr_condition(condition) {
                    out.push(FlowDiagnostic {
                        level: DiagnosticLevel::Warning,
                        message: format!(
                            "步骤「{node_name}」OCR condition「{condition}」格式无效，应为 <lhs> <op> <rhs>"
                        ),
                        node_name: Some(node_name.to_owned()),
                        missing_template: None,
                    });
                }
            }
            RecognitionDraft::And { all_of, .. } => {
                if all_of.is_empty() {
                    out.push(FlowDiagnostic {
                        level: DiagnosticLevel::Warning,
                        message: format!("步骤「{node_name}」And.all_of 不能为空"),
                        node_name: Some(node_name.to_owned()),
                        missing_template: None,
                    });
                }
                for item in all_of {
                    self.validate_inline_item(item, node_name, out);
                }
            }
            RecognitionDraft::Or { any_of, .. } => {
                if any_of.is_empty() {
                    out.push(FlowDiagnostic {
                        level: DiagnosticLevel::Warning,
                        message: format!("步骤「{node_name}」Or.any_of 不能为空"),
                        node_name: Some(node_name.to_owned()),
                        missing_template: None,
                    });
                }
                for item in any_of {
                    self.validate_inline_item(item, node_name, out);
                }
            }
            _ => {}
        }
    }

    fn validate_inline_item(&self, item: &Value, node_name: &str, out: &mut Vec<FlowDiagnostic>) {
        if let Some(name) = item.as_str() {
            if self.node(name).is_none() {
                out.push(FlowDiagnostic {
                    level: DiagnosticLevel::Warning,
                    message: format!("步骤「{node_name}」内联识别引用了不存在的节点「{name}」"),
                    node_name: Some(node_name.to_owned()),
                    missing_template: None,
                });
            }
            return;
        }
        let mut dummy = Map::new();
        let parsed = parse_recognition(Some(item), &mut dummy);
        self.validate_inline_recognition(&parsed, node_name, out);
    }

    /// Saves modified `interface.json` and dirty `pipeline/*.json` files atomically.
    pub fn save(
        &mut self,
        interface_path: &Path,
        pipeline_dir: &Path,
    ) -> Result<SaveReport, String> {
        let mut report = SaveReport {
            saved_interface: false,
            saved_files: Vec::new(),
            removed_files: Vec::new(),
        };

        if self.interface_dirty {
            let mut doc = self.interface_doc.clone();
            doc.insert(
                "task".into(),
                Value::Array(self.tasks.iter().map(TaskEntry::to_value).collect()),
            );
            let text = serde_json::to_string_pretty(&Value::Object(doc))
                .map(|s| format!("{s}\n"))
                .map_err(|err| format!("序列化 interface.json 失败：{err}"))?;
            atomic_write(interface_path, &text)?;
            self.interface_doc.insert(
                "task".into(),
                Value::Array(self.tasks.iter().map(TaskEntry::to_value).collect()),
            );
            self.interface_dirty = false;
            report.saved_interface = true;
        }

        let mut empty_custom_files = Vec::new();
        for (rel, file) in &mut self.files {
            if !file.dirty {
                continue;
            }
            let dest = pipeline_dir.join(rel);
            if file.nodes.is_empty() && rel.starts_with("custom_") {
                if dest.is_file() {
                    let _ = fs::remove_file(&dest);
                }
                file.dirty = false;
                empty_custom_files.push(rel.clone());
                report.removed_files.push(rel.clone());
                continue;
            }
            let text = file.to_pretty_json()?;
            atomic_write(&dest, &text)?;
            file.dirty = false;
            report.saved_files.push(rel.clone());
        }
        for rel in empty_custom_files {
            self.files.remove(&rel);
        }

        Ok(report)
    }

    fn unique_task_name(&self, base: &str) -> String {
        let base = sanitize_ident(base, "CustomFlow");
        if !self.tasks.iter().any(|t| t.name == base) {
            return base;
        }
        for idx in 2..1000 {
            let cand = format!("{base}_{idx}");
            if !self.tasks.iter().any(|t| t.name == cand) {
                return cand;
            }
        }
        format!("{base}_{}", chrono::Local::now().timestamp())
    }

    fn unique_node_name(&self, base: &str, reserved: &BTreeMap<String, String>) -> String {
        let base = sanitize_ident(base, "Step");
        let taken =
            |cand: &str| self.node_file.contains_key(cand) || reserved.values().any(|v| v == cand);
        if !taken(&base) {
            return base;
        }
        for idx in 2..1000 {
            let cand = format!("{base}_{idx}");
            if !taken(&cand) {
                return cand;
            }
        }
        format!("{base}_{}", chrono::Local::now().timestamp())
    }

    fn unique_custom_file_name(&self, base_slug: &str) -> String {
        let slug = sanitize_ident(base_slug, "flow").to_ascii_lowercase();
        let cand = format!("custom_{slug}.json");
        if !self.files.contains_key(&cand) {
            return cand;
        }
        for idx in 2..1000 {
            let next = format!("custom_{slug}_{idx}.json");
            if !self.files.contains_key(&next) {
                return next;
            }
        }
        format!("custom_{slug}_{}.json", chrono::Local::now().timestamp())
    }
}

/// Human-friendly label for common Windows virtual key codes used by `ClickKey`.
pub fn vk_label(vk: i32) -> String {
    match vk {
        9 => "Tab (9)".to_owned(),
        13 => "Enter (13)".to_owned(),
        27 => "Esc (27)".to_owned(),
        32 => "Space (32)".to_owned(),
        37 => "← (37)".to_owned(),
        38 => "↑ (38)".to_owned(),
        39 => "→ (39)".to_owned(),
        40 => "↓ (40)".to_owned(),
        48..=57 => format!("{} ({vk})", (vk as u8) as char),
        65..=90 => format!("{} ({vk})", (vk as u8) as char),
        112..=123 => format!("F{} ({vk})", vk - 111),
        _ => format!("VK({vk})"),
    }
}

pub const COMMON_KEYS: &[(i32, &str)] = &[
    (27, "Esc"),
    (32, "Space"),
    (13, "Enter"),
    (9, "Tab"),
    (70, "F"),
];

// ---------------------------------------------------------------------------
// Parsing & serialization helpers
// ---------------------------------------------------------------------------

fn option_names(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        Value::String(name) => vec![name.clone()],
        _ => Vec::new(),
    }
}

fn remove_option_name(value: &mut Value, name: &str) -> bool {
    let before = value.clone();
    match value {
        Value::Array(items) => items.retain(|item| item.as_str() != Some(name)),
        Value::String(current) if current == name => *value = json!([]),
        _ => {}
    }
    *value != before
}

fn update_option_attachment(value: &mut Value, name: &str, attached: bool) -> bool {
    if !value.is_array() {
        *value = json!([]);
    }
    let Some(items) = value.as_array_mut() else {
        return false;
    };
    let changed = if attached {
        if items.iter().any(|item| item.as_str() == Some(name)) {
            false
        } else {
            items.push(Value::String(name.to_owned()));
            true
        }
    } else {
        let old_len = items.len();
        items.retain(|item| item.as_str() != Some(name));
        items.len() != old_len
    };
    if changed {
        items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
    }
    changed
}

fn collect_ocr_uses(recognition: &RecognitionDraft, uses: &mut Vec<(String, bool, String)>) {
    match recognition {
        RecognitionDraft::Ocr {
            only_rec,
            model,
            engine,
            ..
        } => {
            if engine != "WeChatOCR" {
                uses.push((model.clone(), *only_rec, recognition.kind_id().to_owned()));
            }
        }
        RecognitionDraft::And { all_of, .. } => {
            for item in all_of {
                let mut dummy = Map::new();
                collect_ocr_uses(&parse_recognition(Some(item), &mut dummy), uses);
            }
        }
        RecognitionDraft::Or { any_of, .. } => {
            for item in any_of {
                let mut dummy = Map::new();
                collect_ocr_uses(&parse_recognition(Some(item), &mut dummy), uses);
            }
        }
        _ => {}
    }
}

fn valid_ocr_condition(condition: &str) -> bool {
    let Ok(re) = regex::Regex::new(
        r"^\s*(\$[0-9]+|-?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?)\s*(>=|<=|==|!=|>|<)\s*(\$[0-9]+|-?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?)\s*$",
    ) else {
        return false;
    };
    re.captures(condition).is_some_and(|caps| {
        [1, 3].into_iter().all(|idx| {
            caps.get(idx).is_some_and(|side| {
                side.as_str().starts_with('$')
                    || side.as_str().parse::<f64>().is_ok_and(f64::is_finite)
            })
        })
    })
}

fn validate_ocr_models(
    bundle_root: &Path,
    uses: &[(String, bool, String)],
    out: &mut Vec<FlowDiagnostic>,
) {
    use std::collections::BTreeMap;
    let mut dirs: BTreeMap<String, Vec<bool>> = BTreeMap::new();
    for (model, only_rec, _) in uses {
        dirs.entry(model.trim().replace('\\', "/"))
            .or_default()
            .push(*only_rec);
    }
    for (model, only_recs) in dirs {
        let root = bundle_root.join("model").join("ocr");
        let dir = if model.is_empty() {
            root.clone()
        } else {
            let relative = Path::new(&model);
            if relative.is_absolute()
                || model.split('/').any(|part| part == "..")
                || model.split('/').any(|part| part == ".")
                || model.starts_with('~')
            {
                out.push(FlowDiagnostic {
                    level: DiagnosticLevel::Error,
                    message: format!("OCR model「{model}」不是 model/ocr 下的合法相对子目录"),
                    node_name: None,
                    missing_template: None,
                });
                continue;
            }
            root.join(relative)
        };
        let display = if model.is_empty() {
            "model/ocr".to_owned()
        } else {
            format!("model/ocr/{model}")
        };
        if !dir.is_dir() {
            out.push(FlowDiagnostic {
                level: DiagnosticLevel::Warning,
                message: format!("OCR 模型目录缺失（MissingDir）：{display}"),
                node_name: None,
                missing_template: None,
            });
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries.filter_map(Result::ok).count(),
            Err(_) => 0,
        };
        if entries == 0 {
            out.push(FlowDiagnostic {
                level: DiagnosticLevel::Warning,
                message: format!("OCR 模型目录为空（EmptyDir）：{display}"),
                node_name: None,
                missing_template: None,
            });
            continue;
        }
        let mut missing = Vec::new();
        if !dir.join("rec.onnx").is_file() {
            missing.push("rec.onnx");
        }
        if !dir.join("keys.txt").is_file() {
            missing.push("keys.txt");
        }
        if !only_recs.iter().all(|only_rec| *only_rec) && !dir.join("det.onnx").is_file() {
            missing.push("det.onnx");
        }
        if !missing.is_empty() {
            out.push(FlowDiagnostic {
                level: DiagnosticLevel::Warning,
                message: format!(
                    "OCR 模型缺少文件（MissingFiles）：{}（{}）",
                    display,
                    missing.join(", ")
                ),
                node_name: None,
                missing_template: None,
            });
        }
    }
}

fn build_typed_obj(kind: &str, param: Map<String, Value>) -> Value {
    let mut obj = Map::new();
    obj.insert("type".into(), Value::String(kind.to_owned()));
    if !param.is_empty() {
        obj.insert("param".into(), Value::Object(param));
    }
    Value::Object(obj)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn rect_to_value(r: [i32; 4]) -> Value {
    json!([r[0], r[1], r[2], r[3]])
}

fn parse_rect(v: Option<&Value>) -> Option<[i32; 4]> {
    let arr = v?.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    Some([
        arr[0].as_i64()? as i32,
        arr[1].as_i64()? as i32,
        arr[2].as_i64()? as i32,
        arr[3].as_i64()? as i32,
    ])
}

fn val_to_u32(v: &Value) -> Option<u32> {
    v.as_u64().and_then(|n| u32::try_from(n).ok())
}

fn parse_wait_freezes(v: Option<&Value>) -> (Option<u32>, Map<String, Value>) {
    match v {
        Some(Value::Number(n)) => (n.as_u64().map(|v| v as u32), Map::new()),
        Some(Value::Object(m)) => {
            let mut rest = m.clone();
            let ms = rest.remove("time").and_then(|v| val_to_u32(&v));
            (ms, rest)
        }
        _ => (None, Map::new()),
    }
}

fn inline_recognition_templates(value: &Value) -> Vec<String> {
    let mut dummy = Map::new();
    let parsed = parse_recognition(Some(value), &mut dummy);
    parsed.referenced_templates()
}

fn rewrite_inline_recognition(value: &mut Value, old_name: &str, new_name: &str) {
    if value.as_str() == Some(old_name) {
        *value = Value::String(new_name.to_owned());
        return;
    }
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    let kind = obj.get("type").and_then(Value::as_str).map(str::to_owned);
    rewrite_inline_param(obj, old_name, new_name);
    if let Some(param) = obj.get_mut("param").and_then(Value::as_object_mut) {
        if let Some(kind) = kind {
            rewrite_typed_inline_param(&kind, param, old_name, new_name);
        } else {
            rewrite_inline_param(param, old_name, new_name);
        }
    }
}

fn rewrite_inline_param(param: &mut Map<String, Value>, old_name: &str, new_name: &str) {
    if let Some(kind) = param.get("recognition").and_then(Value::as_str) {
        // v1 inline node object: recognition kind and fields share one object.
        let kind = kind.to_owned();
        rewrite_typed_inline_param(&kind, param, old_name, new_name);
        return;
    }
    let kind = param.get("type").and_then(Value::as_str).map(str::to_owned);
    if let Some(kind) = kind {
        rewrite_typed_inline_param(&kind, param, old_name, new_name);
    }
}

fn rewrite_typed_inline_param(
    kind: &str,
    param: &mut Map<String, Value>,
    old_name: &str,
    new_name: &str,
) {
    match kind {
        "And" => {
            if let Some(items) = param.get_mut("all_of").and_then(Value::as_array_mut) {
                for item in items {
                    rewrite_inline_recognition(item, old_name, new_name);
                }
            }
        }
        "Or" => {
            if let Some(items) = param.get_mut("any_of").and_then(Value::as_array_mut) {
                for item in items {
                    rewrite_inline_recognition(item, old_name, new_name);
                }
            }
        }
        "OCR" if param.get("color_filter").and_then(Value::as_str) == Some(old_name) => {
            param.insert("color_filter".into(), Value::String(new_name.to_owned()));
        }
        _ => {}
    }
}

fn parse_replace(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(value) = value else {
        return Vec::new();
    };
    let pair = |arr: &[Value]| {
        if arr.len() != 2 {
            return None;
        }
        Some((arr[0].as_str()?.to_owned(), arr[1].as_str()?.to_owned()))
    };
    match value {
        Value::Array(arr) if arr.len() == 2 && arr.iter().all(Value::is_string) => {
            pair(arr).into_iter().collect()
        }
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_array().and_then(|arr| pair(arr)))
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_str_or_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_i32_list(v: Option<&Value>) -> Vec<i32> {
    match v {
        Some(Value::Number(n)) => n.as_i64().map(|x| vec![x as i32]).unwrap_or_default(),
        Some(Value::Array(arr)) => {
            // Handle both `[r, g, b]` and nested `[[r, g, b]]` by unwrapping first entry.
            if let Some(Value::Array(inner)) = arr.first() {
                inner
                    .iter()
                    .filter_map(|x| x.as_i64().map(|n| n as i32))
                    .collect()
            } else {
                arr.iter()
                    .filter_map(|x| x.as_i64().map(|n| n as i32))
                    .collect()
            }
        }
        _ => Vec::new(),
    }
}

fn parse_next_list(v: Option<&Value>) -> Vec<NextTarget> {
    match v {
        Some(Value::Array(arr)) => arr.iter().filter_map(NextTarget::from_value).collect(),
        Some(other) => NextTarget::from_value(other).into_iter().collect(),
        None => Vec::new(),
    }
}

fn parse_recognition(
    rec_val: Option<&Value>,
    node_extra: &mut Map<String, Value>,
) -> RecognitionDraft {
    let Some(val) = rec_val else {
        return RecognitionDraft::DirectHit {
            roi: None,
            extra: Map::new(),
        };
    };

    // Detect both v2 object (`{"type": "...", "param": {...}}`) and v1 string (`"TemplateMatch"`).
    let (kind, mut param, is_v2_obj) = match val {
        Value::Object(obj) => {
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("DirectHit")
                .to_owned();
            let param = obj
                .get("param")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            (kind, param, true)
        }
        Value::String(s) => {
            // Lift common v1 flat recognition keys from node_extra into param.
            let mut lifted = Map::new();
            for key in [
                "roi",
                "roi_offset",
                "template",
                "threshold",
                "green_mask",
                "expected",
                "only_rec",
                "method",
                "lower",
                "upper",
                "count",
                "connected",
                "order_by",
                "index",
                "condition",
                "color_filter",
                "replace",
                "model",
                "engine",
                "all_of",
                "any_of",
                "box_index",
            ] {
                if let Some(v) = node_extra.remove(key) {
                    lifted.insert(key.to_owned(), v);
                }
            }
            (s.clone(), lifted, false)
        }
        _ => {
            return RecognitionDraft::CustomRaw {
                kind: "Unknown".to_owned(),
                raw: val.clone(),
            };
        }
    };

    match kind.as_str() {
        "DirectHit" => {
            let roi = parse_rect(param.get("roi"));
            if roi.is_some() {
                param.remove("roi");
            }
            RecognitionDraft::DirectHit { roi, extra: param }
        }
        "TemplateMatch" => {
            let templates = parse_str_or_list(param.remove("template").as_ref());
            let threshold = match param.remove("threshold") {
                Some(Value::Number(n)) => n.as_f64().unwrap_or(0.80),
                Some(Value::Array(arr)) => arr.first().and_then(Value::as_f64).unwrap_or(0.80),
                _ => 0.80,
            };
            let roi = parse_rect(param.get("roi"));
            if roi.is_some() {
                param.remove("roi");
            }
            let green_mask = param
                .remove("green_mask")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            RecognitionDraft::TemplateMatch {
                templates,
                threshold,
                roi,
                green_mask,
                extra: param,
            }
        }
        "OCR" => {
            let expected = parse_str_or_list(param.remove("expected").as_ref());
            let threshold = param.remove("threshold").and_then(|v| v.as_f64());
            let roi = parse_rect(param.get("roi"));
            if roi.is_some() {
                param.remove("roi");
            }
            let only_rec = param
                .remove("only_rec")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let condition = param
                .remove("condition")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let color_filter = param
                .remove("color_filter")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let replace = parse_replace(param.remove("replace").as_ref());
            let model = param
                .remove("model")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let engine = param
                .remove("engine")
                .and_then(|v| v.as_str().map(str::to_owned))
                .filter(|s| s == "WeChatOCR")
                .unwrap_or_default();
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
                extra: param,
            }
        }
        "And" => {
            let all_of = param
                .remove("all_of")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            let box_index = param
                .remove("box_index")
                .and_then(|v| v.as_i64())
                .map(|v| v as i32);
            RecognitionDraft::And {
                all_of,
                box_index,
                extra: param,
            }
        }
        "Or" => {
            let any_of = param
                .remove("any_of")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            RecognitionDraft::Or {
                any_of,
                extra: param,
            }
        }
        "ColorMatch" => {
            let method = param.remove("method").and_then(|v| v.as_i64()).unwrap_or(4) as i32;
            let lower = parse_i32_list(param.remove("lower").as_ref());
            let upper = parse_i32_list(param.remove("upper").as_ref());
            let count = param
                .remove("count")
                .and_then(|v| val_to_u32(&v))
                .unwrap_or(1);
            let roi = parse_rect(param.get("roi"));
            if roi.is_some() {
                param.remove("roi");
            }
            let connected = param
                .remove("connected")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            RecognitionDraft::ColorMatch {
                method,
                lower,
                upper,
                count,
                roi,
                connected,
                extra: param,
            }
        }
        _ => RecognitionDraft::CustomRaw {
            kind: kind.clone(),
            raw: if is_v2_obj {
                val.clone()
            } else {
                build_typed_obj(&kind, param)
            },
        },
    }
}

fn parse_action(act_val: Option<&Value>, node_extra: &mut Map<String, Value>) -> ActionDraft {
    let Some(val) = act_val else {
        return ActionDraft::DoNothing;
    };

    let (kind, mut param, is_v2_obj) = match val {
        Value::Object(obj) => {
            let kind = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("DoNothing")
                .to_owned();
            let param = obj
                .get("param")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            (kind, param, true)
        }
        Value::String(s) => {
            let mut lifted = Map::new();
            for key in [
                "target",
                "target_offset",
                "begin",
                "begin_offset",
                "end",
                "end_offset",
                "duration",
                "key",
                "input_text",
                "target_method",
                "package",
                "dx",
                "dy",
                "swipes",
                "win32",
                "bind_timeout",
            ] {
                if let Some(v) = node_extra.remove(key) {
                    lifted.insert(key.to_owned(), v);
                }
            }
            (s.clone(), lifted, false)
        }
        _ => {
            return ActionDraft::CustomRaw {
                kind: "Unknown".to_owned(),
                raw: val.clone(),
            };
        }
    };

    match kind.as_str() {
        "DoNothing" => ActionDraft::DoNothing,
        "StopTask" => ActionDraft::StopTask,
        "Click" => {
            let target = TargetDraft::from_value(param.remove("target").as_ref());
            let target_offset = parse_rect(param.get("target_offset"));
            if target_offset.is_some() {
                param.remove("target_offset");
            }
            let target_method = param
                .remove("target_method")
                .and_then(|v| v.as_str().map(str::to_owned))
                .filter(|s| !s.is_empty());
            ActionDraft::Click {
                target,
                target_offset,
                target_method,
                extra: param,
            }
        }
        "LongPress" => {
            let target = TargetDraft::from_value(param.remove("target").as_ref());
            let duration = param
                .remove("duration")
                .and_then(|v| val_to_u32(&v))
                .unwrap_or(1000);
            let target_offset = parse_rect(param.get("target_offset"));
            if target_offset.is_some() {
                param.remove("target_offset");
            }
            ActionDraft::LongPress {
                target,
                duration,
                target_offset,
                extra: param,
            }
        }
        "Swipe" => {
            let begin = TargetDraft::from_value(param.remove("begin").as_ref());
            let end = TargetDraft::from_value(param.remove("end").as_ref());
            let duration = param
                .remove("duration")
                .and_then(|v| val_to_u32(&v))
                .unwrap_or(300);
            ActionDraft::Swipe {
                begin,
                end,
                duration,
                extra: param,
            }
        }
        "ClickKey" => {
            let keys = parse_i32_list(param.remove("key").as_ref());
            ActionDraft::ClickKey { keys, extra: param }
        }
        "InputText" => {
            let input_text = param
                .remove("input_text")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            ActionDraft::InputText {
                input_text,
                extra: param,
            }
        }
        "StartApp" | "StopApp" => {
            let package = param
                .remove("package")
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            if kind == "StartApp" {
                ActionDraft::StartApp {
                    package,
                    extra: param,
                }
            } else {
                ActionDraft::StopApp {
                    package,
                    extra: param,
                }
            }
        }
        "Scroll" => {
            let dx = param.remove("dx").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let dy = param.remove("dy").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
            let target = TargetDraft::from_value(param.remove("target").as_ref());
            let target_offset = parse_rect(param.get("target_offset"));
            if target_offset.is_some() {
                param.remove("target_offset");
            }
            let target_method = param
                .remove("target_method")
                .and_then(|v| v.as_str().map(str::to_owned))
                .filter(|s| !s.is_empty());
            ActionDraft::Scroll {
                dx,
                dy,
                target,
                target_offset,
                target_method,
                extra: param,
            }
        }
        "MultiSwipe" => {
            let swipes = param
                .remove("swipes")
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default();
            ActionDraft::MultiSwipe {
                swipes,
                extra: param,
            }
        }
        "BindTarget" => {
            let win32 = param.remove("win32");
            let bind_timeout = param.remove("bind_timeout").and_then(|v| val_to_u32(&v));
            ActionDraft::BindTarget {
                win32,
                bind_timeout,
                extra: param,
            }
        }
        _ => ActionDraft::CustomRaw {
            kind: kind.clone(),
            raw: if is_v2_obj {
                val.clone()
            } else {
                build_typed_obj(&kind, param)
            },
        },
    }
}

fn make_preset_step(name: &str, step_num: usize, img_rel: &str, preset: StepPreset) -> NodeDraft {
    match preset {
        StepPreset::TemplateClick => NodeDraft {
            name: name.to_owned(),
            doc: format!("步骤 {step_num}：找图并点击"),
            enabled: true,
            explicit_enabled: false,
            inverse: false,
            recognition: RecognitionDraft::TemplateMatch {
                templates: vec![img_rel.to_owned()],
                threshold: 0.80,
                roi: None,
                green_mask: false,
                extra: Map::new(),
            },
            action: ActionDraft::Click {
                target: TargetDraft::SelfMatch,
                target_offset: None,
                target_method: None,
                extra: Map::new(),
            },
            pre_delay: None,
            post_delay: Some(500),
            timeout: Some(20000),
            rate_limit: None,
            max_hit: None,
            repeat: None,
            repeat_delay: None,
            pre_wait_freezes_ms: None,
            pre_wait_freezes_extra: Map::new(),
            post_wait_freezes_ms: None,
            post_wait_freezes_extra: Map::new(),
            next: Vec::new(),
            explicit_empty_next: false,
            on_error: Vec::new(),
            extra: Map::new(),
        },
        StepPreset::OcrClick => NodeDraft {
            name: name.to_owned(),
            doc: format!("步骤 {step_num}：识别文字并点击"),
            enabled: true,
            explicit_enabled: false,
            inverse: false,
            recognition: RecognitionDraft::Ocr {
                expected: vec!["确认".to_owned()],
                threshold: Some(0.30),
                roi: None,
                only_rec: false,
                condition: String::new(),
                color_filter: String::new(),
                replace: Vec::new(),
                model: String::new(),
                engine: String::new(),
                extra: Map::new(),
            },
            action: ActionDraft::Click {
                target: TargetDraft::SelfMatch,
                target_offset: None,
                target_method: None,
                extra: Map::new(),
            },
            pre_delay: None,
            post_delay: Some(500),
            timeout: Some(20000),
            rate_limit: None,
            max_hit: None,
            repeat: None,
            repeat_delay: None,
            pre_wait_freezes_ms: None,
            pre_wait_freezes_extra: Map::new(),
            post_wait_freezes_ms: None,
            post_wait_freezes_extra: Map::new(),
            next: Vec::new(),
            explicit_empty_next: false,
            on_error: Vec::new(),
            extra: Map::new(),
        },
        StepPreset::WaitDelay => NodeDraft {
            name: name.to_owned(),
            doc: format!("步骤 {step_num}：等待缓冲 / 分支入口"),
            enabled: true,
            explicit_enabled: false,
            inverse: false,
            recognition: RecognitionDraft::DirectHit {
                roi: None,
                extra: Map::new(),
            },
            action: ActionDraft::DoNothing,
            pre_delay: None,
            post_delay: Some(800),
            timeout: None,
            rate_limit: None,
            max_hit: None,
            repeat: None,
            repeat_delay: None,
            pre_wait_freezes_ms: None,
            pre_wait_freezes_extra: Map::new(),
            post_wait_freezes_ms: None,
            post_wait_freezes_extra: Map::new(),
            next: Vec::new(),
            explicit_empty_next: false,
            on_error: Vec::new(),
            extra: Map::new(),
        },
        StepPreset::PressKey => NodeDraft {
            name: name.to_owned(),
            doc: format!("步骤 {step_num}：发送按键 Esc"),
            enabled: true,
            explicit_enabled: false,
            inverse: false,
            recognition: RecognitionDraft::DirectHit {
                roi: None,
                extra: Map::new(),
            },
            action: ActionDraft::ClickKey {
                keys: vec![27],
                extra: Map::new(),
            },
            pre_delay: None,
            post_delay: Some(400),
            timeout: None,
            rate_limit: None,
            max_hit: None,
            repeat: None,
            repeat_delay: None,
            pre_wait_freezes_ms: None,
            pre_wait_freezes_extra: Map::new(),
            post_wait_freezes_ms: None,
            post_wait_freezes_extra: Map::new(),
            next: Vec::new(),
            explicit_empty_next: false,
            on_error: Vec::new(),
            extra: Map::new(),
        },
        StepPreset::StopTask => NodeDraft {
            name: name.to_owned(),
            doc: format!("步骤 {step_num}：安全停止当前任务"),
            enabled: true,
            explicit_enabled: false,
            inverse: false,
            recognition: RecognitionDraft::DirectHit {
                roi: None,
                extra: Map::new(),
            },
            action: ActionDraft::StopTask,
            pre_delay: None,
            post_delay: None,
            timeout: None,
            rate_limit: None,
            max_hit: None,
            repeat: None,
            repeat_delay: None,
            pre_wait_freezes_ms: None,
            pre_wait_freezes_extra: Map::new(),
            post_wait_freezes_ms: None,
            post_wait_freezes_extra: Map::new(),
            next: Vec::new(),
            explicit_empty_next: false,
            on_error: Vec::new(),
            extra: Map::new(),
        },
    }
}

fn build_preset_nodes(
    prefix: &str,
    label: &str,
    img_dir: &str,
    preset: FlowTemplateKind,
    exists: impl Fn(&str) -> bool,
) -> Vec<NodeDraft> {
    let pick_name = |suffix: &str| -> String {
        let base = format!("{prefix}_{suffix}");
        if !exists(&base) {
            return base;
        }
        for i in 2..1000 {
            let cand = format!("{base}_{i}");
            if !exists(&cand) {
                return cand;
            }
        }
        base
    };

    match preset {
        FlowTemplateKind::Blank => {
            let mut n1 = make_preset_step(
                &pick_name("Step1"),
                1,
                &format!("{img_dir}/step_1.png"),
                StepPreset::TemplateClick,
            );
            n1.doc = format!("{label}：步骤 1（点击目标按钮）");
            vec![n1]
        }
        FlowTemplateKind::SequentialClick => {
            let n1_name = pick_name("Step1");
            let n2_name = pick_name("Step2");
            let n3_name = pick_name("Step3");

            let mut n1 = make_preset_step(
                &n1_name,
                1,
                &format!("{img_dir}/step_1.png"),
                StepPreset::TemplateClick,
            );
            n1.doc = format!("{label}：步骤 1（打开界面）");
            n1.next = vec![NextTarget::plain(n2_name.clone())];

            let mut n2 = make_preset_step(
                &n2_name,
                2,
                &format!("{img_dir}/step_2.png"),
                StepPreset::TemplateClick,
            );
            n2.doc = format!("{label}：步骤 2（执行操作）");
            n2.next = vec![NextTarget::plain(n3_name.clone())];

            let mut n3 = make_preset_step(
                &n3_name,
                3,
                &format!("{img_dir}/step_3.png"),
                StepPreset::TemplateClick,
            );
            n3.doc = format!("{label}：步骤 3（确认关闭）");

            vec![n1, n2, n3]
        }
        FlowTemplateKind::FarmingLoop => {
            let entry_name = pick_name("Entry");
            let start_name = pick_name("Start");
            let no_stamina_name = pick_name("NoStamina");
            let settle_name = pick_name("Settlement");
            let again_name = pick_name("Again");

            let mut entry = make_preset_step(&entry_name, 1, "", StepPreset::WaitDelay);
            entry.doc = format!("{label}：入口检查（自动识别当前处于准备/结算界面）");
            entry.post_delay = None;
            entry.next = vec![
                NextTarget::plain(start_name.clone()),
                NextTarget::plain(again_name.clone()),
                NextTarget::plain(settle_name.clone()),
            ];

            let mut start = make_preset_step(
                &start_name,
                2,
                &format!("{img_dir}/start.png"),
                StepPreset::TemplateClick,
            );
            start.doc = "开始挑战按钮".to_owned();
            start.next = vec![
                NextTarget::plain(no_stamina_name.clone()),
                NextTarget::plain(settle_name.clone()),
            ];

            let mut no_stamina = make_preset_step(
                &no_stamina_name,
                3,
                &format!("{img_dir}/no_stamina.png"),
                StepPreset::TemplateClick,
            );
            no_stamina.doc = "体力不足弹窗 → 自动停止".to_owned();
            no_stamina.action = ActionDraft::StopTask;
            no_stamina.post_delay = None;

            let mut settle = make_preset_step(
                &settle_name,
                4,
                &format!("{img_dir}/settlement.png"),
                StepPreset::TemplateClick,
            );
            settle.doc = "结算画面点击继续".to_owned();
            settle.post_delay = Some(800);
            settle.post_wait_freezes_ms = Some(600);
            settle.next = vec![
                NextTarget::plain(again_name.clone()),
                NextTarget::plain(start_name.clone()),
            ];

            let mut again = make_preset_step(
                &again_name,
                5,
                &format!("{img_dir}/again.png"),
                StepPreset::TemplateClick,
            );
            again.doc = "再次挑战按钮（完成后回到下一轮）".to_owned();
            again.next = vec![
                NextTarget::plain(no_stamina_name),
                NextTarget::plain(settle_name),
            ];

            vec![entry, start, no_stamina, settle, again]
        }
    }
}

fn rename_json_object_key(val: &mut Value, old_key: &str, new_key: &str) -> bool {
    let Some(map) = val.as_object_mut() else {
        return false;
    };
    let Some(entry) = map.remove(old_key) else {
        return false;
    };
    map.insert(new_key.to_owned(), entry);
    true
}

fn make_ascii_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut last_sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_sep = false;
        } else if !last_sep && !out.is_empty() {
            out.push('_');
            last_sep = true;
        }
    }
    let trimmed = out.trim_matches('_').to_owned();
    if trimmed.is_empty() {
        "flow".to_owned()
    } else {
        trimmed
    }
}

fn to_pascal_case(slug: &str, fallback: &str) -> String {
    let mut out = String::new();
    for part in slug.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("{fallback}_{out}").trim_end_matches('_').to_owned()
    } else {
        out
    }
}

fn sanitize_ident(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn collect_json_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_json_recursive(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            out.push(path);
        }
    }
}

fn atomic_write(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("创建目录 {} 失败：{err}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, content.as_bytes())
        .map_err(|err| format!("写入临时文件 {} 失败：{err}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("保存 {} 失败：{err}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::InterfaceManifest;

    fn copy_repo_fixture(tag: &str) -> PathBuf {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let dir =
            std::env::temp_dir().join(format!("maa5771-flow-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("resource/base/pipeline")).expect("mkdir pipeline");
        fs::create_dir_all(dir.join("resource/base/image")).expect("mkdir image");
        fs::copy(root.join("interface.json"), dir.join("interface.json")).expect("copy iface");
        fs::copy(
            root.join("resource/base/pipeline/starter.json"),
            dir.join("resource/base/pipeline/starter.json"),
        )
        .expect("copy starter");
        dir
    }

    #[test]
    fn loads_repo_workspace_and_roundtrips_losslessly() {
        let dir = copy_repo_fixture("roundtrip");
        let iface_path = dir.join("interface.json");
        let pipe_dir = dir.join("resource/base/pipeline");

        let mut ws = FlowWorkspace::load(&iface_path, &pipe_dir).expect("load workspace");
        assert!(ws.load_warnings.is_empty(), "{:?}", ws.load_warnings);
        assert_eq!(ws.tasks.len(), 3);
        assert!(ws.node("M5771_Event_Settlement").is_some());

        // Force-save both interface.json and starter.json and confirm schema/manifest compatibility.
        ws.interface_dirty = true;
        ws.files.get_mut("starter.json").unwrap().dirty = true;
        let report = ws.save(&iface_path, &pipe_dir).expect("save workspace");
        assert!(report.saved_interface);
        assert_eq!(report.saved_files, vec!["starter.json"]);

        let manifest = InterfaceManifest::load(&iface_path).expect("re-parse manifest");
        assert_eq!(manifest.task.len(), 3);
        assert!(manifest.option.contains_key("start_timeout_ms"));

        let reloaded = FlowWorkspace::load(&iface_path, &pipe_dir).expect("reload");
        let settle = reloaded.node("M5771_Event_Settlement").expect("settle");
        assert_eq!(settle.post_wait_freezes_ms, Some(600));
        assert_eq!(settle.next.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_tasks_reorders_linear_steps_and_renames_references() {
        let dir = copy_repo_fixture("edit");
        let iface_path = dir.join("interface.json");
        let pipe_dir = dir.join("resource/base/pipeline");

        let mut ws = FlowWorkspace::load(&iface_path, &pipe_dir).expect("load");
        let idx = ws
            .create_task(
                "日常签到",
                "每日签到并领取奖励",
                "custom",
                FlowTemplateKind::SequentialClick,
            )
            .expect("create task");
        assert!(ws.groups.iter().any(|g| g.name == "custom"));

        let steps = ws.task_reachable_nodes(idx);
        assert_eq!(steps.len(), 3);
        assert_eq!(ws.tasks[idx].entry, steps[0]);

        // Move step 2 up to become step 1 (entry).
        let outcome = ws.move_step_in_task(idx, &steps[1], true);
        assert_eq!(outcome, ReorderOutcome::SwappedChain);
        let reordered = ws.task_reachable_nodes(idx);
        assert_eq!(
            reordered,
            vec![steps[1].clone(), steps[0].clone(), steps[2].clone()]
        );
        assert_eq!(ws.tasks[idx].entry, steps[1]);

        // Rename the new entry node and verify task entry + incoming refs update.
        ws.rename_node(&steps[1], "M5771_SignIn_First")
            .expect("rename");
        assert_eq!(ws.tasks[idx].entry, "M5771_SignIn_First");

        // Apply cropped template back into node.
        assert!(ws.apply_cropped_template(
            "M5771_SignIn_First",
            "custom/signin.png",
            Some([10, 20, 100, 40]),
            0.85,
        ));
        let updated = ws.node("M5771_SignIn_First").unwrap();
        match &updated.recognition {
            RecognitionDraft::TemplateMatch {
                templates,
                threshold,
                roi,
                ..
            } => {
                assert_eq!(templates, &vec!["custom/signin.png".to_owned()]);
                assert!((*threshold - 0.85).abs() < 1e-6);
                assert_eq!(*roi, Some([10, 20, 100, 40]));
            }
            other => panic!("unexpected recognition: {other:?}"),
        }

        // Duplicate task creates isolated node names and deleting it cleans exclusive nodes.
        let copy_idx = ws.duplicate_task(idx).expect("duplicate");
        let copy_entry = ws.tasks[copy_idx].entry.clone();
        assert_ne!(copy_entry, "M5771_SignIn_First");
        ws.delete_task(copy_idx, true).expect("delete copy");
        assert!(ws.node(&copy_entry).is_none());
        assert!(ws.node("M5771_SignIn_First").is_some());

        let report = ws.save(&iface_path, &pipe_dir).expect("save");
        assert!(report.saved_interface);
        assert!(!report.saved_files.is_empty());

        let manifest = InterfaceManifest::load(&iface_path).expect("reload manifest");
        assert!(manifest.find_task(&ws.tasks[idx].name).is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preserves_advanced_node_fields_and_parses_v1_syntax() {
        let raw = json!({
            "doc": "高阶复合节点",
            "recognition": {
                "type": "And",
                "param": { "all_of": ["A", "B"] }
            },
            "action": {
                "type": "Custom",
                "param": { "custom_action": "MyAction" }
            },
            "focus": { "Node.Recognition.Succeeded": "hit!" },
            "next": ["[JumpBack]LoopA", { "name": "LoopB", "jump_back": true }]
        });
        let draft = NodeDraft::from_value("AdvNode".into(), &raw).expect("parse adv");
        assert_eq!(draft.recognition.kind_id(), "And");
        assert_eq!(draft.action.kind_id(), "Custom");
        let out = draft.to_value();
        assert_eq!(out["focus"]["Node.Recognition.Succeeded"], "hit!");
        assert_eq!(out["recognition"]["type"], "And");
        assert_eq!(out["action"]["type"], "Custom");
        assert_eq!(out["next"][1]["name"], "LoopB");

        // Also test v1 flat syntax normalization.
        let v1 = json!({
            "recognition": "TemplateMatch",
            "template": "btn/ok.png",
            "threshold": 0.77,
            "action": "Click",
            "target": [120, 240]
        });
        let v1_draft = NodeDraft::from_value("LegacyV1".into(), &v1).expect("parse v1");
        let v2_out = v1_draft.to_value();
        assert_eq!(v2_out["recognition"]["type"], "TemplateMatch");
        assert_eq!(v2_out["recognition"]["param"]["template"], "btn/ok.png");
        assert_eq!(v2_out["action"]["type"], "Click");
        assert_eq!(v2_out["action"]["param"]["target"], json!([120, 240]));
    }

    #[test]
    fn all_presets_and_step_kinds_save_and_reload_cleanly() {
        let dir = std::env::temp_dir().join(format!("maa5771_flow_presets_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let pipe_dir = dir.join("resource/base/pipeline");
        fs::create_dir_all(&pipe_dir).expect("mkdir");
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let iface_path = dir.join("interface.json");
        fs::copy(root.join("interface.json"), &iface_path).expect("copy iface");
        fs::copy(
            root.join("resource/base/pipeline/starter.json"),
            pipe_dir.join("starter.json"),
        )
        .expect("copy starter");

        let mut ws = FlowWorkspace::load(&iface_path, &pipe_dir).expect("load");
        for (i, preset) in FlowTemplateKind::ALL.into_iter().enumerate() {
            let idx = ws
                .create_task(
                    &format!("预设测试{i}"),
                    "自动生成的预设验证流程",
                    "custom",
                    preset,
                )
                .expect("create preset task");
            let mut anchor = ws.task_reachable_nodes(idx).last().cloned();
            if i == 0 {
                for step_preset in [
                    StepPreset::TemplateClick,
                    StepPreset::OcrClick,
                    StepPreset::WaitDelay,
                    StepPreset::PressKey,
                    StepPreset::StopTask,
                ] {
                    let added = ws
                        .add_step_to_task(idx, step_preset, anchor.as_deref(), true)
                        .expect("add step preset");
                    anchor = Some(added);
                }
            }
        }
        ws.save(&iface_path, &pipe_dir).expect("save presets");
        let manifest = InterfaceManifest::load(&iface_path).expect("manifest loads");
        assert_eq!(manifest.task.len(), 6);

        // If MAA_DUMP_PRESET_DIR is set, mirror generated files for external jsonschema audit.
        if let Ok(dump) = std::env::var("MAA_DUMP_PRESET_DIR") {
            let dump_dir = PathBuf::from(dump);
            let dump_pipe = dump_dir.join("resource/base/pipeline");
            let _ = fs::remove_dir_all(&dump_dir);
            fs::create_dir_all(&dump_pipe).expect("mkdir dump");
            fs::copy(&iface_path, dump_dir.join("interface.json")).expect("copy dump iface");
            for entry in fs::read_dir(&pipe_dir).expect("readdir") {
                let p = entry.expect("entry").path();
                if p.is_file() {
                    fs::copy(&p, dump_pipe.join(p.file_name().unwrap())).expect("copy dump pipe");
                }
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    fn test_workspace(nodes: Vec<NodeDraft>) -> FlowWorkspace {
        let mut file = PipelineFileDraft {
            rel_path: "test.json".to_owned(),
            node_order: Vec::new(),
            nodes: BTreeMap::new(),
            top_meta: Map::new(),
            dirty: false,
        };
        let mut node_file = BTreeMap::new();
        for node in nodes {
            node_file.insert(node.name.clone(), file.rel_path.clone());
            file.node_order.push(node.name.clone());
            file.nodes.insert(node.name.clone(), node);
        }
        let mut ws = FlowWorkspace::default();
        if let Some(first) = file.node_order.first() {
            ws.tasks.push(TaskEntry {
                name: "Test".to_owned(),
                label: "Test".to_owned(),
                description: String::new(),
                entry: first.clone(),
                default_check: true,
                group: Vec::new(),
                extra: Map::new(),
            });
        }
        ws.files.insert(file.rel_path.clone(), file);
        ws.node_file = node_file;
        ws
    }

    fn temp_dir(tag: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("maa5771-flow-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir temp");
        dir
    }

    fn test_ocr(
        only_rec: bool,
        model: &str,
        engine: &str,
        color_filter: &str,
        condition: &str,
    ) -> RecognitionDraft {
        RecognitionDraft::Ocr {
            expected: vec!["确认".to_owned()],
            threshold: Some(0.3),
            roi: None,
            only_rec,
            condition: condition.to_owned(),
            color_filter: color_filter.to_owned(),
            replace: Vec::new(),
            model: model.to_owned(),
            engine: engine.to_owned(),
            extra: Map::new(),
        }
    }

    fn option_draft(name: &str, kind: OptionKindDraft) -> OptionDraft {
        let cases = if kind == OptionKindDraft::Input {
            Vec::new()
        } else {
            vec![
                OptionCaseDraft {
                    name: "Yes".to_owned(),
                    label: "是".to_owned(),
                    description: "启用".to_owned(),
                    pipeline_override_json: r#"{"Node":{"enabled":true}}"#.to_owned(),
                    extra: Map::new(),
                },
                OptionCaseDraft {
                    name: "No".to_owned(),
                    label: "否".to_owned(),
                    description: "关闭".to_owned(),
                    pipeline_override_json: r#"{"Node":{"enabled":false}}"#.to_owned(),
                    extra: Map::new(),
                },
            ]
        };
        let inputs = if kind == OptionKindDraft::Input {
            vec![OptionInputDraft {
                name: "count".to_owned(),
                label: "次数".to_owned(),
                description: "执行次数".to_owned(),
                default: "3".to_owned(),
                pipeline_type: "int".to_owned(),
                verify: r"^[0-9]+$".to_owned(),
                pattern_msg: "请输入数字".to_owned(),
                extra: Map::new(),
            }]
        } else {
            Vec::new()
        };
        OptionDraft {
            name: name.to_owned(),
            kind,
            label: format!("选项{name}"),
            description: "测试选项".to_owned(),
            default_case: if matches!(kind, OptionKindDraft::Checkbox | OptionKindDraft::Input) {
                String::new()
            } else {
                "Yes".to_owned()
            },
            default_cases: if kind == OptionKindDraft::Checkbox {
                vec!["Yes".to_owned(), "No".to_owned()]
            } else {
                Vec::new()
            },
            cases,
            inputs,
            pipeline_override_json: if kind == OptionKindDraft::Input {
                r#"{"Node":{"timeout":1000}}"#.to_owned()
            } else {
                "{}".to_owned()
            },
            extra: Map::new(),
        }
    }

    #[test]
    fn generates_schema_valid_v6_pipeline_and_all_option_kinds() {
        let dir = temp_dir("schema-v6");
        let iface_path = dir.join("interface.json");
        let pipe_dir = dir.join("pipeline");
        fs::create_dir_all(&pipe_dir).unwrap();
        fs::write(
            &iface_path,
            r#"{"interface_version":2.0,"name":"SchemaTest","controller":[],"resource":[],"task":[{"name":"Test","entry":"Ocr"}]}"#,
        )
        .unwrap();
        let nodes = [
            NodeDraft::from_value(
                "Ocr".to_owned(),
                &json!({
                    "recognition": {"type":"OCR","param":{
                        "expected":"([0-9]+)","condition":"$1 >= 10",
                        "replace":[["一","1"]],"model":"custom",
                        "color_filter":"Mask","only_rec":true
                    }},
                    "action": {"type":"Click","param":{"target_method":"Center"}},
                    "max_hit":10,"repeat":2,"repeat_delay":20,
                    "pre_wait_freezes":{"time":100,"threshold":0.5},
                    "next":["Mask"]
                }),
            )
            .unwrap(),
            NodeDraft::from_value(
                "Mask".to_owned(),
                &json!({
                    "recognition": {"type":"ColorMatch","param":{"method":4,"lower":[0,0,0],"upper":[255,255,255],"count":1}},
                    "action": "DoNothing",
                    "next":["And"]
                }),
            )
            .unwrap(),
            NodeDraft::from_value(
                "And".to_owned(),
                &json!({
                    "recognition": {"type":"And","param":{"box_index":0,"all_of":[
                        "Mask", {"type":"Or","param":{"any_of":[
                            {"type":"TemplateMatch","param":{"template":"a.png"}},
                            {"type":"OCR","param":{"expected":"ok"}}
                        ]}}
                    ]}},
                    "action": "DoNothing",
                    "next":["Start"]
                }),
            )
            .unwrap(),
            NodeDraft::from_value(
                "Start".to_owned(),
                &json!({"recognition":"DirectHit","action":{"type":"StartApp","param":{"package":"com.example.app"}},"next":["Stop"]}),
            )
            .unwrap(),
            NodeDraft::from_value(
                "Stop".to_owned(),
                &json!({"recognition":"DirectHit","action":{"type":"StopApp","param":{"package":"com.example.app"}},"next":["Scroll"]}),
            )
            .unwrap(),
            NodeDraft::from_value(
                "Scroll".to_owned(),
                &json!({"recognition":"DirectHit","action":{"type":"Scroll","param":{"dx":-120,"dy":120,"target":[0,0,720,1280],"target_method":"Uniform"}},"next":["MultiSwipe"]}),
            )
            .unwrap(),
            NodeDraft::from_value(
                "MultiSwipe".to_owned(),
                &json!({"recognition":"DirectHit","action":{"type":"MultiSwipe","param":{"swipes":[]}},"next":["Bind"]}),
            )
            .unwrap(),
            NodeDraft::from_value(
                "Bind".to_owned(),
                &json!({"recognition":"DirectHit","action":{"type":"BindTarget","param":{"win32":{"method":"Desktop"},"bind_timeout":20000}}}),
            )
            .unwrap(),
        ];
        let loaded = FlowWorkspace::load(&iface_path, &pipe_dir).unwrap();
        let mut ws = test_workspace(nodes.to_vec());
        ws.interface_doc = loaded.interface_doc;
        ws.files.get_mut("test.json").unwrap().dirty = true;
        for kind in OptionKindDraft::ALL {
            ws.upsert_option_draft(&option_draft(kind.as_str(), kind))
                .unwrap();
            assert!(ws.set_task_option_attached(0, kind.as_str(), true));
            ws.set_global_option_attached(kind.as_str(), true);
        }
        ws.save(&iface_path, &pipe_dir).unwrap();
        if let Ok(dump) = std::env::var("MAA_DUMP_V6_DIR") {
            let dump_dir = PathBuf::from(dump);
            let dump_pipe = dump_dir.join("pipeline");
            let _ = fs::remove_dir_all(&dump_dir);
            fs::create_dir_all(&dump_pipe).unwrap();
            fs::copy(&iface_path, dump_dir.join("interface.json")).unwrap();
            fs::copy(pipe_dir.join("test.json"), dump_pipe.join("test.json")).unwrap();
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn flow_history_discrete_coalesced_redo_and_cap() {
        let base = test_workspace(vec![make_preset_step(
            "A",
            1,
            "a.png",
            StepPreset::WaitDelay,
        )]);
        let mut history = FlowHistory::new();
        let mut current = base.clone();
        history.record_discrete(&current);
        current.tasks[0].label = "one".to_owned();
        history.record_coalesced("label", &current);
        current.tasks[0].label = "two".to_owned();
        history.record_coalesced("label", &current);
        assert_eq!(history.undo_len(), 2);
        current = history.undo(&current).expect("undo coalesced");
        assert_eq!(current.tasks[0].label, "one");
        assert!(history.can_redo());
        history.break_coalesce();
        history.record_coalesced("label", &current);
        current.tasks[0].label = "three".to_owned();
        assert!(!history.can_redo());
        current = history.undo(&current).expect("undo discrete");
        assert_eq!(current.tasks[0].label, "one");
        current = history.undo(&current).expect("undo first");
        assert_eq!(current.tasks[0].label, "Test");
        assert!(!history.can_undo());
        current = history.redo(&current).expect("redo");
        assert_eq!(current.tasks[0].label, "one");
        history.clear();
        assert!(!history.can_undo() && !history.can_redo());

        for i in 0..55 {
            history.record_discrete(&base);
            current.tasks[0].label = format!("edit{i}");
        }
        assert_eq!(history.undo_len(), MAX_UNDO_STEPS);
    }

    #[test]
    fn v6_fields_roundtrip_and_rename_propagate() {
        let raw = json!({
            "max_hit": 7,
            "repeat": 3,
            "repeat_delay": 40,
            "pre_wait_freezes": {"time": 120, "threshold": 0.5, "rate": 2},
            "post_wait_freezes": {"time": 240, "threshold": 0.6},
            "recognition": {"type": "And", "param": {
                "box_index": 1,
                "all_of": ["Old", {"type": "Or", "param": {"any_of": [
                    {"type": "OCR", "param": {"color_filter": "Old", "future": 1}},
                    {"type": "TemplateMatch", "param": {"template": "inline.png"}}
                ]}}]
            }},
            "action": {"type": "Click", "param": {
                "target": "Old", "target_method": "Center", "future_action": 2
            }}
        });
        let mut node = NodeDraft::from_value("N".to_owned(), &raw).expect("parse v6");
        assert_eq!(node.to_value(), raw);
        assert_eq!(node.referenced_templates(), vec!["inline.png"]);
        assert_eq!(node.max_hit, Some(7));
        assert_eq!(node.pre_wait_freezes_ms, Some(120));
        assert_eq!(node.pre_wait_freezes_extra["threshold"], 0.5);
        assert_eq!(node.recognition_type_and_param().0, "And");
        assert_eq!(node.action_type_and_param().0, "Click");

        node.recognition.rewrite_node_ref("Old", "New");
        node.action.rewrite_node_ref("Old", "New");
        let out = node.to_value();
        assert_eq!(out["recognition"]["param"]["all_of"][0], "New");
        assert_eq!(
            out["recognition"]["param"]["all_of"][1]["param"]["any_of"][0]["param"]["color_filter"],
            "New"
        );
        assert_eq!(out["action"]["param"]["target"], "New");
        let mut v1_inline = json!({
            "recognition": "And",
            "all_of": ["Old", {"recognition": "OCR", "color_filter": "Old"}]
        });
        rewrite_inline_recognition(&mut v1_inline, "Old", "New");
        assert_eq!(v1_inline["all_of"][0], "New");
        assert_eq!(v1_inline["all_of"][1]["color_filter"], "New");

        let ocr = json!({"type": "OCR", "param": {
            "condition": "$2 >= 50", "color_filter": "Mask",
            "replace": [["a", "b"], ["c", "d"]], "model": "custom",
            "engine": "WeChatOCR", "unknown": 9
        }});
        let parsed = NodeDraft::from_value(
            "O".into(),
            &json!({"recognition": ocr, "action": "DoNothing"}),
        )
        .unwrap();
        assert_eq!(parsed.to_value()["recognition"], ocr);
        assert_eq!(parsed.referenced_templates(), Vec::<String>::new());
        let single = NodeDraft::from_value(
            "O".into(),
            &json!({"recognition": {"type": "OCR", "param": {"replace": ["a", "b"]}}}),
        )
        .unwrap();
        assert_eq!(
            single.to_value()["recognition"]["param"]["replace"],
            json!([["a", "b"]])
        );
        let empty = NodeDraft::from_value("O".into(), &json!({"recognition": {"type": "OCR", "param": {"condition": " ", "color_filter": "", "model": "", "engine": "Default"}}})).unwrap();
        assert!(empty.to_value()["recognition"].get("param").is_none());

        for action in [
            json!({"type": "StartApp", "param": {"package": "pkg", "extra": 1}}),
            json!({"type": "StopApp", "param": {"package": "pkg"}}),
            json!({"type": "Scroll", "param": {"dx": -120, "dy": 240, "target": "Old", "target_offset": [1,2,3,4], "target_method": "Uniform"}}),
            json!({"type": "MultiSwipe", "param": {"swipes": [{"begin": [1,2], "end": [3,4]}]}}),
            json!({"type": "BindTarget", "param": {"win32": {"method": "Desktop"}, "bind_timeout": 20000}}),
        ] {
            let n = NodeDraft::from_value(
                "A".into(),
                &json!({"recognition": "DirectHit", "action": action}),
            )
            .unwrap();
            assert_eq!(n.to_value()["action"], action);
        }
    }

    #[test]
    fn cropper_helpers_and_test_payloads() {
        let mut ws = test_workspace(vec![make_preset_step(
            "A",
            1,
            "a.png",
            StepPreset::TemplateClick,
        )]);
        assert!(ws.apply_cropped_template_with_mask(
            "A",
            "new.png",
            Some([1, 2, 3, 4]),
            0.9,
            Some(true)
        ));
        assert!(ws.apply_cropped_template_with_mask("A", "new.png", None, 0.9, None));
        assert_eq!(
            ws.node("A").unwrap().recognition.to_value()["param"]["green_mask"],
            true
        );
        assert!(ws.apply_cropped_template_with_mask("A", "new.png", None, 0.9, Some(false)));
        assert!(
            ws.node("A").unwrap().recognition.to_value()["param"]
                .get("green_mask")
                .is_none()
        );
        assert!(ws.apply_color_match("A", 6, vec![10], vec![200], 4, Some([0, 0, 10, 10]), true));
        let (kind, param) = ws.node("A").unwrap().recognition_type_and_param();
        assert_eq!(kind, "ColorMatch");
        assert_eq!(
            serde_json::from_str::<Value>(&param).unwrap(),
            json!({"method":6,"lower":[10],"upper":[200],"count":4,"roi":[0,0,10,10],"connected":true})
        );
        assert!(!ws.apply_color_match("missing", 4, vec![], vec![], 1, None, false));
    }

    #[test]
    fn option_crud_attach_detach_and_save_reload() {
        let dir = temp_dir("options");
        let iface_path = dir.join("interface.json");
        let pipe_dir = dir.join("pipeline");
        fs::create_dir_all(&pipe_dir).unwrap();
        fs::write(&iface_path, r#"{"task":[{"name":"Test","entry":"A"}]}"#).unwrap();
        fs::write(
            pipe_dir.join("test.json"),
            r#"{"A":{"recognition":"DirectHit","action":"DoNothing"}}"#,
        )
        .unwrap();
        let mut ws = FlowWorkspace::load(&iface_path, &pipe_dir).unwrap();
        for kind in OptionKindDraft::ALL {
            let name = kind.as_str();
            let draft = option_draft(name, kind);
            ws.upsert_option_draft(&draft).unwrap();
            assert_eq!(ws.get_option_draft(name).unwrap(), Some(draft));
            assert!(ws.set_task_option_attached(0, name, true));
            ws.set_global_option_attached(name, true);
        }
        assert_eq!(
            ws.list_option_names(),
            vec!["checkbox", "input", "select", "switch"]
        );
        assert_eq!(ws.task_options(0).len(), 4);
        assert_eq!(ws.global_options().len(), 4);
        assert!(!ws.set_task_option_attached(0, "missing", true));
        assert!(ws.set_task_option_attached(0, "select", false));
        ws.set_global_option_attached("select", false);
        assert!(!ws.task_options(0).contains(&"select".to_owned()));
        ws.save(&iface_path, &pipe_dir).unwrap();
        let mut reloaded = FlowWorkspace::load(&iface_path, &pipe_dir).unwrap();
        assert_eq!(reloaded.task_options(0).len(), 3);
        assert_eq!(reloaded.global_options().len(), 3);
        assert_eq!(
            reloaded
                .get_option_draft("checkbox")
                .unwrap()
                .unwrap()
                .default_cases,
            vec!["Yes", "No"]
        );
        assert!(reloaded.delete_option("checkbox"));
        assert!(!reloaded.delete_option("checkbox"));
        assert!(!reloaded.task_options(0).contains(&"checkbox".to_owned()));
        assert!(!reloaded.global_options().contains(&"checkbox".to_owned()));
        reloaded.save(&iface_path, &pipe_dir).unwrap();
        let value: Value = serde_json::from_str(&fs::read_to_string(&iface_path).unwrap()).unwrap();
        assert!(value["option"].get("checkbox").is_none());
        assert_eq!(value["global_option"], json!(["input", "switch"]));

        let mut invalid = option_draft("bad", OptionKindDraft::Input);
        invalid.name = "bad name".to_owned();
        assert!(ws.upsert_option_draft(&invalid).is_err());
        invalid = option_draft("bad", OptionKindDraft::Input);
        invalid.inputs[0].verify = "[".to_owned();
        assert!(ws.upsert_option_draft(&invalid).is_err());
        invalid = option_draft("bad", OptionKindDraft::Input);
        invalid.pipeline_override_json = "[]".to_owned();
        assert!(ws.upsert_option_draft(&invalid).is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ocr_model_diagnostics_distinguish_states() {
        let mut node = make_preset_step("A", 1, "a.png", StepPreset::OcrClick);
        let ws = test_workspace(vec![node.clone()]);
        let bundle = temp_dir("ocr-missing");
        let diagnostics = ws.validate_task(0, &bundle, &bundle);
        assert!(diagnostics.iter().any(|d| d.message.contains("MissingDir")));
        let ocr = bundle.join("model/ocr");
        fs::create_dir_all(&ocr).unwrap();
        assert!(
            ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("EmptyDir"))
        );
        for file in ["rec.onnx", "keys.txt"] {
            fs::write(ocr.join(file), "test").unwrap();
        }
        assert!(
            ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("MissingFiles") && d.message.contains("det.onnx"))
        );
        node.recognition = test_ocr(true, "", "", "", "");
        let ws = test_workspace(vec![node.clone()]);
        assert!(
            !ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("MissingFiles"))
        );
        node.recognition = test_ocr(false, "custom", "", "", "");
        let ws = test_workspace(vec![node]);
        assert!(
            ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("model/ocr/custom"))
        );
        fs::create_dir_all(ocr.join("custom")).unwrap();
        for file in ["det.onnx", "rec.onnx", "keys.txt"] {
            fs::write(ocr.join("custom").join(file), "test").unwrap();
        }
        assert!(
            !ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("Missing"))
        );
        let _ = fs::remove_dir_all(bundle);
    }

    #[test]
    fn ocr_wechat_inline_and_v6_diagnostics() {
        let mut node = make_preset_step("A", 1, "a.png", StepPreset::OcrClick);
        node.recognition = test_ocr(false, "", "WeChatOCR", "", "");
        let ws = test_workspace(vec![node]);
        let bundle = temp_dir("wechat");
        assert!(
            !ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("OCR"))
        );
        let _ = fs::remove_dir_all(bundle);

        let mut node = make_preset_step("A", 1, "a.png", StepPreset::OcrClick);
        node.recognition = RecognitionDraft::And {
            all_of: vec![
                json!({"type": "OCR", "param": {"model": "inline"}}),
                json!("Missing"),
            ],
            box_index: None,
            extra: Map::new(),
        };
        let ws = test_workspace(vec![node]);
        let bundle = temp_dir("inline");
        let diagnostics = ws.validate_task(0, &bundle, &bundle);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("model/ocr/inline"))
        );
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("不存在") && d.message.contains("Missing"))
        );
        let _ = fs::remove_dir_all(&bundle);

        let mut empty_and = make_preset_step("A", 1, "a.png", StepPreset::WaitDelay);
        empty_and.recognition = RecognitionDraft::And {
            all_of: Vec::new(),
            box_index: None,
            extra: Map::new(),
        };
        let empty_ws = test_workspace(vec![empty_and]);
        assert!(
            empty_ws
                .validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("And.all_of"))
        );

        let mut node = make_preset_step("A", 1, "a.png", StepPreset::OcrClick);
        node.recognition = test_ocr(false, "../escape", "", "NoColor", "$1 => 2");
        let ws = test_workspace(vec![node]);
        let bundle = temp_dir("bad-fields");
        let diagnostics = ws.validate_task(0, &bundle, &bundle);
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("color_filter") && d.message.contains("不存在"))
        );
        assert!(diagnostics.iter().any(|d| d.message.contains("condition")));
        assert!(
            diagnostics
                .iter()
                .any(|d| d.message.contains("合法相对子目录"))
        );
        let _ = fs::remove_dir_all(bundle);

        let mut mask = make_preset_step("Mask", 1, "mask.png", StepPreset::TemplateClick);
        mask.recognition = RecognitionDraft::ColorMatch {
            method: 4,
            lower: vec![0, 0, 0],
            upper: vec![255, 255, 255],
            count: 1,
            roi: None,
            connected: false,
            extra: Map::new(),
        };
        let mut node = make_preset_step("A", 1, "a.png", StepPreset::OcrClick);
        node.recognition = test_ocr(false, "../escape", "", "Mask", "$0 >= -1.5");
        node.next = vec![NextTarget::plain("Mask")];
        let ws = test_workspace(vec![node.clone(), mask.clone()]);
        let bundle = temp_dir("good-fields");
        assert!(
            !ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("color_filter") || d.message.contains("condition"))
        );
        node.recognition = test_ocr(false, "../escape", "", "A", "$0 == 1");
        let ws = test_workspace(vec![node, mask]);
        assert!(
            ws.validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("不是 ColorMatch"))
        );
        let mut empty_or = make_preset_step("A", 1, "a.png", StepPreset::WaitDelay);
        empty_or.recognition = RecognitionDraft::Or {
            any_of: Vec::new(),
            extra: Map::new(),
        };
        let empty_ws = test_workspace(vec![empty_or]);
        assert!(
            empty_ws
                .validate_task(0, &bundle, &bundle)
                .iter()
                .any(|d| d.message.contains("Or.any_of"))
        );
        let _ = fs::remove_dir_all(bundle);
    }
}
