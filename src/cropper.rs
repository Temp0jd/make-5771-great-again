//! Lightweight screenshot template cropper, ROI converter, and pipeline image scanner.
//!
//! Keeps template capture built directly into the runner shell while leaving full
//! node-graph authoring to external standard tools (VS Code / MaaPipelineEditor).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use image::{DynamicImage, GenericImageView, ImageFormat, RgbaImage};
use serde_json::Value;

/// Pixel rectangle `[x, y, width, height]` in source image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub fn from_points(ax: f32, ay: f32, bx: f32, by: f32, img_w: u32, img_h: u32) -> Option<Self> {
        if img_w == 0 || img_h == 0 {
            return None;
        }
        let x0 = ax.min(bx).clamp(0.0, img_w as f32).floor() as u32;
        let y0 = ay.min(by).clamp(0.0, img_h as f32).floor() as u32;
        let x1 = ax.max(bx).clamp(0.0, img_w as f32).ceil() as u32;
        let y1 = ay.max(by).clamp(0.0, img_h as f32).ceil() as u32;
        let width = x1.saturating_sub(x0);
        let height = y1.saturating_sub(y0);
        if width < 2 || height < 2 {
            return None;
        }
        Some(Self {
            x: x0,
            y: y0,
            width,
            height,
        })
    }

    pub fn clamped(self, img_w: u32, img_h: u32) -> Option<Self> {
        if img_w == 0 || img_h == 0 {
            return None;
        }
        let x = self.x.min(img_w.saturating_sub(1));
        let y = self.y.min(img_h.saturating_sub(1));
        let max_w = img_w.saturating_sub(x);
        let max_h = img_h.saturating_sub(y);
        let width = self.width.clamp(1, max_w.max(1));
        let height = self.height.clamp(1, max_h.max(1));
        if max_w == 0 || max_h == 0 {
            return None;
        }
        Some(Self {
            x,
            y,
            width,
            height,
        })
    }

    pub fn as_array(self) -> [u32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    /// Expand the selection by `padding` pixels on every side to serve as a forgiving search ROI.
    pub fn expanded(self, padding: u32, img_w: u32, img_h: u32) -> Self {
        let x0 = self.x.saturating_sub(padding);
        let y0 = self.y.saturating_sub(padding);
        let x1 = self
            .x
            .saturating_add(self.width)
            .saturating_add(padding)
            .min(img_w);
        let y1 = self
            .y
            .saturating_add(self.height)
            .saturating_add(padding)
            .min(img_h);
        Self {
            x: x0,
            y: y0,
            width: x1.saturating_sub(x0).max(1),
            height: y1.saturating_sub(y0).max(1),
        }
    }

    /// Convert pixel coordinates from `(img_w, img_h)` to MAA's scaled short-side space
    /// (e.g. `display_short_side: 720` maps `2560x1440` -> `1280x720`).
    pub fn scaled_to_short_side(self, img_w: u32, img_h: u32, target_short_side: u32) -> Self {
        let short = img_w.min(img_h);
        if short == 0 || target_short_side == 0 || short == target_short_side {
            return self;
        }
        let scale = target_short_side as f64 / short as f64;
        Self {
            x: (self.x as f64 * scale).round() as u32,
            y: (self.y as f64 * scale).round() as u32,
            width: ((self.width as f64 * scale).round() as u32).max(1),
            height: ((self.height as f64 * scale).round() as u32).max(1),
        }
    }
}

/// Template image reference discovered inside `pipeline/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineTemplateRef {
    /// Relative path inside `image/`, always using forward slashes (e.g. `event/start.png`).
    pub rel_path: String,
    /// First pipeline node name referencing this template.
    pub node_name: String,
    /// Whether the file exists under the active resource's `image/` folder.
    pub exists: bool,
}

/// Validate and normalize a user-supplied relative template path (e.g. `event/start` -> `event/start.png`).
/// Rejects absolute paths, Windows drive prefixes, empty names, and `..` traversal.
pub fn sanitize_relative_png_path(raw: &str) -> Result<String, String> {
    let normalized = raw.trim().replace('\\', "/");
    let trimmed = normalized.trim_start_matches("./").trim_matches('/');
    if trimmed.is_empty() {
        return Err("请输入模板相对路径，例如 event/start.png".into());
    }
    if trimmed.contains(':') || normalized.starts_with('/') {
        return Err("只允许相对于 image/ 的子路径，不能使用绝对路径或盘符".into());
    }

    let mut segments = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| "路径包含无法识别的字符".to_owned())?
                    .trim();
                if s.is_empty() {
                    continue;
                }
                if s.chars()
                    .any(|c| matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
                {
                    return Err(format!("文件名包含 Windows 非法字符：`{s}`"));
                }
                segments.push(s.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("路径不允许包含 `..` 或根目录前缀".into());
            }
        }
    }
    if segments.is_empty() {
        return Err("请输入有效的文件名".into());
    }
    let last = segments.last_mut().expect("non-empty");
    if !last.to_ascii_lowercase().ends_with(".png") {
        last.push_str(".png");
    }
    Ok(segments.join("/"))
}

/// Load a local PNG/JPEG screenshot from disk as RGBA bytes.
pub fn load_image_file(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    let img = image::open(path).map_err(|err| format!("无法打开图片 {}: {err}", path.display()))?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("图片尺寸为 0".into());
    }
    Ok((w, h, img.to_rgba8().into_raw()))
}

/// Crop `rect` from an RGBA image buffer, optionally resizing proportionally to `target_short_side`
/// (matching MaaFramework's default 720p template convention), and save as PNG.
pub fn save_cropped_png(
    src_width: u32,
    src_height: u32,
    src_rgba: &[u8],
    rect: PixelRect,
    image_root: &Path,
    rel_path_raw: &str,
    resize_to_short_side: Option<u32>,
) -> Result<(String, PathBuf, u32, u32), String> {
    let rel = sanitize_relative_png_path(rel_path_raw)?;
    let rect = rect
        .clamped(src_width, src_height)
        .ok_or_else(|| "裁剪区域为空".to_owned())?;

    let expected_len = (src_width as usize)
        .checked_mul(src_height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图像尺寸溢出".to_owned())?;
    if src_rgba.len() != expected_len {
        return Err("图像缓冲区大小与分辨率不匹配".into());
    }

    let base = RgbaImage::from_raw(src_width, src_height, src_rgba.to_vec())
        .ok_or_else(|| "无法构建 RGBA 图像".to_owned())?;
    let cropped = DynamicImage::ImageRgba8(base).crop_imm(rect.x, rect.y, rect.width, rect.height);

    let final_img = if let Some(target_short) = resize_to_short_side {
        let short = src_width.min(src_height);
        if short > 0 && target_short > 0 && short != target_short {
            let scale = target_short as f64 / short as f64;
            let nw = ((rect.width as f64 * scale).round() as u32).max(1);
            let nh = ((rect.height as f64 * scale).round() as u32).max(1);
            cropped.resize_exact(nw, nh, image::imageops::FilterType::Lanczos3)
        } else {
            cropped
        }
    } else {
        cropped
    };

    let dest = image_root.join(&rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("无法创建目录 {}: {err}", parent.display()))?;
    }
    final_img
        .save_with_format(&dest, ImageFormat::Png)
        .map_err(|err| format!("保存 PNG 失败 ({}): {err}", dest.display()))?;

    let (fw, fh) = final_img.dimensions();
    Ok((rel, dest, fw, fh))
}

/// Format a standard MaaFramework v6 `TemplateMatch` pipeline node JSON snippet.
pub fn format_template_match_snippet(
    node_name: &str,
    rel_path: &str,
    roi: Option<PixelRect>,
    threshold: f32,
) -> String {
    let clean_node = if node_name.trim().is_empty() {
        "My_New_Node"
    } else {
        node_name.trim()
    };
    let mut param = serde_json::Map::new();
    param.insert(
        "template".into(),
        Value::String(rel_path.replace('\\', "/")),
    );
    if let Some(r) = roi {
        param.insert("roi".into(), serde_json::json!(r.as_array()));
    }
    let rounded_thr = (f64::from(threshold) * 100.0).round() / 100.0;
    param.insert("threshold".into(), serde_json::json!(rounded_thr));

    let snippet = serde_json::json!({
        clean_node: {
            "recognition": {
                "type": "TemplateMatch",
                "param": param
            },
            "action": {
                "type": "Click"
            },
            "post_delay": 500,
            "next": []
        }
    });
    serde_json::to_string_pretty(&snippet).unwrap_or_default()
}

/// A screenshot produced by MaaFramework diagnostics (`debug/on_error` or `debug/vision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugImageEntry {
    pub path: PathBuf,
    pub rel_path: String,
    pub category: &'static str,
    pub modified_epoch_secs: u64,
    pub modified_label: String,
}

/// Scan `debug_dir` for recent `.png` / `.jpg` / `.jpeg` screenshots, newest first.
pub fn list_debug_images(debug_dir: &Path, limit: usize) -> Vec<DebugImageEntry> {
    let mut rels = Vec::new();
    collect_files_recursive(debug_dir, debug_dir, &mut rels);

    let mut entries: Vec<DebugImageEntry> = rels
        .into_iter()
        .map(|rel_path| {
            let full = debug_dir.join(&rel_path);
            let modified_time = fs::metadata(&full).and_then(|m| m.modified()).ok();
            let modified_epoch_secs = modified_time
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let modified_label = modified_time
                .map(|t| {
                    let dt: chrono::DateTime<chrono::Local> = t.into();
                    dt.format("%m-%d %H:%M:%S").to_string()
                })
                .unwrap_or_else(|| "-".to_owned());
            let category = if rel_path.starts_with("on_error/") {
                "异常截图"
            } else if rel_path.starts_with("vision/") {
                "识别绘制"
            } else {
                "调试截图"
            };
            DebugImageEntry {
                path: full,
                rel_path,
                category,
                modified_epoch_secs,
                modified_label,
            }
        })
        .collect();

    entries.sort_by(|a, b| {
        b.modified_epoch_secs
            .cmp(&a.modified_epoch_secs)
            .then_with(|| b.rel_path.cmp(&a.rel_path))
    });
    entries.truncate(limit);
    entries
}

