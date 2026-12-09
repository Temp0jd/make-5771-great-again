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
            Self::CustomRaw { kind, .. } => kind.as_str(),
        }
    }

    pub fn kind_label_zh(&self) -> String {
        match self {
            Self::DirectHit { .. } => "直接执行（DirectHit）".to_owned(),
            Self::TemplateMatch { .. } => "找图匹配（TemplateMatch）".to_owned(),
            Self::Ocr { .. } => "文字识别（OCR）".to_owned(),
            Self::ColorMatch { .. } => "颜色匹配（ColorMatch）".to_owned(),
            Self::CustomRaw { kind, .. } => format!("高级识别（{kind}）"),
        }
    }

    pub fn roi(&self) -> Option<[i32; 4]> {
        match self {
            Self::DirectHit { roi, .. }
            | Self::TemplateMatch { roi, .. }
            | Self::Ocr { roi, .. }
            | Self::ColorMatch { roi, .. } => *roi,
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
            Self::CustomRaw { raw, .. } => raw.clone(),
        }
    }
}

/// Supported visual action editors plus lossless raw fallback.
#[derive(Debug, Clone)]
pub enum ActionDraft {
    DoNothing,
    Click {
        target: TargetDraft,
        target_offset: Option<[i32; 4]>,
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
            Self::CustomRaw { kind, .. } => format!("高级动作（{kind}）"),
        }
    }

    pub fn switch_kind(&mut self, target_kind: &str) {
        if self.kind_id() == target_kind {
            return;
        }
        let prev_target = match self {
            Self::Click { target, .. } | Self::LongPress { target, .. } => Some(target.clone()),
            _ => None,
        };
        *self = match target_kind {
            "DoNothing" => Self::DoNothing,
            "Click" => Self::Click {
                target: prev_target.unwrap_or(TargetDraft::SelfMatch),
                target_offset: None,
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
            Self::CustomRaw { kind, .. } => format!("高级:{kind}"),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::DoNothing => build_typed_obj("DoNothing", Map::new()),
            Self::Click {
                target,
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
            Self::Click { target, .. } | Self::LongPress { target, .. } => patch(target),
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
    pub post_wait_freezes_ms: Option<u32>,
    pub post_wait_freezes_extra: Map<String, Value>,
    pub next: Vec<NextTarget>,
    pub explicit_empty_next: bool,
    pub on_error: Vec<NextTarget>,
    /// Preserved unknown/advanced node properties (`interrupt`, `focus`, `attach`, `repeat`, etc.).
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

    pub fn referenced_templates(&self) -> Vec<String> {
        match &self.recognition {
            RecognitionDraft::TemplateMatch { templates, .. } => templates
                .iter()
                .map(|s| s.trim().replace('\\', "/"))
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        }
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
        let Some(node) = self.node_mut(node_name) else {
            return false;
        };
        let norm = rel_path.trim().replace('\\', "/");
        match &mut node.recognition {
            RecognitionDraft::TemplateMatch {
                templates,
                threshold: th,
                roi: node_roi,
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
            }
            _ => {
                node.recognition = RecognitionDraft::TemplateMatch {
                    templates: vec![norm],
                    threshold: round2(threshold.clamp(0.01, 1.0)),
                    roi,
                    green_mask: false,
                    extra: Map::new(),
                };
            }
        }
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
        let mut has_ocr = false;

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
                RecognitionDraft::Ocr { .. } => {
                    has_ocr = true;
                }
                _ => {}
            }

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

        if has_ocr && !bundle_root.join("model").join("ocr").is_dir() {
            out.push(FlowDiagnostic {
                level: DiagnosticLevel::Warning,
                message: "当前流程包含 OCR 文字识别节点，但未检测到 resource/base/model/ocr/ 模型目录，运行时需先放入 PaddleOCR 模型文件。".to_owned(),
                node_name: None,
                missing_template: None,
            });
        }

        out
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
            RecognitionDraft::Ocr {
                expected,
                threshold,
                roi,
                only_rec,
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
            ActionDraft::Click {
                target,
                target_offset,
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
                extra: Map::new(),
            },
            pre_delay: None,
            post_delay: Some(500),
            timeout: Some(20000),
            rate_limit: None,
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
                extra: Map::new(),
            },
            action: ActionDraft::Click {
                target: TargetDraft::SelfMatch,
                target_offset: None,
                extra: Map::new(),
            },
            pre_delay: None,
            post_delay: Some(500),
            timeout: Some(20000),
            rate_limit: None,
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
}
