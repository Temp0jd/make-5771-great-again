//! Standard MaaFramework v6 ProjectInterface V2 (`interface.json`) loader,
//! option model, and `pipeline_override` deep-merger.
//!
//! Strictly compatible with MaaFramework `interface_version: 2` so packs edited
//! by VS Code (with `schemas/interface.schema.json`) or MaaPipelineEditor run
//! directly without any proprietary conversion.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Deserialize, Default)]
pub struct InterfaceManifest {
    pub interface_version: u32,
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub controller: Vec<ControllerSpec>,
    #[serde(default)]
    pub resource: Vec<ResourceSpec>,
    #[serde(default)]
    pub group: Vec<GroupSpec>,
    #[serde(default)]
    pub global_option: Vec<String>,
    #[serde(default)]
    pub task: Vec<TaskSpec>,
    #[serde(default)]
    pub option: BTreeMap<String, OptionDef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ControllerSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub display_short_side: Option<i32>,
    #[serde(default)]
    pub display_long_side: Option<i32>,
    #[serde(default)]
    pub display_raw: Option<bool>,
    #[serde(default)]
    pub option: Vec<String>,
    #[serde(default)]
    pub win32: Option<Win32Spec>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Win32Spec {
    #[serde(default)]
    pub class_regex: Option<String>,
    #[serde(default)]
    pub window_regex: Option<String>,
    #[serde(default)]
    pub screencap: Option<String>,
    #[serde(default)]
    pub mouse: Option<String>,
    #[serde(default)]
    pub keyboard: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResourceSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub path: Vec<String>,
    #[serde(default)]
    pub controller: Vec<String>,
    #[serde(default)]
    pub option: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_true")]
    pub default_expand: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TaskSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    pub entry: String,
    #[serde(default)]
    pub default_check: bool,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub doc: Option<String>,
    #[serde(default)]
    pub desc: Option<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub group: Vec<String>,
    #[serde(default)]
    pub resource: Vec<String>,
    #[serde(default)]
    pub controller: Vec<String>,
    #[serde(default)]
    pub option: Vec<String>,
    #[serde(default)]
    pub pipeline_override: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OptionDef {
    #[serde(rename = "type", default = "default_option_type")]
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub controller: Vec<String>,
    #[serde(default)]
    pub resource: Vec<String>,
    #[serde(default)]
    pub cases: Vec<OptionCase>,
    #[serde(default)]
    pub default_case: Option<Value>,
    #[serde(default)]
    pub min_count: Option<usize>,
    #[serde(default)]
    pub max_count: Option<usize>,
    #[serde(default)]
    pub inputs: Vec<InputItemSpec>,
    #[serde(default)]
    pub pipeline_override: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OptionCase {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub pipeline_override: Option<Value>,
    #[serde(default)]
    pub option: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InputItemSpec {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub pipeline_type: Option<String>,
    #[serde(default)]
    pub verify: Option<String>,
    #[serde(default)]
    pub pattern_msg: Option<String>,
    #[serde(default)]
    pub password: bool,
}

/// Persisted user selection for one ProjectInterface option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OptionValue {
    /// Selected case name for `select` / `switch`.
    Single(String),
    /// Selected case names for `checkbox`.
    Multi(Vec<String>),
    /// Field name -> string value for `input`.
    Inputs(BTreeMap<String, String>),
}

fn default_true() -> bool {
    true
}

fn default_option_type() -> String {
    "select".to_owned()
}

fn deserialize_string_or_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    match Option::<OneOrMany>::deserialize(deserializer)? {
        None => Ok(Vec::new()),
        Some(OneOrMany::One(s)) => Ok(vec![s]),
        Some(OneOrMany::Many(v)) => Ok(v),
    }
}

impl InterfaceManifest {
    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|err| format!("无法读取 {}: {err}", path.display()))?;
        Self::from_json_str(&raw).map_err(|err| format!("{} 解析失败: {err}", path.display()))
    }