/// List all existing `.png` / `.jpg` / `.jpeg` template files under `image_root` (forward-slash relative paths).
pub fn list_existing_images(image_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    collect_files_recursive(image_root, image_root, &mut out);
    out.sort();
    out
}

fn collect_files_recursive(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files_recursive(root, &path, out);
        } else if let Some(ext) = path.extension().and_then(|e| e.to_str())
            && matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg")
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Scan all `pipeline/**/*.json` files inside the given resource bundle paths and collect
/// every referenced `template` image path along with its existence status.
pub fn scan_pipeline_template_refs(bundle_paths: &[PathBuf]) -> Vec<PipelineTemplateRef> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut refs: Vec<(String, String)> = Vec::new();

    for bundle in bundle_paths {
        let pipe_dir = bundle.join("pipeline");
        let mut json_files = Vec::new();
        collect_json_recursive(&pipe_dir, &mut json_files);
        json_files.sort();
        for jf in json_files {
            let Ok(raw) = fs::read_to_string(&jf) else {
                continue;
            };
            let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            for (node_name, node_val) in map {
                if node_name.starts_with('$') {
                    continue;
                }
                let mut found = Vec::new();
                extract_template_strings(&node_val, &mut found);
                for tmpl in found {
                    let norm = tmpl.replace('\\', "/").trim_start_matches('/').to_owned();
                    if !norm.is_empty() && seen.insert(norm.clone()) {
                        refs.push((norm, node_name.clone()));
                    }
                }
            }
        }
    }

    refs.into_iter()
        .map(|(rel_path, node_name)| {
            let exists = bundle_paths
                .iter()
                .any(|b| b.join("image").join(&rel_path).is_file());
            PipelineTemplateRef {
                rel_path,
                node_name,
                exists,
            }
        })
        .collect()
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

fn extract_template_strings(node: &Value, out: &mut Vec<String>) {
    let Some(obj) = node.as_object() else {
        return;
    };
    // v1 flat syntax: `node.template`
    if let Some(t) = obj.get("template") {
        push_str_or_array(t, out);
    }
    // v2 structured syntax: `node.recognition.param.template`
    if let Some(param) = obj.get("recognition").and_then(|r| r.get("param"))
        && let Some(t) = param.get("template")
    {
        push_str_or_array(t, out);
    }
}

fn push_str_or_array(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) => out.push(s.clone()),
        Value::Array(arr) => {
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_owned());
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Green-mask brush editor (`TemplateMatch.green_mask: true`)
// ---------------------------------------------------------------------------

/// Maximum number of retained mask undo snapshots (bounded memory for long brush sessions).
pub const MAX_MASK_HISTORY: usize = 40;

/// Exact RGB value that MaaFramework's `green_mask` treats as "ignore this pixel".
const GREEN_MASK_RGB: [u8; 3] = [0, 255, 0];

/// Brush editor for MaaFramework `TemplateMatch.green_mask` templates.
///
/// Painted mask pixels are exported as exact `(0, 255, 0, 255)` so MaaFramework ignores them
/// during matching; unmasked pixels are written back byte-for-byte from `base_rgba`.
#[derive(Debug, Clone)]
pub struct TemplateMaskEditor {
    width: u32,
    height: u32,
    base_rgba: Vec<u8>,
    mask: Vec<bool>,
    undo_stack: Vec<Vec<bool>>,
    redo_stack: Vec<Vec<bool>>,
    stroke_snapshot: Option<Vec<bool>>,
    stroke_dirty: bool,
}

impl TemplateMaskEditor {
    /// Build an editor from raw RGBA pixels, auto-detecting already-masked `(0, 255, 0, a > 0)` pixels
    /// so previously masked templates stay re-editable.
    pub fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("图片尺寸为 0".into());
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "图像尺寸溢出".to_owned())?;
        if rgba.len() != expected {
            return Err("图像缓冲区大小与分辨率不匹配".into());
        }
        let mut mask = vec![false; width as usize * height as usize];
        for (idx, slot) in mask.iter_mut().enumerate() {
            let px = idx * 4;
            *slot = rgba[px] == GREEN_MASK_RGB[0]
                && rgba[px + 1] == GREEN_MASK_RGB[1]
                && rgba[px + 2] == GREEN_MASK_RGB[2]
                && rgba[px + 3] > 0;
        }
        Ok(Self {
            width,
            height,
            base_rgba: rgba,
            mask,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            stroke_snapshot: None,
            stroke_dirty: false,
        })
    }

    /// Crop `selection` out of `src_rgba` and scale it to `target_short_side` *before* green-mask
    /// detection, so the key colour `(0, 255, 0)` is never anti-aliased away by resizing.
    /// Uses the same short-side scale factor and `Triangle` filter as [`save_cropped_png`].
    pub fn from_cropped_rgba(
        src_rgba: &[u8],
        src_w: u32,
        src_h: u32,
        selection: PixelRect,
        target_short_side: Option<u32>,
    ) -> Result<Self, String> {
        if src_w == 0 || src_h == 0 {
            return Err("图片尺寸为 0".into());
        }
        let expected = (src_w as usize)
            .checked_mul(src_h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| "图像尺寸溢出".to_owned())?;
        if src_rgba.len() != expected {
            return Err("图像缓冲区大小与分辨率不匹配".into());
        }
        let rect = selection
            .clamped(src_w, src_h)
            .ok_or_else(|| "裁剪区域为空".to_owned())?;

        let base = RgbaImage::from_raw(src_w, src_h, src_rgba.to_vec())
            .ok_or_else(|| "无法构建 RGBA 图像".to_owned())?;
        let cropped =
            image::imageops::crop_imm(&base, rect.x, rect.y, rect.width, rect.height).to_image();

        let final_img = if let Some(target_short) = target_short_side {
            let short = src_w.min(src_h);
            if short > 0 && target_short > 0 && short != target_short {
                let scale = target_short as f64 / short as f64;
                let nw = ((rect.width as f64 * scale).round() as u32).max(1);
                let nh = ((rect.height as f64 * scale).round() as u32).max(1);
                image::imageops::resize(&cropped, nw, nh, image::imageops::FilterType::Triangle)
            } else {
                cropped
            }
        } else {
            cropped
        };

        let (w, h) = final_img.dimensions();
        Self::from_rgba(w, h, final_img.into_raw())
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn base_rgba(&self) -> &[u8] {
        &self.base_rgba
    }

    pub fn mask(&self) -> &[bool] {
        &self.mask
    }

    pub fn masked_pixel_count(&self) -> usize {
        self.mask.iter().filter(|m| **m).count()
    }

    pub fn has_mask(&self) -> bool {
        self.mask.iter().any(|m| *m)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Start a brush stroke; captures the pre-stroke snapshot exactly once.
    pub fn begin_stroke(&mut self) {
        if self.stroke_snapshot.is_none() {
            self.stroke_snapshot = Some(self.mask.clone());
            self.stroke_dirty = false;
        }
    }

    /// Paint (or erase) a filled circle. `radius == 0` touches the single pixel `(cx, cy)`.
    /// Returns `true` when at least one mask cell changed.
    pub fn paint_point(&mut self, cx: i32, cy: i32, radius: u32, masked: bool) -> bool {
        let r = radius as i32;
        let mut changed = false;
        if r == 0 {
            if let Some(idx) = self.index_of(cx, cy)
                && self.mask[idx] != masked
            {
                self.mask[idx] = masked;
                changed = true;
            }
        } else {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dy * dy > r * r {
                        continue;
                    }
                    if let Some(idx) = self.index_of(cx + dx, cy + dy)
                        && self.mask[idx] != masked
                    {
                        self.mask[idx] = masked;
                        changed = true;
                    }
                }
            }
        }
        if changed {
            self.stroke_dirty = true;
        }
        changed
    }

    /// Paint a line with evenly spaced samples so fast mouse drags never leave gaps.
    pub fn paint_line(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: u32,
        masked: bool,
    ) -> bool {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let dist = (dx * dx + dy * dy).sqrt();
        let spacing = ((radius as f32) * 0.5).max(1.0);
        let steps = ((dist / spacing).ceil() as i32).max(1);
        let mut changed = false;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            let px = (x0 + dx * t).round() as i32;
            let py = (y0 + dy * t).round() as i32;
            changed |= self.paint_point(px, py, radius, masked);
        }
        changed
    }

    /// Finish the stroke; only dirty strokes create an undo entry (and drop the redo stack).
    pub fn end_stroke(&mut self) {
        let Some(snapshot) = self.stroke_snapshot.take() else {
            self.stroke_dirty = false;
            return;
        };
        if self.stroke_dirty {
            self.record_change(snapshot);
        }
        self.stroke_dirty = false;
    }

    /// Clear every mask pixel. Returns `true` when something changed.
    pub fn clear_mask(&mut self) -> bool {
        if !self.has_mask() {
            return false;
        }
        let snapshot = self.mask.clone();
        self.mask.fill(false);
        self.record_change(snapshot);
        true
    }

    /// Invert every mask pixel. Returns `true` when something changed.
    pub fn invert_mask(&mut self) -> bool {
        if self.mask.is_empty() {
            return false;
        }
        let snapshot = self.mask.clone();
        for slot in &mut self.mask {
            *slot = !*slot;
        }
        self.record_change(snapshot);
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack
            .push(std::mem::replace(&mut self.mask, previous));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack
            .push(std::mem::replace(&mut self.mask, next));
        true
    }

    /// RGBA preview where painted mask pixels are vividly tinted green with a subtle 4x4
    /// checkerboard so they stay distinguishable from original green artwork.
    pub fn preview_rgba(&self) -> Vec<u8> {
        let mut out = self.base_rgba.clone();
        let w = self.width as usize;
        for y in 0..self.height {
            for x in 0..self.width {
                let idx = y as usize * w + x as usize;
                if !self.mask[idx] {
                    continue;
                }
                let dark = ((x / 4) + (y / 4)) % 2 == 1;
                let px = idx * 4;
                out[px] = 0;
                out[px + 1] = if dark { 200 } else { 255 };
                out[px + 2] = if dark { 30 } else { 0 };
                out[px + 3] = 255;
            }
        }
        out
    }

    /// RGBA payload for saving: masked pixels become exact `(0, 255, 0, 255)`, everything else is
    /// copied from the untouched base image (no resampling, no anti-aliasing).
    pub fn export_rgba(&self) -> Vec<u8> {
        let mut out = self.base_rgba.clone();
        for (idx, masked) in self.mask.iter().enumerate() {
            if !*masked {
                continue;
            }
            let px = idx * 4;
            out[px] = GREEN_MASK_RGB[0];
            out[px + 1] = GREEN_MASK_RGB[1];
            out[px + 2] = GREEN_MASK_RGB[2];
            out[px + 3] = 255;
        }
        out
    }

    fn index_of(&self, x: i32, y: i32) -> Option<usize> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(y as usize * self.width as usize + x as usize)
    }

    fn record_change(&mut self, snapshot: Vec<bool>) {
        self.undo_stack.push(snapshot);
        if self.undo_stack.len() > MAX_MASK_HISTORY {
            let extra = self.undo_stack.len() - MAX_MASK_HISTORY;
            self.undo_stack.drain(0..extra);
        }
        self.redo_stack.clear();
    }
}

