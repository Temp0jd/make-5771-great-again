//! Lightweight screenshot template cropper, ROI converter, and pipeline image scanner.
//!
//! Keeps template capture built directly into the runner shell while leaving full
//! node-graph authoring to external standard tools (VS Code / MaaPipelineEditor).

use std::collections::BTreeSet;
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
}