    pub fn from_json_str(raw: &str) -> Result<Self, String> {
        let manifest: Self =
            serde_json::from_str(raw).map_err(|err| format!("JSON 语法或字段错误: {err}"))?;
        if manifest.interface_version != 2 {
            return Err(format!(
                "仅支持 ProjectInterface V2（interface_version = 2），当前为 {}",
                manifest.interface_version
            ));
        }
        Ok(manifest)
    }

    pub fn display_title(&self) -> &str {
        self.title
            .as_deref()
            .or(self.label.as_deref())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    pub fn find_controller(&self, name: &str) -> Option<&ControllerSpec> {
        self.controller.iter().find(|c| c.name == name)
    }

    pub fn find_resource(&self, name: &str) -> Option<&ResourceSpec> {
        self.resource.iter().find(|r| r.name == name)
    }

    pub fn find_task(&self, name: &str) -> Option<&TaskSpec> {
        self.task.iter().find(|t| t.name == name)
    }

    pub fn find_group(&self, name: &str) -> Option<&GroupSpec> {
        self.group.iter().find(|g| g.name == name)
    }

    /// Resolve a `resource[].path` entry replacing `{PROJECT_DIR}` and joining relative paths.
    pub fn resolve_resource_paths(&self, resource_name: &str, project_dir: &Path) -> Vec<PathBuf> {
        let Some(res) = self.find_resource(resource_name) else {
            return Vec::new();
        };
        let proj_str = project_dir.to_string_lossy();
        res.path
            .iter()
            .map(|raw| {
                if raw.contains("{PROJECT_DIR}") {
                    PathBuf::from(raw.replace("{PROJECT_DIR}", &proj_str))
                } else {
                    let p = Path::new(raw);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        project_dir.join(p)
                    }
                }
            })
            .collect()
    }