/// Save exact RGBA pixels (no extra cropping or scaling) as a PNG under `image_root`.
/// Returns `(relative path, absolute path, width, height)`.
pub fn save_rgba_png(
    image_root: &Path,
    raw_rel_path: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(String, PathBuf, u32, u32), String> {
    let rel = sanitize_relative_png_path(raw_rel_path)?;
    if width == 0 || height == 0 {
        return Err("图片尺寸为 0".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "图像尺寸溢出".to_owned())?;
    if rgba.len() != expected {
        return Err("图像缓冲区大小与分辨率不匹配".into());
    }
    let img = RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| "无法构建 RGBA 图像".to_owned())?;
    let dest = image_root.join(&rel);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("无法创建目录 {}: {err}", parent.display()))?;
    }
    DynamicImage::ImageRgba8(img)
        .save_with_format(&dest, ImageFormat::Png)
        .map_err(|err| format!("保存 PNG 失败 ({}): {err}", dest.display()))?;
    Ok((rel, dest, width, height))
}

// ---------------------------------------------------------------------------
// OpenCV-compatible `ColorMatch` sampler and live mask preview
// ---------------------------------------------------------------------------

/// OpenCV color conversion code used by MaaFramework's `ColorMatch.method`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSpaceMethod {
    /// `cv::COLOR_BGR2RGB` (4), 3 channels.
    Rgb,
    /// `cv::COLOR_BGR2HSV` (40), 3 channels (`H` in `0..=179`).
    Hsv,
    /// `cv::COLOR_BGR2GRAY` (6), 1 channel.
    Gray,
}

impl ColorSpaceMethod {
    pub const ALL: &'static [Self] = &[Self::Rgb, Self::Hsv, Self::Gray];

    /// OpenCV conversion code stored in `ColorMatch.method`.
    pub fn cv_code(self) -> i32 {
        match self {
            Self::Rgb => 4,
            Self::Hsv => 40,
            Self::Gray => 6,
        }
    }

    pub fn from_cv_code(code: i32) -> Self {
        match code {
            40 => Self::Hsv,
            6 => Self::Gray,
            _ => Self::Rgb,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rgb => "RGB (4)",
            Self::Hsv => "HSV (40)",
            Self::Gray => "GRAY (6)",
        }
    }

    pub fn channel_names(self) -> &'static [&'static str] {
        match self {
            Self::Rgb => &["R", "G", "B"],
            Self::Hsv => &["H", "S", "V"],
            Self::Gray => &["Y"],
        }
    }

    pub fn channel_max(self) -> &'static [i32] {
        match self {
            Self::Rgb => &[255, 255, 255],
            Self::Hsv => &[179, 255, 255],
            Self::Gray => &[255],
        }
    }

    pub fn default_tolerance(self) -> Vec<i32> {
        match self {
            Self::Rgb => vec![18, 18, 18],
            Self::Hsv => vec![10, 35, 35],
            Self::Gray => vec![18],
        }
    }
}

/// Convert an RGB triplet to OpenCV's 8-bit HSV convention (`H` in `0..=179`).
pub fn rgb_to_opencv_hsv(r: u8, g: u8, b: u8) -> [i32; 3] {
    let rf = r as f32;
    let gf = g as f32;
    let bf = b as f32;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let v = max as i32;
    let s = if max == 0.0 {
        0
    } else {
        (delta * 255.0 / max).round() as i32
    };
    let h = if delta == 0.0 {
        0
    } else {
        let mut hue_deg = if max == rf {
            60.0 * (gf - bf) / delta
        } else if max == gf {
            60.0 * ((bf - rf) / delta + 2.0)
        } else {
            60.0 * ((rf - gf) / delta + 4.0)
        };
        if hue_deg < 0.0 {
            hue_deg += 360.0;
        }
        ((hue_deg / 2.0).round() as i32) % 180
    };
    [h, s, v]
}

/// Convert an RGB triplet to OpenCV's 8-bit grayscale value.
pub fn rgb_to_opencv_gray(r: u8, g: u8, b: u8) -> i32 {
    (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b))
        .round()
        .clamp(0.0, 255.0) as i32
}

/// Convert one RGB pixel into the channel space used by `ColorMatch`.
pub fn convert_rgb(r: u8, g: u8, b: u8, method: ColorSpaceMethod) -> Vec<i32> {
    match method {
        ColorSpaceMethod::Rgb => vec![i32::from(r), i32::from(g), i32::from(b)],
        ColorSpaceMethod::Hsv => rgb_to_opencv_hsv(r, g, b).to_vec(),
        ColorSpaceMethod::Gray => vec![rgb_to_opencv_gray(r, g, b)],
    }
}

/// Sampled `ColorMatch` channel bounds plus the resulting `lower` / `upper` lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColorSampleResult {
    pub method: ColorSpaceMethod,
    pub mean_rgb: [u8; 3],
    pub min_channels: Vec<i32>,
    pub max_channels: Vec<i32>,
    pub lower: Vec<i32>,
    pub upper: Vec<i32>,
    pub sample_pixels: usize,
}

/// Widen `[min_ch, max_ch]` by `tolerance`, clamped to the channel range of `method`.
pub fn apply_color_tolerance(
    method: ColorSpaceMethod,
    min_ch: &[i32],
    max_ch: &[i32],
    tolerance: &[i32],
) -> (Vec<i32>, Vec<i32>) {
    let maxima = method.channel_max();
    let channels = method.channel_names().len();
    let mut lower = Vec::with_capacity(channels);
    let mut upper = Vec::with_capacity(channels);
    for c in 0..channels {
        let max_bound = maxima.get(c).copied().unwrap_or(255);
        let lo = min_ch.get(c).copied().unwrap_or(0);
        let hi = max_ch.get(c).copied().unwrap_or(lo);
        let tol = tolerance.get(c).copied().unwrap_or(0).max(0);
        lower.push(lo.saturating_sub(tol).clamp(0, max_bound));
        upper.push(hi.saturating_add(tol).clamp(0, max_bound));
    }
    (lower, upper)
}

/// Sample a single pixel to build a `ColorMatch` parameter set.
pub fn sample_color_pixel(
    rgba: &[u8],
    w: u32,
    h: u32,
    x: u32,
    y: u32,
    method: ColorSpaceMethod,
    tolerance: &[i32],
) -> Option<ColorSampleResult> {
    if w == 0 || h == 0 || x >= w || y >= h {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let idx = (y as usize * w as usize + x as usize) * 4;
    let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
    let channels = convert_rgb(r, g, b, method);
    let (lower, upper) = apply_color_tolerance(method, &channels, &channels, tolerance);
    Some(ColorSampleResult {
        method,
        mean_rgb: [r, g, b],
        min_channels: channels.clone(),
        max_channels: channels,
        lower,
        upper,
        sample_pixels: 1,
    })
}

/// Sample a rectangle (clamped to the image) to build a `ColorMatch` parameter set.
pub fn sample_color_rect(
    rgba: &[u8],
    w: u32,
    h: u32,
    rect: PixelRect,
    method: ColorSpaceMethod,
    tolerance: &[i32],
) -> Option<ColorSampleResult> {
    if w == 0 || h == 0 {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let rect = rect.clamped(w, h)?;
    let channels = method.channel_names().len();
    let mut min_ch = vec![i32::MAX; channels];
    let mut max_ch = vec![i32::MIN; channels];
    let (mut sum_r, mut sum_g, mut sum_b) = (0u64, 0u64, 0u64);
    let mut count = 0usize;
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            let idx = (y as usize * w as usize + x as usize) * 4;
            let (r, g, b) = (rgba[idx], rgba[idx + 1], rgba[idx + 2]);
            sum_r += u64::from(r);
            sum_g += u64::from(g);
            sum_b += u64::from(b);
            count += 1;
            for (c, val) in convert_rgb(r, g, b, method).into_iter().enumerate() {
                if let Some(slot) = min_ch.get_mut(c) {
                    *slot = (*slot).min(val);
                }
                if let Some(slot) = max_ch.get_mut(c) {
                    *slot = (*slot).max(val);
                }
            }
        }
    }
    if count == 0 {
        return None;
    }
    let mean = |sum: u64| -> u8 { ((sum as f64) / (count as f64)).round().clamp(0.0, 255.0) as u8 };
    let (lower, upper) = apply_color_tolerance(method, &min_ch, &max_ch, tolerance);
    Some(ColorSampleResult {
        method,
        mean_rgb: [mean(sum_r), mean(sum_g), mean(sum_b)],
        min_channels: min_ch,
        max_channels: max_ch,
        lower,
        upper,
        sample_pixels: count,
    })
}

/// Live `ColorMatch` overlay preview of one ROI.
#[derive(Debug, Clone)]
pub struct ColorMaskPreview {
    pub width: u32,
    pub height: u32,
    pub matched_pixels: usize,
    pub total_roi_pixels: usize,
    /// Estimated matched pixel count after scaling to `target_short_side`.
    pub scaled_matched_pixels: u32,
    /// Suggested `ColorMatch.count` value (60% of the scaled estimate).
    pub suggested_count: u32,
    pub overlay_rgba: Vec<u8>,
}

/// Render a `ColorMatch` overlay: ROI mask dimmed, matched pixels vivid magenta, outside transparent.
#[allow(clippy::too_many_arguments)] // signature is fixed by the UI lane contract
pub fn compute_color_match_overlay(
    rgba: &[u8],
    w: u32,
    h: u32,
    roi: Option<PixelRect>,
    method: ColorSpaceMethod,
    lower: &[i32],
    upper: &[i32],
    target_short_side: Option<u32>,
) -> Option<ColorMaskPreview> {
    if w == 0 || h == 0 {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let rect = match roi {
        Some(r) => r.clamped(w, h)?,
        None => PixelRect {
            x: 0,
            y: 0,
            width: w,
            height: h,
        },
    };
    let channels = method.channel_names().len();
    let mut overlay = vec![0u8; expected];
    let mut matched = 0usize;
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            let idx = (y as usize * w as usize + x as usize) * 4;
            let vals = convert_rgb(rgba[idx], rgba[idx + 1], rgba[idx + 2], method);
            let hit = (0..channels).all(|c| {
                let val = vals.get(c).copied().unwrap_or(0);
                let lo = lower.get(c).copied().unwrap_or(i32::MIN);
                let hi = upper.get(c).copied().unwrap_or(i32::MAX);
                lo <= val && val <= hi
            });
            if hit {
                matched += 1;
                overlay[idx] = 255;
                overlay[idx + 1] = 56;
                overlay[idx + 2] = 168;
                overlay[idx + 3] = 175;
            } else {
                overlay[idx] = 0;
                overlay[idx + 1] = 0;
                overlay[idx + 2] = 0;
                overlay[idx + 3] = 95;
            }
        }
    }

    let scale = match target_short_side {
        Some(target) => {
            let short = w.min(h);
            if short > 0 && target > 0 && short != target {
                target as f64 / short as f64
            } else {
                1.0
            }
        }
        None => 1.0,
    };
    let scaled_matched = if matched > 0 {
        ((matched as f64) * scale * scale).round().max(1.0) as u32
    } else {
        0
    };
    let suggested_count = if matched > 0 {
        ((f64::from(scaled_matched) * 0.6).round() as u32).max(1)
    } else {
        1
    };

    Some(ColorMaskPreview {
        width: w,
        height: h,
        matched_pixels: matched,
        total_roi_pixels: (rect.width as usize) * (rect.height as usize),
        scaled_matched_pixels: scaled_matched,
        suggested_count,
        overlay_rgba: overlay,
    })
}

/// Format a standard MaaFramework v6 `ColorMatch` pipeline node JSON snippet.
pub fn format_color_match_snippet(
    node_name: &str,
    method: ColorSpaceMethod,
    lower: &[i32],
    upper: &[i32],
    count: u32,
    roi: Option<PixelRect>,
    connected: bool,
) -> String {
    let clean_node = if node_name.trim().is_empty() {
        "My_New_Node"
    } else {
        node_name.trim()
    };
    let mut param = serde_json::Map::new();
    param.insert("method".into(), serde_json::json!(method.cv_code()));
    param.insert("lower".into(), serde_json::json!(lower));
    param.insert("upper".into(), serde_json::json!(upper));
    param.insert("count".into(), serde_json::json!(count.max(1)));
    if connected {
        param.insert("connected".into(), Value::Bool(true));
    }
    if let Some(r) = roi {
        param.insert("roi".into(), serde_json::json!(r.as_array()));
    }

    let snippet = serde_json::json!({
        clean_node: {
            "recognition": {
                "type": "ColorMatch",
                "param": param
            },
            "action": {
                "type": "Click"
            },
            "post_delay": 500,
            "next": []
        }
    });
    serde_json::to_string_pretty(&snippet).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// OCR model file-level audit
// ---------------------------------------------------------------------------

/// Files required by a full (detect + recognize) MaaFramework v6 PPOCR model folder.
pub const REQUIRED_PPOCR_FILES: &[&str] = &["det.onnx", "rec.onnx", "keys.txt"];
/// Files required when the pipeline only runs `only_rec: true` recognition.
pub const REQUIRED_PPOCR_REC_ONLY_FILES: &[&str] = &["rec.onnx", "keys.txt"];

/// File-level health of one PPOCR model folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrModelHealth {
    /// `det.onnx`, `rec.onnx` and `keys.txt` are all present.
    Ready,
    /// `rec.onnx` + `keys.txt` present but `det.onnx` missing.
    OnlyRecReady,
    /// The model folder does not exist.
    MissingDir,
    /// The model folder exists but contains no files.
    EmptyDir,
    /// Some of the required files are missing.
    MissingFiles,
}

impl OcrModelHealth {
    pub fn is_ok_for(self, requires_det: bool) -> bool {
        match self {
            Self::Ready => true,
            Self::OnlyRecReady => !requires_det,
            _ => false,
        }
    }

    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Ready => "模型完整",
            Self::OnlyRecReady => "仅识别可用",
            Self::MissingDir => "目录缺失",
            Self::EmptyDir => "目录为空",
            Self::MissingFiles => "缺少文件",
        }
    }
}

/// Result of inspecting one `model/ocr/<subdir>` folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrModelCheck {
    pub model_subdir: String,
    pub dir: PathBuf,
    pub health: OcrModelHealth,
    pub present_files: Vec<String>,
    pub missing_files: Vec<String>,
    pub requires_det: bool,
    pub invalid_path: bool,
}

impl OcrModelCheck {
    /// Human readable Chinese summary for the UI.
    pub fn summary_zh(&self) -> String {
        if self.invalid_path {
            return format!("模型子目录 `{}` 不是合法的相对路径", self.model_subdir);
        }
        match self.health {
            OcrModelHealth::Ready => {
                "OCR 模型文件完整（det.onnx / rec.onnx / keys.txt）".to_owned()
            }
            OcrModelHealth::OnlyRecReady => {
                if self.requires_det {
                    "仅存在 rec.onnx + keys.txt，缺少 det.onnx，only_rec: false 的节点无法运行"
                        .to_owned()
                } else {
                    "OCR 仅识别模型可用（rec.onnx + keys.txt）".to_owned()
                }
            }
            OcrModelHealth::MissingDir => {
                format!("OCR 模型目录不存在：{}", self.dir.display())
            }
            OcrModelHealth::EmptyDir => format!(
                "OCR 模型目录为空，请放入 det.onnx / rec.onnx / keys.txt：{}",
                self.dir.display()
            ),
            OcrModelHealth::MissingFiles => {
                format!("OCR 模型缺少文件：{}", self.missing_files.join("、"))
            }
        }
    }
}

/// Normalize a `model/ocr` relative sub-folder, rejecting absolute paths, drive prefixes and `..`.
fn normalize_ocr_model_subdir(raw: &str) -> Result<String, ()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains(':')
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || Path::new(trimmed).is_absolute()
    {
        return Err(());
    }
    let mut segments = Vec::new();
    for comp in Path::new(&trimmed.replace('\\', "/")).components() {
        match comp {
            Component::Normal(part) => {
                let Some(s) = part.to_str() else {
                    return Err(());
                };
                if s.is_empty() {
                    continue;
                }
                segments.push(s.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    Ok(segments.join("/"))
}

/// Inspect `<bundle_root>/model/ocr/<model_subdir>` for the PPOCR files required by
/// `only_rec: false` (`requires_det = true`) or `only_rec: true` nodes.
pub fn inspect_ocr_model_dir(
    bundle_root: &Path,
    model_subdir: &str,
    requires_det: bool,
) -> OcrModelCheck {
    let base_dir = bundle_root.join("model").join("ocr");
    let normalized = match normalize_ocr_model_subdir(model_subdir) {
        Ok(sub) => sub,
        Err(()) => {
            return OcrModelCheck {
                model_subdir: model_subdir.trim().to_owned(),
                dir: base_dir,
                health: OcrModelHealth::MissingDir,
                present_files: Vec::new(),
                missing_files: Vec::new(),
                requires_det,
                invalid_path: true,
            };
        }
    };
    let dir = if normalized.is_empty() {
        base_dir
    } else {
        base_dir.join(&normalized)
    };

    let mut check = OcrModelCheck {
        model_subdir: normalized,
        dir: dir.clone(),
        health: OcrModelHealth::MissingDir,
        present_files: Vec::new(),
        missing_files: Vec::new(),
        requires_det,
        invalid_path: false,
    };

    if !dir.is_dir() {
        return check;
    }

    if let Ok(entries) = fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                check.present_files.push(name.to_owned());
            }
        }
    }
    check.present_files.sort();

    if check.present_files.is_empty() {
        check.health = OcrModelHealth::EmptyDir;
        return check;
    }

    let has = |name: &str| check.present_files.iter().any(|f| f == name);
    let has_det = has("det.onnx");
    let has_rec = has("rec.onnx");
    let has_keys = has("keys.txt");
    let required = if requires_det {
        REQUIRED_PPOCR_FILES
    } else {
        REQUIRED_PPOCR_REC_ONLY_FILES
    };

    if has_det && has_rec && has_keys {
        check.health = OcrModelHealth::Ready;
    } else if has_rec && has_keys && !has_det {
        check.health = OcrModelHealth::OnlyRecReady;
        if requires_det {
            check.missing_files.push("det.onnx".to_owned());
        }
    } else {
        check.health = OcrModelHealth::MissingFiles;
        check.missing_files = required
            .iter()
            .filter(|name| !has(name))
            .map(|name| (*name).to_owned())
            .collect();
    }
    check
}