    /// Validate manifest cross-references and input regexes; returns non-fatal warnings.
    pub fn diagnostics(&self, project_dir: &Path) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.controller.is_empty() {
            warnings.push("interface.json 未声明任何 controller。".into());
        }
        if self.resource.is_empty() {
            warnings.push("interface.json 未声明任何 resource。".into());
        }
        for res in &self.resource {
            for resolved in self.resolve_resource_paths(&res.name, project_dir) {
                if !resolved.exists() {
                    warnings.push(format!(
                        "资源「{}」路径不存在：{}",
                        res.display_name(),
                        resolved.display()
                    ));
                }
            }
        }
        for opt_name in &self.global_option {
            if !self.option.contains_key(opt_name) {
                warnings.push(format!("global_option 引用了未定义的选项 `{opt_name}`。"));
            }
        }
        for task in &self.task {
            for opt_name in &task.option {
                if !self.option.contains_key(opt_name) {
                    warnings.push(format!(
                        "任务「{}」引用了未定义的选项 `{opt_name}`。",
                        task.display_name()
                    ));
                }
            }
        }
        for (name, def) in &self.option {
            for item in &def.inputs {
                if let Some(pat) = &item.verify
                    && Regex::new(pat).is_err()
                {
                    warnings.push(format!(
                        "选项 `{name}` 字段 `{}` 的校验正则无效：`{pat}`。",
                        item.name
                    ));
                }
            }
        }
        warnings
    }

    /// Build the merged `pipeline_override` JSON object for executing a single task.
    /// Merge order follows ProjectInterface V2 precedence:
    /// 1. `global_option`
    /// 2. selected `controller.option`
    /// 3. selected `resource.option`
    /// 4. `task.pipeline_override`
    /// 5. `task.option` (including nested sub-options referenced by selected cases)
    #[allow(clippy::too_many_arguments)]
    pub fn compose_pipeline_override(
        &self,
        controller_name: &str,
        resource_name: &str,
        task_name: &str,
        global_values: &BTreeMap<String, OptionValue>,
        controller_values: &BTreeMap<String, OptionValue>,
        resource_values: &BTreeMap<String, OptionValue>,
        task_values: &BTreeMap<String, OptionValue>,
    ) -> Result<Value, String> {
        let mut merged = Value::Object(Map::new());

        for opt_name in &self.global_option {
            self.apply_option(
                &mut merged,
                opt_name,
                controller_name,
                resource_name,
                global_values,
                0,
            )?;
        }
        if let Some(ctrl) = self.find_controller(controller_name) {
            for opt_name in &ctrl.option {
                self.apply_option(
                    &mut merged,
                    opt_name,
                    controller_name,
                    resource_name,
                    controller_values,
                    0,
                )?;
            }
        }
        if let Some(res) = self.find_resource(resource_name) {
            for opt_name in &res.option {
                self.apply_option(
                    &mut merged,
                    opt_name,
                    controller_name,
                    resource_name,
                    resource_values,
                    0,
                )?;
            }
        }
        if let Some(task) = self.find_task(task_name) {
            if let Some(ov) = &task.pipeline_override {
                deep_merge(&mut merged, ov);
            }
            for opt_name in &task.option {
                self.apply_option(
                    &mut merged,
                    opt_name,
                    controller_name,
                    resource_name,
                    task_values,
                    0,
                )?;
            }
        }
        Ok(merged)
    }

    fn apply_option(
        &self,
        target: &mut Value,
        opt_name: &str,
        controller_name: &str,
        resource_name: &str,
        values: &BTreeMap<String, OptionValue>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > 8 {
            return Err(format!("选项 `{opt_name}` 存在循环嵌套引用"));
        }
        let Some(def) = self.option.get(opt_name) else {
            return Ok(());
        };
        if !def.applies_to(controller_name, resource_name) {
            return Ok(());
        }
        let val = values
            .get(opt_name)
            .cloned()
            .unwrap_or_else(|| def.default_value());

        match def.kind.as_str() {
            "select" | "switch" => {
                let selected = match val {
                    OptionValue::Single(s) => s,
                    _ => match def.default_value() {
                        OptionValue::Single(s) => s,
                        _ => String::new(),
                    },
                };
                if let Some(case) = def.cases.iter().find(|c| c.name == selected) {
                    if let Some(ov) = &case.pipeline_override {
                        deep_merge(target, ov);
                    }
                    for sub in &case.option {
                        self.apply_option(
                            target,
                            sub,
                            controller_name,
                            resource_name,
                            values,
                            depth + 1,
                        )?;
                    }
                }
            }
            "checkbox" => {
                let selected_list = match val {
                    OptionValue::Multi(list) => list,
                    OptionValue::Single(s) if !s.is_empty() => vec![s],
                    _ => Vec::new(),
                };
                for case in &def.cases {
                    if selected_list.iter().any(|s| s == &case.name) {
                        if let Some(ov) = &case.pipeline_override {
                            deep_merge(target, ov);
                        }
                        for sub in &case.option {
                            self.apply_option(
                                target,
                                sub,
                                controller_name,
                                resource_name,
                                values,
                                depth + 1,
                            )?;
                        }
                    }
                }
            }
            "input" => {
                let inputs = match val {
                    OptionValue::Inputs(map) => map,
                    _ => match def.default_value() {
                        OptionValue::Inputs(map) => map,
                        _ => BTreeMap::new(),
                    },
                };
                // Validate regex & build typed substitution map.
                let mut typed_map = BTreeMap::new();
                for item in &def.inputs {
                    let raw = inputs
                        .get(&item.name)
                        .cloned()
                        .or_else(|| item.default.clone())
                        .unwrap_or_default();
                    if let Some(pat) = &item.verify
                        && let Ok(re) = Regex::new(pat)
                        && !re.is_match(&raw)
                    {
                        let hint = item.pattern_msg.as_deref().unwrap_or("输入格式不符合要求");
                        return Err(format!(
                            "选项「{}」的「{}」无效：{hint}",
                            def.display_name(opt_name),
                            item.display_name()
                        ));
                    }
                    let typed = match item.pipeline_type.as_deref() {
                        Some("int") => {
                            let n = raw.trim().parse::<i64>().map_err(|_| {
                                format!(
                                    "选项「{}」的「{}」需要整数，当前为 `{raw}`",
                                    def.display_name(opt_name),
                                    item.display_name()
                                )
                            })?;
                            Value::Number(n.into())
                        }
                        Some("bool") => {
                            let b = match raw.trim().to_ascii_lowercase().as_str() {
                                "true" | "1" | "yes" | "on" => true,
                                "false" | "0" | "no" | "off" | "" => false,
                                _ => {
                                    return Err(format!(
                                        "选项「{}」的「{}」需要布尔值，当前为 `{raw}`",
                                        def.display_name(opt_name),
                                        item.display_name()
                                    ));
                                }
                            };
                            Value::Bool(b)
                        }
                        _ => Value::String(raw),
                    };
                    typed_map.insert(item.name.clone(), typed);
                }
                if let Some(template) = &def.pipeline_override {
                    let substituted = substitute_inputs(template, &typed_map);
                    deep_merge(target, &substituted);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl ControllerSpec {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    pub fn is_win32(&self) -> bool {
        self.kind.eq_ignore_ascii_case("win32")
    }
}

impl ResourceSpec {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    pub fn supports_controller(&self, controller_name: &str) -> bool {
        self.controller.is_empty() || self.controller.iter().any(|c| c == controller_name)
    }
}

impl GroupSpec {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

impl TaskSpec {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }

    pub fn description_text(&self) -> Option<&str> {
        self.description
            .as_deref()
            .or(self.doc.as_deref())
            .or(self.desc.as_deref())
            .filter(|s| !s.trim().is_empty())
    }

    pub fn applies_to(&self, controller_name: &str, resource_name: &str) -> bool {
        let ctrl_ok =
            self.controller.is_empty() || self.controller.iter().any(|c| c == controller_name);
        let res_ok = self.resource.is_empty() || self.resource.iter().any(|r| r == resource_name);
        ctrl_ok && res_ok
    }
}

impl OptionDef {
    pub fn display_name<'a>(&'a self, key: &'a str) -> &'a str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(key)
    }

    pub fn applies_to(&self, controller_name: &str, resource_name: &str) -> bool {
        let ctrl_ok =
            self.controller.is_empty() || self.controller.iter().any(|c| c == controller_name);
        let res_ok = self.resource.is_empty() || self.resource.iter().any(|r| r == resource_name);
        ctrl_ok && res_ok
    }

    pub fn default_value(&self) -> OptionValue {
        match self.kind.as_str() {
            "checkbox" => {
                let list = match &self.default_case {
                    Some(Value::Array(arr)) => arr
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect(),
                    Some(Value::String(s)) => vec![s.clone()],
                    _ => Vec::new(),
                };
                OptionValue::Multi(list)
            }
            "input" => {
                let mut map = BTreeMap::new();
                for item in &self.inputs {
                    map.insert(item.name.clone(), item.default.clone().unwrap_or_default());
                }
                OptionValue::Inputs(map)
            }
            _ => {
                let first = self
                    .cases
                    .first()
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                let picked = match &self.default_case {
                    Some(Value::String(s)) if self.cases.iter().any(|c| &c.name == s) => s.clone(),
                    _ => first,
                };
                OptionValue::Single(picked)
            }
        }
    }
}

impl OptionCase {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

impl InputItemSpec {
    pub fn display_name(&self) -> &str {
        self.label
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

/// Deep-merge JSON `overlay` into `base` (RFC 7396 object merge; arrays & scalars replace).
pub fn deep_merge(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base_map), Value::Object(ov_map)) => {
            for (k, v) in ov_map {
                match base_map.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        base_map.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (slot, other) => *slot = other.clone(),
    }
}

fn substitute_inputs(template: &Value, values: &BTreeMap<String, Value>) -> Value {
    match template {
        Value::String(s) => {
            // Exact placeholder `"{name}"` preserves typed int/bool JSON value.
            if let Some(inner) = s.strip_prefix('{').and_then(|t| t.strip_suffix('}'))
                && let Some(val) = values.get(inner)
            {
                return val.clone();
            }
            // Otherwise interpolate inside string.
            let mut out = s.clone();
            for (k, v) in values {
                let token = format!("{{{k}}}");
                if out.contains(&token) {
                    let rep = match v {
                        Value::String(sv) => sv.clone(),
                        other => other.to_string(),
                    };
                    out = out.replace(&token, &rep);
                }
            }
            Value::String(out)
        }
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| substitute_inputs(item, values))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(k.clone(), substitute_inputs(v, values));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_interface_json_and_composes_overrides() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = InterfaceManifest::load(&root.join("interface.json"))
            .expect("bundled interface.json must parse");
        assert_eq!(manifest.interface_version, 2);
        assert!(manifest.diagnostics(root).is_empty());

        let mut global = BTreeMap::new();
        global.insert(
            "post_delay_preset".into(),
            OptionValue::Single("safe".into()),
        );

        let mut task_opts = BTreeMap::new();
        task_opts.insert(
            "enable_auto_battle".into(),
            OptionValue::Single("off".into()),
        );
        task_opts.insert(
            "start_timeout_ms".into(),
            OptionValue::Inputs(BTreeMap::from([("timeout_ms".into(), "35000".into())])),
        );

        let merged = manifest
            .compose_pipeline_override(
                "win32_bg",
                "base_zh",
                "EventRepeat",
                &global,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &task_opts,
            )
            .expect("override merges");

        assert_eq!(merged["M5771_Event_Start"]["post_delay"], 900);
        assert_eq!(merged["M5771_Event_Start"]["timeout"], 35000);
        assert_eq!(merged["M5771_Event_AutoToggle"]["enabled"], false);
        assert_eq!(
            merged["M5771_Event_NoStamina"]["action"]["type"],
            "StopTask"
        );
    }

    #[test]
    fn rejects_invalid_regex_input() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let manifest = InterfaceManifest::load(&root.join("interface.json")).expect("parse");
        let mut task_opts = BTreeMap::new();
        task_opts.insert(
            "start_timeout_ms".into(),
            OptionValue::Inputs(BTreeMap::from([("timeout_ms".into(), "12".into())])),
        );
        let err = manifest
            .compose_pipeline_override(
                "win32_bg",
                "base_zh",
                "EventRepeat",
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &task_opts,
            )
            .expect_err("must reject 12ms");
        assert!(err.contains("100"));
    }

    #[test]
    fn accepts_both_v1_string_and_v2_array_group() {
        let json = r#"{
            "interface_version": 2,
            "name": "Compat",
            "controller": [],
            "resource": [],
            "task": [
                {"name": "T1", "entry": "E1", "group": "solo"},
                {"name": "T2", "entry": "E2", "group": ["g1", "g2"]}
            ]
        }"#;
        let m = InterfaceManifest::from_json_str(json).expect("valid");
        assert_eq!(m.task[0].group, vec!["solo"]);
        assert_eq!(m.task[1].group, vec!["g1", "g2"]);
    }

    #[test]
    fn checkbox_and_nested_suboptions_merge() {
        let json = r#"{
            "interface_version": 2,
            "name": "Sub",
            "controller": [{"name": "c", "type": "Win32"}],
            "resource": [{"name": "r", "path": ["resource/base"]}],
            "task": [{"name": "T", "entry": "E", "option": ["flags"]}],
            "option": {
                "flags": {
                    "type": "checkbox",
                    "default_case": ["a", "b"],
                    "cases": [
                        {"name": "a", "pipeline_override": {"N": {"x": 1}}, "option": ["child"]},
                        {"name": "b", "pipeline_override": {"N": {"y": 2}}}
                    ]
                },
                "child": {
                    "type": "select",
                    "default_case": "c1",
                    "cases": [
                        {"name": "c1", "pipeline_override": {"N": {"z": true}}}
                    ]
                }
            }
        }"#;
        let m = InterfaceManifest::from_json_str(json).expect("valid");
        let ov = m
            .compose_pipeline_override(
                "c",
                "r",
                "T",
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &BTreeMap::new(),
            )
            .expect("ok");
        assert_eq!(ov["N"]["x"], 1);
        assert_eq!(ov["N"]["y"], 2);
        assert_eq!(ov["N"]["z"], true);
    }
}