/// One OCR node discovered inside `pipeline/**/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineOcrRef {
    pub node_name: String,
    /// Relative model folder under `model/ocr`, always forward slashes (may be empty).
    pub model_subdir: String,
    pub only_rec: bool,
    pub engine: String,
}

/// Scan `pipeline/**/*.json` for OCR nodes (v1, v2, and inline `And.all_of` / `Or.any_of`).
pub fn scan_pipeline_ocr_refs(pipeline_dir: &Path) -> Vec<PipelineOcrRef> {
    let mut json_files = Vec::new();
    collect_json_recursive(pipeline_dir, &mut json_files);
    json_files.sort();

    let mut out = Vec::new();
    for jf in json_files {
        let Ok(raw) = fs::read_to_string(&jf) else {
            continue;
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        for (node_name, node_val) in map {
            if node_name.starts_with('$') {
                continue;
            }
            let Some(obj) = node_val.as_object() else {
                continue;
            };
            scan_recognition_object(obj, &node_name, &mut out);
        }
    }
    out
}

fn scan_recognition_object(
    obj: &serde_json::Map<String, Value>,
    node_name: &str,
    out: &mut Vec<PipelineOcrRef>,
) {
    // v2 normal node: `recognition: { type, param }`
    if let Some(nested) = obj.get("recognition").and_then(Value::as_object) {
        scan_recognition_object(nested, node_name, out);
        return;
    }
    let (kind, params) = match obj.get("type").and_then(Value::as_str) {
        Some(kind) => (
            kind,
            obj.get("param").and_then(Value::as_object).unwrap_or(obj),
        ),
        None => match obj.get("recognition").and_then(Value::as_str) {
            Some(kind) => (kind, obj),
            None => return,
        },
    };

    if kind.eq_ignore_ascii_case("OCR") {
        push_ocr_params(params, node_name, out);
    } else if kind.eq_ignore_ascii_case("And") || kind.eq_ignore_ascii_case("Or") {
        let key = if kind.eq_ignore_ascii_case("And") {
            "all_of"
        } else {
            "any_of"
        };
        if let Some(items) = params.get(key).and_then(Value::as_array) {
            for item in items {
                if let Some(item_obj) = item.as_object() {
                    scan_recognition_object(item_obj, node_name, out);
                }
            }
        }
    }
}

fn push_ocr_params(
    params: &serde_json::Map<String, Value>,
    node_name: &str,
    out: &mut Vec<PipelineOcrRef>,
) {
    let only_rec = params
        .get("only_rec")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let engine = params
        .get("engine")
        .and_then(Value::as_str)
        .unwrap_or("Default")
        .to_owned();
    let models: Vec<String> = match params.get("model") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => vec![String::new()],
    };
    for model in models {
        out.push(PipelineOcrRef {
            node_name: node_name.to_owned(),
            model_subdir: model.replace('\\', "/").trim_matches('/').to_owned(),
            only_rec,
            engine: engine.clone(),
        });
    }
}

/// Aggregate PPOCR model issues referenced by `pipeline_dir`, skipping `WeChatOCR` nodes.
/// Only folders that cannot serve their (detect vs only-rec) usage are returned.
pub fn summarize_bundle_ocr_issues(bundle_root: &Path, pipeline_dir: &Path) -> Vec<OcrModelCheck> {
    let mut grouped: BTreeMap<String, bool> = BTreeMap::new();
    for ocr_ref in scan_pipeline_ocr_refs(pipeline_dir) {
        if ocr_ref.engine.eq_ignore_ascii_case("WeChatOCR") {
            continue;
        }
        let requires_det = grouped.entry(ocr_ref.model_subdir).or_insert(false);
        if !ocr_ref.only_rec {
            *requires_det = true;
        }
    }

    let mut out = Vec::new();
    for (subdir, requires_det) in grouped {
        let check = inspect_ocr_model_dir(bundle_root, &subdir, requires_det);
        if !check.health.is_ok_for(check.requires_det) {
            out.push(check);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Zero-dependency native image file picker
// ---------------------------------------------------------------------------

/// Open the system file picker and return the chosen image path (`Ok(None)` when cancelled).
#[cfg(not(windows))]
pub fn pick_image_file_dialog() -> Result<Option<PathBuf>, String> {
    let zenity = std::process::Command::new("zenity")
        .arg("--file-selection")
        .arg("--title=选择截图文件")
        .arg("--file-filter=图片文件 | *.png *.jpg *.jpeg")
        .output();
    match zenity {
        Ok(out) => {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                return Ok(if picked.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(picked))
                });
            }
            // zenity exit code 1 means the user cancelled.
            return Ok(None);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("无法启动 zenity 文件选择器：{err}")),
    }

    let kdialog = std::process::Command::new("kdialog")
        .arg("--getopenfilename")
        .arg(".")
        .arg("*.png *.jpg *.jpeg")
        .output();
    match kdialog {
        Ok(out) => {
            if out.status.success() {
                let picked = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                return Ok(if picked.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(picked))
                });
            }
            Ok(None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(
            "未检测到系统文件选择器（zenity / kdialog），请直接将截图拖入窗口或粘贴路径。"
                .to_owned(),
        ),
        Err(err) => Err(format!("无法启动 kdialog 文件选择器：{err}")),
    }
}

/// Open the system file picker and return the chosen image path (`Ok(None)` when cancelled).
#[cfg(windows)]
pub fn pick_image_file_dialog() -> Result<Option<PathBuf>, String> {
    use std::ffi::OsString;
    use std::mem::size_of;
    use std::os::windows::ffi::OsStringExt;
    use std::ptr;

    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;

    /// `OPENFILENAMEW` from Windows SDK `commdlg.h`.
    #[repr(C)]
    #[allow(dead_code)] // field layout must mirror the SDK struct, not all fields are read
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: *mut core::ffi::c_void,
        h_instance: *mut core::ffi::c_void,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *const core::ffi::c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut core::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    #[cfg(target_pointer_width = "64")]
    const _: () = assert!(size_of::<OpenFileNameW>() == 152);

    #[link(name = "comdlg32")]
    #[allow(non_snake_case)] // Win32 export names
    unsafe extern "system" {
        fn GetOpenFileNameW(param: *mut OpenFileNameW) -> i32;
        fn CommDlgExtendedError() -> u32;
    }

    let filter: Vec<u16> = "图片文件 (*.png;*.jpg;*.jpeg)\0*.png;*.jpg;*.jpeg\0PNG (*.png)\0*.png\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "选择截图文件\0".encode_utf16().collect();
    let mut buffer = vec![0u16; 4096];

    let mut ofn = OpenFileNameW {
        l_struct_size: size_of::<OpenFileNameW>() as u32,
        hwnd_owner: ptr::null_mut(),
        h_instance: ptr::null_mut(),
        lpstr_filter: filter.as_ptr(),
        lpstr_custom_filter: ptr::null_mut(),
        n_max_cust_filter: 0,
        n_filter_index: 1,
        lpstr_file: buffer.as_mut_ptr(),
        n_max_file: buffer.len() as u32,
        lpstr_file_title: ptr::null_mut(),
        n_max_file_title: 0,
        lpstr_initial_dir: ptr::null(),
        lpstr_title: title.as_ptr(),
        flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        n_file_offset: 0,
        n_file_extension: 0,
        lpstr_def_ext: ptr::null(),
        l_cust_data: 0,
        lpfn_hook: ptr::null(),
        lp_template_name: ptr::null(),
        pv_reserved: ptr::null_mut(),
        dw_reserved: 0,
        flags_ex: 0,
    };

    // SAFETY: `ofn` is a fully initialised OPENFILENAMEW whose pointers stay alive for the call.
    let picked = unsafe { GetOpenFileNameW(&mut ofn) };
    if picked != 0 {
        let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        return Ok(Some(PathBuf::from(OsString::from_wide(&buffer[..len]))));
    }
    // SAFETY: plain FFI call without arguments.
    let code = unsafe { CommDlgExtendedError() };
    if code == 0 {
        Ok(None)
    } else {
        Err(format!("文件选择对话框出错（0x{code:04X}）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_accepts_subpaths_and_blocks_traversal() {
        assert_eq!(
            sanitize_relative_png_path("event\\start").unwrap(),
            "event/start.png"
        );
        assert_eq!(
            sanitize_relative_png_path("./daily/claim_all.png").unwrap(),
            "daily/claim_all.png"
        );
        assert!(sanitize_relative_png_path("../secret.png").is_err());
        assert!(sanitize_relative_png_path("/etc/passwd").is_err());
        assert!(sanitize_relative_png_path("C:\\temp\\a.png").is_err());
        assert!(sanitize_relative_png_path("   ").is_err());
        assert!(sanitize_relative_png_path("bad*name.png").is_err());
    }

    #[test]
    fn scales_rect_to_720p_short_side() {
        let r = PixelRect {
            x: 200,
            y: 400,
            width: 300,
            height: 120,
        };
        let scaled = r.scaled_to_short_side(2560, 1440, 720);
        assert_eq!(scaled.as_array(), [100, 200, 150, 60]);
    }

    #[test]
    fn saves_cropped_and_resized_png() {
        let dir = std::env::temp_dir().join(format!("maa5771-crop-{}", std::process::id()));
        let rgba = vec![200u8; 40 * 20 * 4];
        let rect = PixelRect {
            x: 4,
            y: 2,
            width: 20,
            height: 10,
        };
        let (rel, saved, w, h) =
            save_cropped_png(40, 20, &rgba, rect, &dir, "event/btn", Some(10)).unwrap();
        assert_eq!(rel, "event/btn.png");
        assert!(saved.is_file());
        assert_eq!((w, h), (10, 5));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scans_bundled_starter_pipeline_templates() {
        let bundle = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("resource")
            .join("base");
        let refs = scan_pipeline_template_refs(&[bundle]);
        let names: Vec<_> = refs.iter().map(|r| r.rel_path.as_str()).collect();
        assert!(names.contains(&"event/start.png"));
        assert!(names.contains(&"event/settlement.png"));
        assert!(names.contains(&"daily/claim_all.png"));
    }

    #[test]
    fn formats_valid_template_match_json() {
        let text = format_template_match_snippet(
            "MyBtn",
            "event/start.png",
            Some(PixelRect {
                x: 10,
                y: 20,
                width: 100,
                height: 40,
            }),
            0.82,
        );
        let parsed: Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(parsed["MyBtn"]["recognition"]["type"], "TemplateMatch");
        assert_eq!(
            parsed["MyBtn"]["recognition"]["param"]["template"],
            "event/start.png"
        );
        assert_eq!(
            parsed["MyBtn"]["recognition"]["param"]["roi"],
            serde_json::json!([10, 20, 100, 40])
        );
    }

    #[test]
    fn lists_debug_images_with_categories_and_limit() {
        let dir = std::env::temp_dir().join(format!("maa5771-dbg-imgs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("on_error")).unwrap();
        fs::create_dir_all(dir.join("vision")).unwrap();
        fs::write(dir.join("on_error/20260101_err.png"), b"png").unwrap();
        fs::write(dir.join("vision/20260102_draw.jpg"), b"jpg").unwrap();
        fs::write(dir.join("maa.log"), b"log").unwrap();

        let found = list_debug_images(&dir, 10);
        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .any(|e| e.category == "异常截图" && e.rel_path == "on_error/20260101_err.png")
        );
        assert!(
            found
                .iter()
                .any(|e| e.category == "识别绘制" && e.rel_path == "vision/20260102_draw.jpg")
        );

        let capped = list_debug_images(&dir, 1);
        assert_eq!(capped.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maa5771-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn blank_rgba(w: u32, h: u32, value: u8) -> Vec<u8> {
        vec![value; (w as usize) * (h as usize) * 4]
    }

    #[test]
    fn mask_editor_detects_existing_green_pixels() {
        let mut rgba = blank_rgba(8, 8, 9);
        let green = (2 * 8 + 3) * 4;
        rgba[green..green + 4].copy_from_slice(&[0, 255, 0, 255]);
        // Transparent green is not a mask key colour in MaaFramework.
        let transparent = (5 * 8 + 1) * 4;
        rgba[transparent..transparent + 4].copy_from_slice(&[0, 255, 0, 0]);

        let editor = TemplateMaskEditor::from_rgba(8, 8, rgba).unwrap();
        assert_eq!(editor.width(), 8);
        assert_eq!(editor.height(), 8);
        assert_eq!(editor.masked_pixel_count(), 1);
        assert!(editor.mask()[2 * 8 + 3]);
        assert!(!editor.mask()[5 * 8 + 1]);
        assert!(editor.has_mask());
        assert!(!editor.can_undo());
        assert!(!editor.can_redo());

        assert!(TemplateMaskEditor::from_rgba(0, 4, Vec::new()).is_err());
        assert!(TemplateMaskEditor::from_rgba(2, 2, vec![0u8; 4]).is_err());
    }

    #[test]
    fn mask_editor_crops_and_scales_before_masking() {
        let (w, h) = (40u32, 20u32);
        let mut rgba = blank_rgba(w, h, 0);
        for y in 0..8u32 {
            for x in 0..8u32 {
                let i = ((y * w + x) * 4) as usize;
                rgba[i..i + 4].copy_from_slice(&[0, 255, 0, 255]);
            }
        }
        let selection = PixelRect {
            x: 0,
            y: 0,
            width: 20,
            height: 10,
        };

        let unscaled = TemplateMaskEditor::from_cropped_rgba(&rgba, w, h, selection, None).unwrap();
        assert_eq!((unscaled.width(), unscaled.height()), (20, 10));
        assert_eq!(unscaled.masked_pixel_count(), 64);

        // Short side 20 -> 10 halves both dimensions.
        let scaled =
            TemplateMaskEditor::from_cropped_rgba(&rgba, w, h, selection, Some(10)).unwrap();
        assert_eq!((scaled.width(), scaled.height()), (10, 5));
        assert_eq!(scaled.base_rgba().len(), 10 * 5 * 4);
        assert!(
            scaled.masked_pixel_count() >= 4,
            "interior of the green block must survive resizing, got {}",
            scaled.masked_pixel_count()
        );
        for (idx, masked) in scaled.mask().iter().enumerate() {
            if *masked {
                let px = idx * 4;
                assert_eq!(&scaled.base_rgba()[px..px + 4], &[0, 255, 0, 255]);
            }
        }
        assert!(TemplateMaskEditor::from_cropped_rgba(&[], 0, 0, selection, None).is_err());
        assert!(TemplateMaskEditor::from_cropped_rgba(&rgba[..16], w, h, selection, None).is_err());
    }

    #[test]
    fn mask_editor_paint_line_has_no_gaps() {
        let mut editor = TemplateMaskEditor::from_rgba(24, 24, blank_rgba(24, 24, 128)).unwrap();
        editor.begin_stroke();
        assert!(editor.paint_line(0.0, 12.0, 23.0, 12.0, 0, true));
        editor.end_stroke();
        for x in 0..24usize {
            assert!(
                editor.mask()[12 * 24 + x],
                "fast drags must not skip pixel {x}"
            );
        }
        assert_eq!(editor.masked_pixel_count(), 24);
        assert!(editor.can_undo());
    }

    #[test]
    fn mask_editor_paints_and_erases_with_radius() {
        let mut editor = TemplateMaskEditor::from_rgba(5, 5, blank_rgba(5, 5, 0)).unwrap();
        editor.begin_stroke();
        assert!(editor.paint_point(2, 2, 1, true));
        assert!(!editor.paint_point(2, 2, 1, true));
        // Out-of-bounds painting is a no-op instead of panicking.
        assert!(!editor.paint_point(-4, -4, 1, true));
        editor.end_stroke();
        assert_eq!(editor.masked_pixel_count(), 5);

        editor.begin_stroke();
        assert!(editor.paint_point(2, 2, 0, false));
        editor.end_stroke();
        assert_eq!(editor.masked_pixel_count(), 4);

        editor.begin_stroke();
        editor.paint_point(2, 2, 10, false);
        editor.end_stroke();
        assert!(!editor.has_mask());
    }

    #[test]
    fn mask_editor_undo_redo_tracks_strokes() {
        let mut editor = TemplateMaskEditor::from_rgba(4, 4, blank_rgba(4, 4, 0)).unwrap();
        editor.begin_stroke();
        editor.paint_point(0, 0, 0, true);
        editor.end_stroke();
        assert_eq!(editor.masked_pixel_count(), 1);
        assert!(editor.can_undo());
        assert!(!editor.can_redo());

        editor.begin_stroke();
        editor.paint_point(3, 3, 0, true);
        editor.end_stroke();
        assert_eq!(editor.masked_pixel_count(), 2);

        // A stroke that changes nothing must not pollute the history.
        editor.begin_stroke();
        assert!(!editor.paint_point(3, 3, 0, true));
        editor.end_stroke();

        assert!(editor.undo());
        assert_eq!(editor.masked_pixel_count(), 1);
        assert!(editor.can_redo());
        assert!(editor.redo());
        assert_eq!(editor.masked_pixel_count(), 2);
        assert!(!editor.redo());
        assert!(editor.undo());
        assert!(editor.undo());
        assert_eq!(editor.masked_pixel_count(), 0);
        assert!(!editor.undo());
    }

    #[test]
    fn mask_editor_clear_and_invert_record_undo() {
        let mut editor = TemplateMaskEditor::from_rgba(2, 2, blank_rgba(2, 2, 0)).unwrap();
        assert!(!editor.clear_mask());
        assert!(editor.invert_mask());
        assert_eq!(editor.masked_pixel_count(), 4);
        assert!(editor.clear_mask());
        assert_eq!(editor.masked_pixel_count(), 0);
        assert!(!editor.clear_mask());
        assert!(editor.undo());
        assert_eq!(editor.masked_pixel_count(), 4);
        assert!(editor.undo());
        assert_eq!(editor.masked_pixel_count(), 0);
    }

    #[test]
    fn mask_editor_history_is_capped() {
        let mut editor = TemplateMaskEditor::from_rgba(2, 2, blank_rgba(2, 2, 0)).unwrap();
        for i in 0..(MAX_MASK_HISTORY + 6) {
            editor.begin_stroke();
            // Toggle the same pixel so every stroke is a real change.
            editor.paint_point(0, 0, 0, i % 2 == 0);
            editor.end_stroke();
        }
        let mut undos = 0usize;
        while editor.undo() {
            undos += 1;
        }
        assert_eq!(undos, MAX_MASK_HISTORY);
    }

    #[test]
    fn mask_export_stamps_exact_green_without_anti_aliasing() {
        let mut editor = TemplateMaskEditor::from_rgba(4, 4, blank_rgba(4, 4, 10)).unwrap();
        editor.begin_stroke();
        editor.paint_point(1, 2, 0, true);
        editor.end_stroke();

        let exported = editor.export_rgba();
        assert_eq!(exported.len(), 4 * 4 * 4);
        let masked = (2 * 4 + 1) * 4;
        assert_eq!(&exported[masked..masked + 4], &[0, 255, 0, 255]);
        assert_eq!(&exported[0..4], &[10, 10, 10, 10]);

        let preview = editor.preview_rgba();
        assert_eq!(preview.len(), exported.len());
        // (x=1, y=2) sits in an even checker cell -> bright green.
        assert_eq!(&preview[masked..masked + 3], &[0, 255, 0]);
        assert_eq!(preview[masked + 3], 255);
        assert_eq!(&preview[0..4], &[10, 10, 10, 10]);
    }

    #[test]
    fn saves_raw_rgba_png_round_trip() {
        let dir = temp_dir("mask-save");
        let mut rgba = blank_rgba(3, 2, 255);
        rgba[0..4].copy_from_slice(&[0, 255, 0, 255]);
        rgba[4..8].copy_from_slice(&[12, 34, 56, 255]);

        let (rel, saved, w, h) = save_rgba_png(&dir, "event/masked", 3, 2, &rgba).unwrap();
        assert_eq!(rel, "event/masked.png");
        assert_eq!((w, h), (3, 2));
        assert!(saved.is_file());

        let (lw, lh, loaded) = load_image_file(&saved).unwrap();
        assert_eq!((lw, lh), (3, 2));
        assert_eq!(&loaded[0..4], &[0, 255, 0, 255]);
        assert_eq!(&loaded[4..8], &[12, 34, 56, 255]);

        assert!(save_rgba_png(&dir, "../escape", 3, 2, &rgba).is_err());
        assert!(save_rgba_png(&dir, "ok", 3, 2, &rgba[..8]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn color_space_method_metadata_matches_schema_codes() {
        assert_eq!(ColorSpaceMethod::ALL.len(), 3);
        assert_eq!(ColorSpaceMethod::Rgb.cv_code(), 4);
        assert_eq!(ColorSpaceMethod::Hsv.cv_code(), 40);
        assert_eq!(ColorSpaceMethod::Gray.cv_code(), 6);
        assert_eq!(ColorSpaceMethod::from_cv_code(40), ColorSpaceMethod::Hsv);
        assert_eq!(ColorSpaceMethod::from_cv_code(6), ColorSpaceMethod::Gray);
        assert_eq!(ColorSpaceMethod::from_cv_code(9999), ColorSpaceMethod::Rgb);
        assert_eq!(ColorSpaceMethod::Rgb.label(), "RGB (4)");
        assert_eq!(ColorSpaceMethod::Hsv.label(), "HSV (40)");
        assert_eq!(ColorSpaceMethod::Gray.channel_names(), ["Y"]);
        assert_eq!(ColorSpaceMethod::Hsv.channel_max(), [179, 255, 255]);
        assert_eq!(ColorSpaceMethod::Rgb.default_tolerance(), vec![18, 18, 18]);
        assert_eq!(ColorSpaceMethod::Hsv.default_tolerance(), vec![10, 35, 35]);
        assert_eq!(ColorSpaceMethod::Gray.default_tolerance(), vec![18]);
    }

    #[test]
    fn opencv_conversions_match_reference_values() {
        assert_eq!(rgb_to_opencv_hsv(255, 0, 0), [0, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 255, 0), [60, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 0, 255), [120, 255, 255]);
        assert_eq!(rgb_to_opencv_hsv(0, 0, 0), [0, 0, 0]);
        assert_eq!(rgb_to_opencv_hsv(255, 255, 255), [0, 0, 255]);
        assert_eq!(rgb_to_opencv_hsv(128, 128, 128), [0, 0, 128]);

        assert_eq!(rgb_to_opencv_gray(0, 0, 0), 0);
        assert_eq!(rgb_to_opencv_gray(255, 255, 255), 255);
        assert_eq!(rgb_to_opencv_gray(255, 0, 0), 76);
        assert_eq!(rgb_to_opencv_gray(0, 255, 0), 150);

        assert_eq!(
            convert_rgb(10, 20, 30, ColorSpaceMethod::Rgb),
            vec![10, 20, 30]
        );
        assert_eq!(convert_rgb(0, 255, 0, ColorSpaceMethod::Gray), vec![150]);
        assert_eq!(
            convert_rgb(0, 0, 255, ColorSpaceMethod::Hsv),
            vec![120, 255, 255]
        );
    }

    #[test]
    fn color_tolerance_offsets_are_clamped_to_channel_range() {
        let (lower, upper) = apply_color_tolerance(
            ColorSpaceMethod::Rgb,
            &[200, 10, 255],
            &[255, 30, 255],
            &[18, 18, 18],
        );
        assert_eq!(lower, vec![182, 0, 237]);
        assert_eq!(upper, vec![255, 48, 255]);

        let (lower, upper) = apply_color_tolerance(
            ColorSpaceMethod::Hsv,
            &[60, 250, 250],
            &[60, 255, 255],
            &[10, 35, 35],
        );
        assert_eq!(lower, vec![50, 215, 215]);
        assert_eq!(upper, vec![70, 255, 255]);

        // Missing tolerance entries behave like zero tolerance.
        let (lower, upper) = apply_color_tolerance(ColorSpaceMethod::Gray, &[40], &[90], &[]);
        assert_eq!(lower, vec![40]);
        assert_eq!(upper, vec![90]);
    }

    #[test]
    fn samples_color_rect_with_clamping() {
        let (w, h) = (4u32, 4u32);
        let mut rgba = blank_rgba(w, h, 0);
        for (x, y, px) in [
            (1u32, 1u32, [200u8, 30, 30, 255]),
            (2u32, 1u32, [210u8, 40, 40, 255]),
        ] {
            let i = ((y * w + x) * 4) as usize;
            rgba[i..i + 4].copy_from_slice(&px);
        }

        // Requested rect overflows the 4x4 image and is clamped to 3x3.
        let rect = PixelRect {
            x: 1,
            y: 1,
            width: 10,
            height: 10,
        };
        let sample =
            sample_color_rect(&rgba, w, h, rect, ColorSpaceMethod::Rgb, &[18, 18, 18]).unwrap();
        assert_eq!(sample.method, ColorSpaceMethod::Rgb);
        assert_eq!(sample.sample_pixels, 9);
        assert_eq!(sample.min_channels, vec![0, 0, 0]);
        assert_eq!(sample.max_channels, vec![210, 40, 40]);
        assert_eq!(sample.lower, vec![0, 0, 0]);
        assert_eq!(sample.upper, vec![228, 58, 58]);
        assert_eq!(sample.mean_rgb, [46, 8, 8]);

        let single =
            sample_color_pixel(&rgba, w, h, 1, 1, ColorSpaceMethod::Rgb, &[5, 5, 5]).unwrap();
        assert_eq!(single.sample_pixels, 1);
        assert_eq!(single.lower, vec![195, 25, 25]);
        assert!(sample_color_pixel(&rgba, w, h, 9, 0, ColorSpaceMethod::Rgb, &[]).is_none());
        assert!(sample_color_rect(&rgba[..8], w, h, rect, ColorSpaceMethod::Rgb, &[]).is_none());
    }

    #[test]
    fn color_match_overlay_counts_and_scales() {
        let (w, h) = (10u32, 10u32);
        let mut rgba = blank_rgba(w, h, 0);
        for x in 2..7u32 {
            let i = ((3 * w + x) * 4) as usize;
            rgba[i..i + 3].copy_from_slice(&[250, 20, 20]);
            rgba[i + 3] = 255;
        }

        let preview = compute_color_match_overlay(
            &rgba,
            w,
            h,
            None,
            ColorSpaceMethod::Rgb,
            &[200, 0, 0],
            &[255, 60, 60],
            Some(20),
        )
        .unwrap();
        assert_eq!(preview.width, 10);
        assert_eq!(preview.height, 10);
        assert_eq!(preview.matched_pixels, 5);
        assert_eq!(preview.total_roi_pixels, 100);
        // Short side 10 -> 20 is a 2x upscale, so the pixel estimate grows 4x.
        assert_eq!(preview.scaled_matched_pixels, 20);
        assert_eq!(preview.suggested_count, 12);
        assert_eq!(preview.overlay_rgba.len(), 400);
        let hit = ((3 * w + 2) * 4) as usize;
        assert_eq!(&preview.overlay_rgba[hit..hit + 4], &[255, 56, 168, 175]);
        assert_eq!(&preview.overlay_rgba[0..4], &[0, 0, 0, 95]);
    }

    #[test]
    fn color_match_overlay_respects_roi_bounds() {
        let (w, h) = (10u32, 10u32);
        let mut rgba = blank_rgba(w, h, 0);
        for x in 2..7u32 {
            let i = ((3 * w + x) * 4) as usize;
            rgba[i..i + 3].copy_from_slice(&[250, 20, 20]);
            rgba[i + 3] = 255;
        }

        let roi = PixelRect {
            x: 2,
            y: 3,
            width: 5,
            height: 1,
        };
        let preview = compute_color_match_overlay(
            &rgba,
            w,
            h,
            Some(roi),
            ColorSpaceMethod::Rgb,
            &[200, 0, 0],
            &[255, 60, 60],
            None,
        )
        .unwrap();
        assert_eq!(preview.matched_pixels, 5);
        assert_eq!(preview.total_roi_pixels, 5);
        assert_eq!(preview.scaled_matched_pixels, 5);
        assert_eq!(preview.suggested_count, 3);
        // Everything outside the ROI stays fully transparent.
        assert_eq!(&preview.overlay_rgba[0..4], &[0, 0, 0, 0]);

        let empty = compute_color_match_overlay(
            &rgba,
            w,
            h,
            Some(roi),
            ColorSpaceMethod::Rgb,
            &[0, 200, 200],
            &[10, 255, 255],
            None,
        )
        .unwrap();
        assert_eq!(empty.matched_pixels, 0);
        assert_eq!(empty.scaled_matched_pixels, 0);
        assert_eq!(empty.suggested_count, 1);

        assert!(
            compute_color_match_overlay(&rgba, 0, 0, None, ColorSpaceMethod::Rgb, &[], &[], None)
                .is_none()
        );
        assert!(
            compute_color_match_overlay(
                &rgba[..8],
                w,
                h,
                None,
                ColorSpaceMethod::Rgb,
                &[],
                &[],
                None
            )
            .is_none()
        );
    }

    #[test]
    fn formats_valid_color_match_json() {
        let text = format_color_match_snippet(
            "RedDot",
            ColorSpaceMethod::Hsv,
            &[50, 200, 200],
            &[70, 255, 255],
            12,
            Some(PixelRect {
                x: 1,
                y: 2,
                width: 3,
                height: 4,
            }),
            true,
        );
        let parsed: Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(parsed["RedDot"]["recognition"]["type"], "ColorMatch");
        assert_eq!(parsed["RedDot"]["recognition"]["param"]["method"], 40);
        assert_eq!(
            parsed["RedDot"]["recognition"]["param"]["lower"],
            serde_json::json!([50, 200, 200])
        );
        assert_eq!(parsed["RedDot"]["recognition"]["param"]["count"], 12);
        assert_eq!(
            parsed["RedDot"]["recognition"]["param"]["roi"],
            serde_json::json!([1, 2, 3, 4])
        );
        assert_eq!(
            parsed["RedDot"]["recognition"]["param"]["connected"],
            Value::Bool(true)
        );

        let fallback = format_color_match_snippet(
            "   ",
            ColorSpaceMethod::Rgb,
            &[0, 0, 0],
            &[1, 1, 1],
            0,
            None,
            false,
        );
        let parsed: Value = serde_json::from_str(&fallback).expect("valid json");
        assert!(parsed.get("My_New_Node").is_some());
        assert_eq!(parsed["My_New_Node"]["recognition"]["param"]["count"], 1);
        assert!(
            parsed["My_New_Node"]["recognition"]["param"]
                .get("roi")
                .is_none()
        );
        assert!(
            parsed["My_New_Node"]["recognition"]["param"]
                .get("connected")
                .is_none()
        );
    }

    #[test]
    fn inspects_ocr_model_dirs() {
        let root = temp_dir("ocr-inspect");
        let base = root.join("model").join("ocr");

        let check = inspect_ocr_model_dir(&root, "", false);
        assert_eq!(check.health, OcrModelHealth::MissingDir);
        assert!(!check.invalid_path);
        assert!(check.missing_files.is_empty());
        assert!(!check.health.is_ok_for(false));
        assert_eq!(check.health.badge_label(), "目录缺失");

        fs::create_dir_all(&base).unwrap();
        let check = inspect_ocr_model_dir(&root, "", false);
        assert_eq!(check.health, OcrModelHealth::EmptyDir);
        assert!(!check.health.is_ok_for(false));

        fs::write(base.join("rec.onnx"), b"x").unwrap();
        let check = inspect_ocr_model_dir(&root, "", false);
        assert_eq!(check.health, OcrModelHealth::MissingFiles);
        assert_eq!(check.present_files, vec!["rec.onnx".to_owned()]);
        assert_eq!(check.missing_files, vec!["keys.txt".to_owned()]);
        assert!(check.summary_zh().contains("keys.txt"));

        fs::write(base.join("keys.txt"), b"k").unwrap();
        let check = inspect_ocr_model_dir(&root, "", false);
        assert_eq!(check.health, OcrModelHealth::OnlyRecReady);
        assert!(check.health.is_ok_for(false));
        assert!(!check.health.is_ok_for(true));
        assert!(check.missing_files.is_empty());
        assert!(check.summary_zh().contains("rec.onnx"));

        let with_det = inspect_ocr_model_dir(&root, "", true);
        assert_eq!(with_det.health, OcrModelHealth::OnlyRecReady);
        assert_eq!(with_det.missing_files, vec!["det.onnx".to_owned()]);
        assert!(with_det.summary_zh().contains("det.onnx"));

        fs::write(base.join("det.onnx"), b"d").unwrap();
        let check = inspect_ocr_model_dir(&root, "", true);
        assert_eq!(check.health, OcrModelHealth::Ready);
        assert!(check.health.is_ok_for(true));
        assert!(check.missing_files.is_empty());
        assert_eq!(check.present_files.len(), 3);
        assert_eq!(check.health.badge_label(), "模型完整");
        assert!(check.summary_zh().contains("完整"));

        let custom = base.join("v5").join("ppocr");
        fs::create_dir_all(&custom).unwrap();
        for name in ["rec.onnx", "keys.txt", "det.onnx"] {
            fs::write(custom.join(name), b"x").unwrap();
        }
        let check = inspect_ocr_model_dir(&root, "v5/ppocr", true);
        assert_eq!(check.health, OcrModelHealth::Ready);
        assert_eq!(check.model_subdir, "v5/ppocr");
        assert_eq!(check.dir, custom);

        let bad = inspect_ocr_model_dir(&root, "../evil", true);
        assert!(bad.invalid_path);
        assert_eq!(bad.health, OcrModelHealth::MissingDir);
        assert!(!bad.health.is_ok_for(true));
        assert!(bad.summary_zh().contains("合法"));

        let absolute = inspect_ocr_model_dir(&root, "/abs/path", false);
        assert!(absolute.invalid_path);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scans_pipeline_ocr_refs_across_syntaxes() {
        let dir = temp_dir("ocr-scan");
        let pipe = dir.join("pipeline");
        fs::create_dir_all(pipe.join("nested")).unwrap();

        fs::write(
            pipe.join("v1.json"),
            serde_json::json!({
                "V1_Node": { "recognition": "OCR", "model": "v1models", "only_rec": true },
                "Plain_Node": { "recognition": "TemplateMatch", "template": "a.png" }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            pipe.join("nested/v2.json"),
            serde_json::json!({
                "V2_Node": { "recognition": { "type": "OCR", "param": { "model": "v2models" } } },
                "WeChat_Node": { "recognition": { "type": "OCR", "param": { "engine": "WeChatOCR", "only_rec": false } } }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            pipe.join("inline.json"),
            serde_json::json!({
                "And_Node": { "recognition": { "type": "And", "param": { "all_of": [
                    { "type": "OCR", "param": { "model": "andmodel", "only_rec": false } },
                    "SomeOtherNode"
                ] } } },
                "Or_Node": { "recognition": { "type": "Or", "param": { "any_of": [
                    { "recognition": "OCR", "model": "ormodel", "only_rec": true }
                ] } } }
            })
            .to_string(),
        )
        .unwrap();

        let refs = scan_pipeline_ocr_refs(&pipe);
        assert_eq!(refs.len(), 5, "refs: {refs:?}");
        let find = |node: &str| {
            refs.iter()
                .find(|r| r.node_name == node)
                .unwrap_or_else(|| panic!("missing {node}"))
        };
        assert_eq!(find("V1_Node").model_subdir, "v1models");
        assert!(find("V1_Node").only_rec);
        assert_eq!(find("V1_Node").engine, "Default");
        assert_eq!(find("V2_Node").model_subdir, "v2models");
        assert!(!find("V2_Node").only_rec);
        assert_eq!(find("WeChat_Node").engine, "WeChatOCR");
        assert!(find("WeChat_Node").model_subdir.is_empty());
        assert_eq!(find("And_Node").model_subdir, "andmodel");
        assert_eq!(find("Or_Node").model_subdir, "ormodel");
        assert!(find("Or_Node").only_rec);

        assert!(scan_pipeline_ocr_refs(&dir.join("missing")).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn summarizes_only_broken_ocr_models() {
        let root = temp_dir("ocr-summary");
        let pipe = root.join("pipeline");
        fs::create_dir_all(&pipe).unwrap();
        fs::write(
            pipe.join("nodes.json"),
            serde_json::json!({
                "OnlyRec": { "recognition": { "type": "OCR", "param": { "model": "rec_only", "only_rec": true } } },
                "NeedsDet": { "recognition": { "type": "OCR", "param": { "model": "needs_det" } } },
                "WeChat": { "recognition": { "type": "OCR", "param": { "engine": "WeChatOCR" } } }
            })
            .to_string(),
        )
        .unwrap();

        let rec_only = root.join("model").join("ocr").join("rec_only");
        fs::create_dir_all(&rec_only).unwrap();
        fs::write(rec_only.join("rec.onnx"), b"r").unwrap();
        fs::write(rec_only.join("keys.txt"), b"k").unwrap();

        let issues = summarize_bundle_ocr_issues(&root, &pipe);
        assert_eq!(issues.len(), 1, "issues: {issues:?}");
        assert_eq!(issues[0].model_subdir, "needs_det");
        assert!(issues[0].requires_det);
        assert_eq!(issues[0].health, OcrModelHealth::MissingDir);

        // The rec-only folder becomes broken as soon as a node needs detection.
        fs::write(
            pipe.join("extra.json"),
            serde_json::json!({
                "RecOnlyButDet": { "recognition": { "type": "OCR", "param": { "model": "rec_only", "only_rec": false } } }
            })
            .to_string(),
        )
        .unwrap();
        let issues = summarize_bundle_ocr_issues(&root, &pipe);
        assert_eq!(issues.len(), 2, "issues: {issues:?}");
        let rec_only_check = issues
            .iter()
            .find(|c| c.model_subdir == "rec_only")
            .expect("rec_only issue");
        assert_eq!(rec_only_check.health, OcrModelHealth::OnlyRecReady);
        assert!(rec_only_check.requires_det);
        assert_eq!(rec_only_check.missing_files, vec!["det.onnx".to_owned()]);

        let _ = fs::remove_dir_all(&root);
    }
}
