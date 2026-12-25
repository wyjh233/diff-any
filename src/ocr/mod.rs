pub mod cache;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use anyhow::{Context as _, Result, anyhow, bail};
use image::{DynamicImage, GenericImageView as _, Rgb, RgbImage, imageops::FilterType};
use ort::ep;
use ort::session::Session;
use ort::value::Tensor;
use serde::{Deserialize, Serialize};

use crate::doc::NormRect;
use crate::doc::layout::{PositionedItem, reorder_reading_order_xy_cut};

/// OCR 识别出的单个字符及其在页面上的归一化边界框。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrChar {
    pub ch: char,
    pub rect: NormRect,
}

/// OCR 识别出的一行文本。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub rect: NormRect,
    pub chars: Vec<OcrChar>,
}

impl PositionedItem for OcrLine {
    fn item_rect(&self) -> NormRect {
        self.rect
    }
}

/// 当前 OCR 运行时状态信息（供状态栏与模型管理器展示）。
#[derive(Debug, Clone)]
pub struct OcrStatus {
    pub available: bool,
    pub model_name: String,
    pub provider: String,
    pub detail: String,
}

impl OcrStatus {
    pub fn localized_detail(&self, lang: crate::i18n::Lang) -> String {
        if self.available {
            match lang {
                crate::i18n::Lang::Zh => format!("OCR 就绪：{} ({})", self.model_name, self.provider),
                crate::i18n::Lang::En => format!("OCR Ready: {} ({})", self.model_name, self.provider),
            }
        } else {
            self.detail.clone()
        }
    }
}

#[derive(Debug, Clone)]
struct DetectedBox {
    rect: NormRect,
    /// 连通域中心（归一化坐标 0..1）
    cx: f32,
    cy: f32,
    /// 旋转框主轴宽与高（归一化尺度）
    rot_w: f32,
    rot_h: f32,
    /// 主轴相对水平轴倾角（弧度，范围约 -pi/2..pi/2）
    angle_rad: f32,
}

impl PositionedItem for DetectedBox {
    fn item_rect(&self) -> NormRect {
        self.rect
    }
}

struct OcrEngineInner {
    det_session: Session,
    rec_session: Session,
    dict: Vec<String>,
    model_name: String,
    model_id: String,
    provider: String,
}

#[derive(Debug, Clone)]
pub struct ModelPaths {
    pub det: PathBuf,
    pub rec: PathBuf,
    pub dict: PathBuf,
    pub model_id: String,
    pub model_name: String,
}

static OCR_SINGLETON: LazyLock<Mutex<Option<Result<OcrEngineInner, String>>>> =
    LazyLock::new(|| Mutex::new(None));
static PREFERRED_MODEL_ID: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

/// 查询本地 OCR 模型与运行库是否就绪（不强制触发加载）。
pub fn probe_ocr_status() -> OcrStatus {
    if let Ok(guard) = OCR_SINGLETON.lock() {
        if let Some(state) = guard.as_ref() {
            return match state {
                Ok(engine) => OcrStatus {
                    available: true,
                    model_name: engine.model_name.clone(),
                    provider: engine.provider.clone(),
                    detail: format!("OCR 就绪：{} ({})", engine.model_name, engine.provider),
                },
                Err(err) => OcrStatus {
                    available: false,
                    model_name: String::new(),
                    provider: String::new(),
                    detail: format!("OCR 不可用：{err}"),
                },
            };
        }
    }

    let ort_ok = locate_ort_library().is_some();
    let preferred = PREFERRED_MODEL_ID.lock().ok().and_then(|g| g.clone());
    let model_info = locate_ocr_models(preferred.as_deref());
    match (ort_ok, model_info) {
        (true, Some(m)) => {
            let provider = if cfg!(target_os = "windows") {
                "DirectML GPU / CPU"
            } else if cfg!(target_os = "macos") {
                "CoreML / CPU"
            } else {
                "CPU"
            };
            OcrStatus {
                available: true,
                model_name: m.model_name.clone(),
                provider: provider.to_string(),
                detail: format!("OCR 就绪：{} ({provider})", m.model_name),
            }
        }
        (false, _) => OcrStatus {
            available: false,
            model_name: String::new(),
            provider: String::new(),
            detail: "未找到 ONNX Runtime 动态库（onnxruntime.dll / libonnxruntime.so / .dylib）"
                .to_string(),
        },
        (true, None) => OcrStatus {
            available: false,
            model_name: String::new(),
            provider: String::new(),
            detail: "未找到 models/ 目录下的 PP-OCR ONNX 模型文件".to_string(),
        },
    }
}

/// 返回当前生效或即将使用的模型标识（供磁盘缓存键使用）。
pub fn active_model_cache_key() -> String {
    if let Ok(guard) = OCR_SINGLETON.lock() {
        if let Some(Ok(engine)) = guard.as_ref() {
            return engine.model_id.clone();
        }
    }
    let preferred = PREFERRED_MODEL_ID.lock().ok().and_then(|g| g.clone());
    locate_ocr_models(preferred.as_deref())
        .map(|m| m.model_id)
        .unwrap_or_else(|| "ppocr_default".to_string())
}

/// 切换优先使用的模型 ID（如 `"ppocr_v6_small"` / `"ppocr_v6_medium"` / `"ppocr_v6_tiny"`）并重置单例以热生效。
pub fn select_model_and_reload(model_id: Option<String>) -> OcrStatus {
    if let Ok(mut pref) = PREFERRED_MODEL_ID.lock() {
        *pref = model_id;
    }
    if let Ok(mut guard) = OCR_SINGLETON.lock() {
        *guard = None;
    }
    probe_ocr_status()
}

/// 对任意图像执行 PP-OCRv6 识别（带本地 SHA-256 磁盘缓存加速）。
pub fn recognize_image_cached(
    image: &DynamicImage,
    doc_hash: &str,
    page_index: usize,
    use_cache: bool,
) -> Result<Vec<OcrLine>> {
    let model_key = active_model_cache_key();
    if use_cache && !doc_hash.is_empty() {
        if let Some(cached) = cache::load_cached_page(doc_hash, page_index, &model_key) {
            return Ok(cached);
        }
    }
    let lines = recognize_image(image)?;
    if use_cache && !doc_hash.is_empty() && !lines.is_empty() {
        let actual_key = active_model_cache_key();
        cache::save_cached_page(doc_hash, page_index, &actual_key, &lines);
    }
    Ok(lines)
}

/// 对任意 RGB/RGBA 图像执行 PP-OCRv6 文本检测、方向自校准、倾斜纠偏与批量逐字识别。
pub fn recognize_image(image: &DynamicImage) -> Result<Vec<OcrLine>> {
    let mut guard = OCR_SINGLETON
        .lock()
        .map_err(|_| anyhow!("OCR 引擎锁已损坏"))?;

    if guard.is_none() {
        let preferred = PREFERRED_MODEL_ID.lock().ok().and_then(|g| g.clone());
        let init_res = init_ocr_engine(preferred.as_deref()).map_err(|e| format!("{e:#}"));
        *guard = Some(init_res);
    }

    let engine = match guard.as_mut().unwrap() {
        Ok(engine) => engine,
        Err(msg) => bail!("OCR 初始化失败: {msg}"),
    };

    engine.recognize_with_orientation(image)
}

fn init_ocr_engine(preferred_id: Option<&str>) -> Result<OcrEngineInner> {
    let ort_path = locate_ort_library().ok_or_else(|| {
        anyhow!("未找到 ONNX Runtime 动态库（请确保 onnxruntime.dll / libonnxruntime.so / .dylib 位于程序目录或 runtime/ 下）")
    })?;
    let models = locate_ocr_models(preferred_id).ok_or_else(|| {
        anyhow!("未找到 PP-OCR 模型文件（请确保 models/ 下存在 det.onnx、rec.onnx 与字典 yml/txt）")
    })?;

    let env = ort::init_from(&ort_path)
        .map_err(|e| anyhow!("加载 ONNX Runtime ({}) 失败: {e}", ort_path.display()))?
        .with_name("diff-any-ocr")
        .build()
        .map_err(|e| anyhow!("初始化 ONNX Runtime 环境失败: {e}"))?;

    let dict = load_character_dict(&models.dict)
        .with_context(|| format!("读取 OCR 字典失败: {}", models.dict.display()))?;
    if dict.is_empty() {
        bail!("OCR 字典为空: {}", models.dict.display());
    }

    let (det_session, det_provider) = create_session(&env, &models.det)?;
    let (rec_session, rec_provider) = create_session(&env, &models.rec)?;
    let provider = if det_provider == rec_provider {
        det_provider
    } else {
        format!("{det_provider}/{rec_provider}")
    };

    Ok(OcrEngineInner {
        det_session,
        rec_session,
        dict,
        model_name: models.model_name,
        model_id: models.model_id,
        provider,
    })
}

fn create_session(
    env: &ort::environment::Environment,
    model_path: &Path,
) -> Result<(Session, String)> {
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 8))
        .unwrap_or(4);

    #[cfg(target_os = "windows")]
    {
        // Windows 优先尝试 DirectML GPU 加速（支持 NVIDIA / AMD / Intel 显卡），失败自动回退 CPU。
        let dml_attempt: Result<Session> = (|| {
            let mut builder = Session::builder(env)
                .map_err(|e| anyhow!("{e}"))?
                .with_intra_threads(threads)
                .map_err(|e| anyhow!("{e}"))?
                .with_execution_providers([
                    ep::DirectML::default().build(),
                    ep::CPU::default().build(),
                ])
                .map_err(|e| anyhow!("{e}"))?;
            builder
                .commit_from_file(model_path)
                .map_err(|e| anyhow!("{e}"))
        })();

        if let Ok(session) = dml_attempt {
            return Ok((session, "DirectML GPU".to_string()));
        }
    }

    #[cfg(target_os = "macos")]
    {
        // macOS (Apple Silicon / Intel) 优先尝试 CoreML (Neural Engine + GPU)，失败回退 CPU。
        let coreml_attempt: Result<Session> = (|| {
            let mut builder = Session::builder(env)
                .map_err(|e| anyhow!("{e}"))?
                .with_intra_threads(threads)
                .map_err(|e| anyhow!("{e}"))?
                .with_execution_providers([
                    ep::CoreML::default()
                        .with_compute_units(ep::coreml::ComputeUnits::CPUAndNeuralEngine)
                        .build(),
                    ep::CPU::default().build(),
                ])
                .map_err(|e| anyhow!("{e}"))?;
            builder
                .commit_from_file(model_path)
                .map_err(|e| anyhow!("{e}"))
        })();

        if let Ok(session) = coreml_attempt {
            return Ok((session, "CoreML".to_string()));
        }
    }

    let session = Session::builder(env)
        .map_err(|e| anyhow!("创建 ONNX 会话失败: {e}"))?
        .with_intra_threads(threads)
        .map_err(|e| anyhow!("设置 ONNX 线程数失败: {e}"))?
        .with_execution_providers([ep::CPU::default().build()])
        .map_err(|e| anyhow!("配置 CPU 执行后端失败: {e}"))?
        .commit_from_file(model_path)
        .map_err(|e| anyhow!("加载 ONNX 模型 {} 失败: {e}", model_path.display()))?;

    Ok((session, "CPU".to_string()))
}

pub fn candidate_search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
            if let Some(grand) = parent.parent() {
                dirs.push(grand.to_path_buf());
                if let Some(great) = grand.parent() {
                    dirs.push(great.to_path_buf());
                }
            }
        }
    }
    // 用户应用数据目录（应用内模型管理器下载的模型存放于此）
    if let Some(data_dir) = dirs::data_local_dir() {
        let app_dir = data_dir.join("diff-any");
        if !dirs.contains(&app_dir) {
            dirs.push(app_dir);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if !dirs.contains(&cwd) {
            dirs.push(cwd);
        }
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if !dirs.contains(&manifest_dir) {
        dirs.push(manifest_dir);
    }
    dirs
}

pub fn user_models_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("DIFF_ANY_MODELS_DIR") {
        return PathBuf::from(env_dir);
    }
    // 若程序同目录已存在可写 models/，优先复用，方便便携版管理
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join("models");
            if sibling.is_dir() {
                return sibling;
            }
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("diff-any")
        .join("models")
}

pub fn locate_ort_library() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }

    let lib_names: &[&str] = if cfg!(target_os = "windows") {
        &["onnxruntime.dll"]
    } else if cfg!(target_os = "macos") {
        &["libonnxruntime.dylib"]
    } else {
        &["libonnxruntime.so"]
    };

    let subdirs: &[&str] = if cfg!(target_os = "windows") {
        &["", "runtime/windows", "lib"]
    } else if cfg!(target_os = "macos") {
        &["", "runtime/macos", "lib"]
    } else {
        &["", "runtime/linux", "lib"]
    };

    for base in candidate_search_dirs() {
        for sub in subdirs {
            let dir = if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            };
            for name in lib_names {
                let path = dir.join(name);
                if path.is_file() {
                    return Some(path);
                }
            }
        }
    }

    None
}

/// 扫描所有候选 `models/` 目录，返回已安装的完整模型套件列表。
pub fn discover_installed_models() -> Vec<ModelPaths> {
    let mut model_dirs = Vec::new();
    if let Ok(env_dir) = std::env::var("DIFF_ANY_MODELS_DIR") {
        model_dirs.push(PathBuf::from(env_dir));
    }
    for base in candidate_search_dirs() {
        let p = base.join("models");
        if !model_dirs.contains(&p) {
            model_dirs.push(p);
        }
    }

    let presets: &[(&str, &str, &str)] = &[
        ("ppocr_v6_medium", "PP-OCRv6 Medium", "v6_medium"),
        ("ppocr_v6_small", "PP-OCRv6 Small", "v6_small"),
        ("ppocr_v6_tiny", "PP-OCRv6 Tiny", "v6_tiny"),
        ("ppocr_v5", "PP-OCRv5", "v5"),
    ];

    let mut found = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    for dir in model_dirs {
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();

        for &(id, label, key) in presets {
            if seen_ids.contains(id) {
                continue;
            }
            let det = find_file_matching(&files, &[&format!("{key}_det")], &[".onnx"]);
            let rec = find_file_matching(&files, &[&format!("{key}_rec")], &[".onnx"]);
            let dict = find_file_matching(
                &files,
                &[&format!("{key}_rec"), "rec", "inference", "dict", "keys"],
                &[".yml", ".yaml", ".txt"],
            );
            if let (Some(det), Some(rec), Some(dict)) = (det, rec, dict) {
                seen_ids.insert(id.to_string());
                found.push(ModelPaths {
                    det,
                    rec,
                    dict,
                    model_id: id.to_string(),
                    model_name: label.to_string(),
                });
            }
        }

        // 兜底发现自定义命名的 det/rec 模型
        if found.is_empty() {
            let det = find_file_matching(&files, &["det"], &[".onnx"]);
            let rec = find_file_matching(&files, &["rec"], &[".onnx"]);
            let dict = find_file_matching(&files, &["rec", "inference", "dict", "keys"], &[".yml", ".yaml", ".txt"]);
            if let (Some(det), Some(rec), Some(dict)) = (det, rec, dict) {
                let rec_name = rec
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("custom")
                    .to_string();
                found.push(ModelPaths {
                    det,
                    rec,
                    dict,
                    model_id: rec_name.clone(),
                    model_name: rec_name,
                });
            }
        }
    }

    found
}

fn locate_ocr_models(preferred_id: Option<&str>) -> Option<ModelPaths> {
    let installed = discover_installed_models();
    if let Some(pref) = preferred_id {
        if let Some(m) = installed.iter().find(|m| m.model_id == pref) {
            return Some(m.clone());
        }
    }
    // 默认优先选择 Small（平衡速度与精度），其次 Medium、Tiny、其它
    for pref in ["ppocr_v6_small", "ppocr_v6_medium", "ppocr_v6_tiny", "ppocr_v5"] {
        if let Some(m) = installed.iter().find(|m| m.model_id == pref) {
            return Some(m.clone());
        }
    }
    installed.into_iter().next()
}

fn find_file_matching(files: &[PathBuf], patterns: &[&str], exts: &[&str]) -> Option<PathBuf> {
    for pat in patterns {
        if let Some(found) = files.iter().find(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            let ext_ok = exts.iter().any(|e| name.ends_with(e));
            ext_ok && name.contains(pat)
        }) {
            return Some(found.clone());
        }
    }
    None
}

#[derive(Deserialize)]
struct InferenceYml {
    #[serde(rename = "PostProcess")]
    post_process: Option<PostProcessYml>,
}

#[derive(Deserialize)]
struct PostProcessYml {
    character_dict: Option<Vec<String>>,
}

fn load_character_dict(path: &Path) -> Result<Vec<String>> {
    let raw = std::fs::read_to_string(path)?;
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    if ext == "yml" || ext == "yaml" {
        let parsed: InferenceYml = serde_saphyr::from_str(&raw)
            .map_err(|e| anyhow!("解析 YAML 字典失败: {e}"))?;
        if let Some(dict) = parsed.post_process.and_then(|p| p.character_dict) {
            return Ok(dict);
        }
        bail!("YAML 文件中未找到 PostProcess.character_dict");
    }

    let dict: Vec<String> = raw
        .lines()
        .map(|l| l.trim_end_matches('\r').to_string())
        .filter(|l| !l.is_empty())
        .collect();
    Ok(dict)
}

struct PreparedCrop {
    orig_index: usize,
    det_box: DetectedBox,
    crop_norm_x: f32,
    crop_norm_y: f32,
    crop_norm_w: f32,
    crop_norm_h: f32,
    resized: RgbImage,
    rec_w: u32,
}

impl OcrEngineInner {
    /// 带方向自校准（0° / 90° / 180° / 270°）与整页倾斜纠偏（±35° Deskew）的整页识别：
    /// 常规正置文档只运行 1 次，零额外开销；检测到整页倾斜或旋转扫描件时自动全局纠偏并还原原图坐标。
    fn recognize_with_orientation(&mut self, image: &DynamicImage) -> Result<Vec<OcrLine>> {
        let rgb = image.to_rgb8();
        let (orig_w, orig_h) = rgb.dimensions();
        if orig_w < 8 || orig_h < 8 {
            return Ok(Vec::new());
        }

        let boxes0 = self.detect_text_boxes(&rgb)?;
        if boxes0.is_empty() {
            return Ok(Vec::new());
        }

        // 1. 优先检测小角度倾斜扫描件（例如手机斜拍或扫描仪进纸歪斜 2°~35°）：
        //    统计长文本行的中位数倾角；若多数行倾角一致，整页反向旋转纠偏一次即可获得与正置扫描件同等 100% 精度！
        if let Some(skew_rad) = estimate_page_skew_angle(&boxes0) {
            let (deskewed, inv_meta) = rotate_rgb_arbitrary(&rgb, -skew_rad);
            if let Ok(d_boxes) = self.detect_text_boxes(&deskewed) {
                if !d_boxes.is_empty() {
                    if let Ok((mut d_lines, d_conf)) = self.recognize_boxes_batched(&deskewed, &d_boxes) {
                        if d_conf >= 0.55 && !d_lines.is_empty() {
                            d_lines = reorder_reading_order_xy_cut(d_lines);
                            for line in &mut d_lines {
                                line.rect = unrotate_arbitrary_norm_rect(line.rect, &inv_meta);
                                for ch in &mut line.chars {
                                    ch.rect = unrotate_arbitrary_norm_rect(ch.rect, &inv_meta);
                                }
                            }
                            return Ok(d_lines);
                        }
                    }
                }
            }
        }

        // 2. 统计是否大部分文本框呈竖长条（高度显著大于宽度），提示整页被旋转了 90° / 270°
        let vertical_boxes = boxes0.iter().filter(|b| b.rect.h > b.rect.w * 1.65).count();
        let likely_90_or_270 = boxes0.len() >= 3 && vertical_boxes * 2 > boxes0.len();

        let (lines0, conf0) = if likely_90_or_270 {
            (Vec::new(), 0.0f32)
        } else {
            self.recognize_boxes_batched(&rgb, &boxes0)?
        };

        // 常规正置页面高置信度直接返回
        if !likely_90_or_270 && !lines0.is_empty() && conf0 >= 0.62 {
            return Ok(reorder_reading_order_xy_cut(lines0));
        }

        let candidate_angles: &[u16] = if likely_90_or_270 {
            &[90, 270]
        } else {
            &[180]
        };

        let mut best_lines = lines0;
        let mut best_score = conf0 * (best_lines.len().min(12) as f32).max(1.0);

        for &deg in candidate_angles {
            let rotated = match deg {
                90 => image::imageops::rotate90(&rgb),
                180 => image::imageops::rotate180(&rgb),
                270 => image::imageops::rotate270(&rgb),
                _ => continue,
            };
            let Ok(rot_boxes) = self.detect_text_boxes(&rotated) else {
                continue;
            };
            if rot_boxes.is_empty() {
                continue;
            }
            let Ok((mut rot_lines, rot_conf)) = self.recognize_boxes_batched(&rotated, &rot_boxes)
            else {
                continue;
            };
            let score = rot_conf * (rot_lines.len().min(12) as f32).max(1.0);
            if rot_conf > conf0 + 0.12 && score > best_score {
                // 先在正置坐标系中按多栏阅读顺序排序，再把坐标映射回原图坐标系
                rot_lines = reorder_reading_order_xy_cut(rot_lines);
                for line in &mut rot_lines {
                    line.rect = unrotate_norm_rect(line.rect, deg);
                    for ch in &mut line.chars {
                        ch.rect = unrotate_norm_rect(ch.rect, deg);
                    }
                }
                best_score = score;
                best_lines = rot_lines;
            }
        }

        if likely_90_or_270 && best_lines.is_empty() {
            let (fallback, _) = self.recognize_boxes_batched(&rgb, &boxes0)?;
            return Ok(reorder_reading_order_xy_cut(fallback));
        }

        Ok(best_lines)
    }

    fn detect_text_boxes(&mut self, rgb: &RgbImage) -> Result<Vec<DetectedBox>> {
        let (orig_w, orig_h) = rgb.dimensions();
        let max_side = 1536.0f32;
        let ratio = if (orig_w.max(orig_h) as f32) > max_side {
            max_side / (orig_w.max(orig_h) as f32)
        } else {
            1.0
        };

        let target_w = (((orig_w as f32 * ratio) / 32.0).round() as u32 * 32).max(32);
        let target_h = (((orig_h as f32 * ratio) / 32.0).round() as u32 * 32).max(32);

        let resized = if target_w != orig_w || target_h != orig_h {
            image::imageops::resize(rgb, target_w, target_h, FilterType::Triangle)
        } else {
            rgb.clone()
        };

        let w = target_w as usize;
        let h = target_h as usize;
        let plane = w * h;
        let mut input = vec![0.0f32; 3 * plane];

        // PP-OCRv6 DET 预处理：BGR 顺序 + ImageNet 均值方差归一化
        let mean = [0.485f32, 0.456f32, 0.406f32];
        let std = [0.229f32, 0.224f32, 0.225f32];

        for y in 0..h {
            for x in 0..w {
                let p = resized.get_pixel(x as u32, y as u32);
                let idx = y * w + x;
                let b = p[2] as f32 / 255.0;
                let g = p[1] as f32 / 255.0;
                let r = p[0] as f32 / 255.0;
                input[idx] = (b - mean[0]) / std[0];
                input[plane + idx] = (g - mean[1]) / std[1];
                input[2 * plane + idx] = (r - mean[2]) / std[2];
            }
        }

        let tensor = Tensor::from_array(([1usize, 3, h, w], input))
            .map_err(|e| anyhow!("构建 DET 输入张量失败: {e}"))?;
        let outputs = self
            .det_session
            .run(ort::inputs![tensor])
            .map_err(|e| anyhow!("运行 PP-OCR 检测模型失败: {e}"))?;

        let (shape, probs) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("提取 DET 输出张量失败: {e}"))?;

        let map_h = shape[shape.len() - 2] as usize;
        let map_w = shape[shape.len() - 1] as usize;

        let boxes = db_postprocess(probs, map_w, map_h, orig_w as f32, orig_h as f32, 0.20, 0.45, 1.4);
        Ok(reorder_reading_order_xy_cut(boxes))
    }

    /// 动态 Batch（按宽高比排序分组，每批最多 8 条）REC 批量推理：
    /// 倾斜超过 2.5° 的文本行先经双线性仿射纠偏裁剪再送入识别，兼顾高精度与高吞吐。
    fn recognize_boxes_batched(
        &mut self,
        rgb: &RgbImage,
        boxes: &[DetectedBox],
    ) -> Result<(Vec<OcrLine>, f32)> {
        let (orig_w, orig_h) = rgb.dimensions();
        let rec_h = 48u32;

        let mut prepared: Vec<PreparedCrop> = Vec::with_capacity(boxes.len());
        for (orig_index, det_box) in boxes.iter().enumerate() {
            if let Some(prep) = prepare_crop(rgb, orig_w, orig_h, orig_index, det_box, rec_h) {
                prepared.push(prep);
            }
        }

        if prepared.is_empty() {
            return Ok((Vec::new(), 0.0));
        }

        // 按裁剪后宽度排序，同批次 padding 浪费最小
        prepared.sort_by_key(|p| p.rec_w);

        const BATCH_SIZE: usize = 8;
        let mut results: Vec<Option<(OcrLine, f32)>> = vec![None; boxes.len()];

        for chunk in prepared.chunks(BATCH_SIZE) {
            match self.run_rec_batch(chunk, rec_h) {
                Ok(decoded_chunk) => {
                    for (prep, decoded) in chunk.iter().zip(decoded_chunk) {
                        results[prep.orig_index] = decoded;
                    }
                }
                Err(_) => {
                    // 某些自定义模型仅支持固定 batch=1 时自动逐条回退
                    for prep in chunk {
                        if let Ok(mut single) = self.run_rec_batch(std::slice::from_ref(prep), rec_h) {
                            results[prep.orig_index] = single.pop().flatten();
                        }
                    }
                }
            }
        }

        let mut lines = Vec::new();
        let mut conf_sum = 0.0f32;
        for item in results.into_iter().flatten() {
            conf_sum += item.1;
            lines.push(item.0);
        }
        let avg_conf = if lines.is_empty() {
            0.0
        } else {
            conf_sum / lines.len() as f32
        };

        Ok((lines, avg_conf))
    }

    fn run_rec_batch(
        &mut self,
        batch: &[PreparedCrop],
        rec_h: u32,
    ) -> Result<Vec<Option<(OcrLine, f32)>>> {
        let b_size = batch.len();
        let h = rec_h as usize;
        let max_w = batch
            .iter()
            .map(|p| p.rec_w as usize)
            .max()
            .unwrap_or(16)
            .max(16);
        let plane = max_w * h;
        let sample_stride = 3 * plane;
        // 填充值 0.0 对应 PP-OCR 归一化 [-1, 1] 空间中的中性灰
        let mut input = vec![0.0f32; b_size * sample_stride];

        for (bi, prep) in batch.iter().enumerate() {
            let base = bi * sample_stride;
            let w = prep.rec_w as usize;
            for y in 0..h {
                for x in 0..w {
                    let p = prep.resized.get_pixel(x as u32, y as u32);
                    let idx = y * max_w + x;
                    input[base + idx] = (p[2] as f32 / 255.0 - 0.5) / 0.5;
                    input[base + plane + idx] = (p[1] as f32 / 255.0 - 0.5) / 0.5;
                    input[base + 2 * plane + idx] = (p[0] as f32 / 255.0 - 0.5) / 0.5;
                }
            }
        }

        let tensor = Tensor::from_array(([b_size, 3, h, max_w], input))
            .map_err(|e| anyhow!("构建 REC 批量张量失败: {e}"))?;
        let outputs = self
            .rec_session
            .run(ort::inputs![tensor])
            .map_err(|e| anyhow!("运行 PP-OCR 识别模型失败: {e}"))?;

        let (shape, logits) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| anyhow!("提取 REC 输出张量失败: {e}"))?;

        if shape.len() < 3 {
            return Ok(vec![None; b_size]);
        }
        let timesteps = shape[1] as usize;
        let num_classes = shape[2] as usize;
        if timesteps == 0 || num_classes == 0 {
            return Ok(vec![None; b_size]);
        }

        let mut decoded = Vec::with_capacity(b_size);
        let out_sample_stride = timesteps * num_classes;

        for (bi, prep) in batch.iter().enumerate() {
            let sample_logits = &logits[bi * out_sample_stride..(bi + 1) * out_sample_stride];
            let valid_ratio = (prep.rec_w as f32 / max_w as f32).clamp(0.05, 1.0);
            let valid_steps = ((timesteps as f32 * valid_ratio).ceil() as usize).clamp(1, timesteps);
            decoded.push(decode_ctc_sample(
                sample_logits,
                valid_steps,
                num_classes,
                &self.dict,
                prep,
            ));
        }

        Ok(decoded)
    }
}

fn prepare_crop(
    rgb: &RgbImage,
    orig_w: u32,
    orig_h: u32,
    orig_index: usize,
    det_box: &DetectedBox,
    rec_h: u32,
) -> Option<PreparedCrop> {
    let line_box = det_box.rect;
    let is_tilted = det_box.angle_rad.abs() > 2.5f32.to_radians()
        && det_box.angle_rad.abs() < 42.0f32.to_radians()
        && det_box.rot_w > det_box.rot_h * 1.4;

    let (cropped, crop_norm_x, crop_norm_y, crop_norm_w, crop_norm_h) = if is_tilted {
        // 倾斜文本行：执行双线性仿射旋转纠偏裁剪，显著提升斜拍合同/扫描件识别率
        let dst_w = ((det_box.rot_w * orig_w as f32).ceil() as u32 + 6).clamp(8, orig_w * 2);
        let dst_h = ((det_box.rot_h * orig_h as f32).ceil() as u32 + 4).clamp(8, orig_h);
        let warped = warp_rotated_crop(
            rgb,
            det_box.cx * orig_w as f32,
            det_box.cy * orig_h as f32,
            dst_w,
            dst_h,
            det_box.angle_rad,
        );
        (warped, line_box.x, line_box.y, line_box.w, line_box.h)
    } else {
        let pad_px = 2i32;
        let x0 = ((line_box.x * orig_w as f32).floor() as i32 - pad_px).clamp(0, orig_w as i32 - 1)
            as u32;
        let y0 = ((line_box.y * orig_h as f32).floor() as i32 - pad_px).clamp(0, orig_h as i32 - 1)
            as u32;
        let x1 = ((line_box.right() * orig_w as f32).ceil() as i32 + pad_px)
            .clamp(x0 as i32 + 1, orig_w as i32) as u32;
        let y1 = ((line_box.bottom() * orig_h as f32).ceil() as i32 + pad_px)
            .clamp(y0 as i32 + 1, orig_h as i32) as u32;

        let crop_w = x1 - x0;
        let crop_h = y1 - y0;
        if crop_w < 3 || crop_h < 3 {
            return None;
        }
        let img = rgb.view(x0, y0, crop_w, crop_h).to_image();
        (
            img,
            x0 as f32 / orig_w as f32,
            y0 as f32 / orig_h as f32,
            crop_w as f32 / orig_w as f32,
            crop_h as f32 / orig_h as f32,
        )
    };

    let (cw, ch) = cropped.dimensions();
    if cw < 3 || ch < 3 {
        return None;
    }
    let aspect = cw as f32 / ch as f32;
    let rec_w = ((rec_h as f32 * aspect).ceil() as u32).clamp(16, 2400);
    let resized = image::imageops::resize(&cropped, rec_w, rec_h, FilterType::Triangle);

    Some(PreparedCrop {
        orig_index,
        det_box: det_box.clone(),
        crop_norm_x,
        crop_norm_y,
        crop_norm_w,
        crop_norm_h,
        resized,
        rec_w,
    })
}

/// 双线性仿射旋转裁剪：以 `(cx, cy)` 为中心、按倾角 `angle_rad` 采样矫正为水平文本条。
fn warp_rotated_crop(
    rgb: &RgbImage,
    cx: f32,
    cy: f32,
    dst_w: u32,
    dst_h: u32,
    angle_rad: f32,
) -> RgbImage {
    let (src_w, src_h) = rgb.dimensions();
    let mut out = RgbImage::from_pixel(dst_w, dst_h, Rgb([255, 255, 255]));
    let cos_a = angle_rad.cos();
    let sin_a = angle_rad.sin();
    let half_w = dst_w as f32 * 0.5;
    let half_h = dst_h as f32 * 0.5;

    for dy in 0..dst_h {
        let ly = dy as f32 - half_h;
        for dx in 0..dst_w {
            let lx = dx as f32 - half_w;
            let sx = cx + lx * cos_a - ly * sin_a;
            let sy = cy + lx * sin_a + ly * cos_a;
            if sx >= 0.0 && sy >= 0.0 && sx < (src_w - 1) as f32 && sy < (src_h - 1) as f32 {
                let x0 = sx.floor() as u32;
                let y0 = sy.floor() as u32;
                let fx = sx - x0 as f32;
                let fy = sy - y0 as f32;
                let p00 = rgb.get_pixel(x0, y0);
                let p10 = rgb.get_pixel(x0 + 1, y0);
                let p01 = rgb.get_pixel(x0, y0 + 1);
                let p11 = rgb.get_pixel(x0 + 1, y0 + 1);

                let mut px_rgb = [0u8; 3];
                for c in 0..3 {
                    let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
                    let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
                    px_rgb[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
                out.put_pixel(dx, dy, Rgb(px_rgb));
            }
        }
    }
    out
}

fn decode_ctc_sample(
    logits: &[f32],
    valid_steps: usize,
    num_classes: usize,
    dict: &[String],
    prep: &PreparedCrop,
) -> Option<(OcrLine, f32)> {
    struct DecodedHit {
        text: String,
        t_start: usize,
        t_end: usize,
        conf: f32,
    }

    let mut hits: Vec<DecodedHit> = Vec::new();
    let mut prev_idx: usize = 0;

    for t in 0..valid_steps {
        let row = &logits[t * num_classes..(t + 1) * num_classes];
        let (mut best_idx, mut best_val) = (0usize, f32::NEG_INFINITY);
        for (c, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_idx = c;
            }
        }

        if best_idx != 0 && best_idx == prev_idx {
            if let Some(last) = hits.last_mut() {
                last.t_end = t;
            }
        } else if best_idx != 0 {
            let token_str = if best_idx <= dict.len() {
                Some(dict[best_idx - 1].clone())
            } else if best_idx == dict.len() + 1 {
                Some(" ".to_string())
            } else {
                None
            };

            if let Some(text) = token_str {
                let conf = if (0.0..=1.001).contains(&best_val) {
                    best_val.clamp(0.0, 1.0)
                } else {
                    let sum_exp: f32 = row.iter().map(|&v| (v - best_val).exp()).sum();
                    if sum_exp > 0.0 { 1.0 / sum_exp } else { 0.0 }
                };
                hits.push(DecodedHit {
                    text,
                    t_start: t,
                    t_end: t,
                    conf,
                });
            }
        }
        prev_idx = best_idx;
    }

    if hits.is_empty() {
        return None;
    }

    let avg_conf = hits.iter().map(|h| h.conf).sum::<f32>() / hits.len() as f32;
    let full_text: String = hits.iter().map(|h| h.text.as_str()).collect();
    let trimmed = full_text.trim();
    if trimmed.is_empty() || avg_conf < 0.30 {
        return None;
    }

    let mut chars = Vec::new();
    let t_total = valid_steps as f32;

    let centers: Vec<f32> = hits
        .iter()
        .map(|h| (h.t_start + h.t_end) as f32 * 0.5 + 0.5)
        .collect();
    let avg_step = if centers.len() >= 2 {
        ((centers.last().unwrap() - centers[0]) / (centers.len() - 1) as f32).clamp(1.0, 4.0)
    } else {
        2.0
    };

    for (i, hit) in hits.iter().enumerate() {
        let half = avg_step * 0.52;
        let raw_l = (hit.t_start as f32).min(centers[i] - half).max(0.0);
        let raw_r = ((hit.t_end + 1) as f32).max(centers[i] + half).min(t_total);

        let left_t = if i > 0 {
            let mid = (centers[i - 1] + centers[i]) * 0.5;
            raw_l.max(mid)
        } else {
            raw_l
        };
        let right_t = if i + 1 < hits.len() {
            let mid = (centers[i] + centers[i + 1]) * 0.5;
            raw_r.min(mid)
        } else {
            raw_r
        };

        let sub_chars: Vec<char> = hit.text.chars().collect();
        let n = sub_chars.len().max(1) as f32;
        let span_t = (right_t - left_t).max(0.5);
        for (ci, ch) in sub_chars.into_iter().enumerate() {
            let f0 = (left_t + span_t * (ci as f32 / n)) / t_total;
            let f1 = (left_t + span_t * ((ci + 1) as f32 / n)) / t_total;
            let rect = NormRect::new(
                prep.crop_norm_x + f0 * prep.crop_norm_w,
                prep.crop_norm_y + prep.crop_norm_h * 0.06,
                ((f1 - f0) * prep.crop_norm_w).max(0.003),
                prep.crop_norm_h * 0.88,
            );
            chars.push(OcrChar { ch, rect });
        }
    }

    Some((
        OcrLine {
            text: trimmed.to_string(),
            rect: prep.det_box.rect,
            chars,
        },
        avg_conf,
    ))
}

/// 将在顺时针旋转 `deg` 后的图像中识别出的归一化框还原回原图归一化坐标系。
fn unrotate_norm_rect(r: NormRect, deg: u16) -> NormRect {
    let corners = [
        (r.x, r.y),
        (r.right(), r.y),
        (r.right(), r.bottom()),
        (r.x, r.bottom()),
    ];
    let mut min_x = 1.0f32;
    let mut min_y = 1.0f32;
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;

    for (u, v) in corners {
        // rotate90: (x, y) -> (1 - y, x)  ==> inverse: (u, v) -> (v, 1 - u)
        // rotate180: (x, y) -> (1 - x, 1 - y) ==> inverse: (1 - u, 1 - v)
        // rotate270: (x, y) -> (y, 1 - x) ==> inverse: (1 - v, u)
        let (ox, oy) = match deg {
            90 => (v, 1.0 - u),
            180 => (1.0 - u, 1.0 - v),
            270 => (1.0 - v, u),
            _ => (u, v),
        };
        min_x = min_x.min(ox);
        min_y = min_y.min(oy);
        max_x = max_x.max(ox);
        max_y = max_y.max(oy);
    }
    NormRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// 纯 Rust DBNet 后处理：二值化 + 8 连通域聚类 + PCA 主轴倾角估算 + 分数过滤 + Unclip 外扩。
#[allow(clippy::too_many_arguments)]
fn db_postprocess(
    probs: &[f32],
    w: usize,
    h: usize,
    orig_w: f32,
    orig_h: f32,
    thresh: f32,
    box_thresh: f32,
    unclip_ratio: f32,
) -> Vec<DetectedBox> {
    if w == 0 || h == 0 || probs.len() < w * h {
        return Vec::new();
    }

    let mut visited = vec![false; w * h];
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();
    let mut boxes = Vec::new();
    let sx_scale = orig_w / w as f32;
    let sy_scale = orig_h / h as f32;

    for sy in 0..h {
        for sx in 0..w {
            let start_idx = sy * w + sx;
            if visited[start_idx] || probs[start_idx] <= thresh {
                continue;
            }

            visited[start_idx] = true;
            queue.push_back((sx, sy));

            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            let mut count = 0usize;
            let mut prob_sum = 0.0f32;
            let mut sum_x = 0.0f64;
            let mut sum_y = 0.0f64;
            let mut sum_xx = 0.0f64;
            let mut sum_yy = 0.0f64;
            let mut sum_xy = 0.0f64;
            let mut pts: Vec<(f32, f32)> = Vec::new();

            while let Some((cx, cy)) = queue.pop_front() {
                let p = probs[cy * w + cx];
                prob_sum += p;
                count += 1;
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let px_x = (cx as f32 + 0.5) * sx_scale;
                let px_y = (cy as f32 + 0.5) * sy_scale;
                sum_x += px_x as f64;
                sum_y += px_y as f64;
                sum_xx += (px_x as f64) * (px_x as f64);
                sum_yy += (px_y as f64) * (px_y as f64);
                sum_xy += (px_x as f64) * (px_y as f64);
                pts.push((px_x, px_y));

                let y_lo = cy.saturating_sub(1);
                let y_hi = (cy + 1).min(h - 1);
                let x_lo = cx.saturating_sub(1);
                let x_hi = (cx + 1).min(w - 1);

                for ny in y_lo..=y_hi {
                    for nx in x_lo..=x_hi {
                        let nidx = ny * w + nx;
                        if !visited[nidx] && probs[nidx] > thresh {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let bw = (max_x - min_x + 1) as f32;
            let bh = (max_y - min_y + 1) as f32;
            if count < 10 || bw < 3.0 || bh < 3.0 {
                continue;
            }

            let score = prob_sum / count as f32;
            if score < box_thresh {
                continue;
            }

            // Vatti Unclip 近似外扩
            let dist = (bw * bh * unclip_ratio) / (2.0 * (bw + bh));
            let pad_x = (dist * 1.15).min(bh * 1.2);
            let pad_y = (dist * 0.72).min(bh * 0.55);

            let x0 = ((min_x as f32) - pad_x).max(0.0);
            let y0 = ((min_y as f32) - pad_y).max(0.0);
            let x1 = ((max_x as f32 + 1.0) + pad_x).min(w as f32);
            let y1 = ((max_y as f32 + 1.0) + pad_y).min(h as f32);

            let rect = NormRect::new(
                x0 / w as f32,
                y0 / h as f32,
                (x1 - x0) / w as f32,
                (y1 - y0) / h as f32,
            );

            // 使用二阶中心矩（PCA）计算像素级主轴倾角，支持斜拍/盖章扫描件文本行自动纠偏
            let n = count as f64;
            let mx = sum_x / n;
            let my = sum_y / n;
            let cov_xx = (sum_xx / n - mx * mx).max(0.0);
            let cov_yy = (sum_yy / n - my * my).max(0.0);
            let cov_xy = sum_xy / n - mx * my;
            let angle_rad = (0.5 * (2.0 * cov_xy).atan2(cov_xx - cov_yy)) as f32;

            let cos_a = angle_rad.cos();
            let sin_a = angle_rad.sin();
            let mut min_u = f32::INFINITY;
            let mut max_u = f32::NEG_INFINITY;
            let mut min_v = f32::INFINITY;
            let mut max_v = f32::NEG_INFINITY;
            for (px_x, px_y) in &pts {
                let dx = *px_x - mx as f32;
                let dy = *px_y - my as f32;
                let u = dx * cos_a + dy * sin_a;
                let v = -dx * sin_a + dy * cos_a;
                min_u = min_u.min(u);
                max_u = max_u.max(u);
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
            let u_span = (max_u - min_u).max(1.0);
            let v_span = (max_v - min_v).max(1.0);
            // 基于真实旋转框的宽高执行 Vatti Unclip，避免轴对齐包络高膨胀导致倾斜行裁剪过高
            let r_dist = (u_span * v_span * unclip_ratio) / (2.0 * (u_span + v_span));
            let r_pad_u = (r_dist * 1.15).min(v_span * 1.2);
            let r_pad_v = (r_dist * 0.72).min(v_span * 0.55);
            let rot_w_px = u_span + r_pad_u * 2.0;
            let rot_h_px = v_span + r_pad_v * 2.0;

            // 使用旋转外接框几何中点作为真实中心，而非受笔画密度偏移的像素质心
            let u_mid = (min_u + max_u) * 0.5;
            let v_mid = (min_v + max_v) * 0.5;
            let true_cx = mx as f32 + u_mid * cos_a - v_mid * sin_a;
            let true_cy = my as f32 + u_mid * sin_a + v_mid * cos_a;

            boxes.push(DetectedBox {
                rect,
                cx: (true_cx / orig_w).clamp(0.0, 1.0),
                cy: (true_cy / orig_h).clamp(0.0, 1.0),
                rot_w: (rot_w_px / orig_w).max(0.005),
                rot_h: (rot_h_px / orig_h).max(0.005),
                angle_rad,
            });

            if boxes.len() >= 3000 {
                break;
            }
        }
    }

    boxes
}

/// 统计页面上所有足够长的文本行倾角中位数：若多数文本行一致倾斜在 1.8°~35° 之间，判定为倾斜扫描件。
fn estimate_page_skew_angle(boxes: &[DetectedBox]) -> Option<f32> {
    let mut angles: Vec<f32> = boxes
        .iter()
        .filter(|b| b.rot_w > b.rot_h * 2.2 && b.rot_w >= 0.08)
        .map(|b| b.angle_rad)
        .filter(|a| a.abs() < 35.0f32.to_radians())
        .collect();

    if angles.len() < 3 {
        return None;
    }
    angles.sort_by(|a, b| a.total_cmp(b));
    let median = angles[angles.len() / 2];
    if median.abs() < 1.8f32.to_radians() {
        return None;
    }

    // 检查一致性：至少 60% 的长文本行倾角落在中位数 ±3° 以内，避免把个别斜印章误判为整页倾斜
    let consistent = angles
        .iter()
        .filter(|&&a| (a - median).abs() <= 3.0f32.to_radians())
        .count();
    if consistent * 5 >= angles.len() * 3 {
        Some(median)
    } else {
        None
    }
}

struct ArbitraryRotateMeta {
    src_w: f32,
    src_h: f32,
    dst_w: f32,
    dst_h: f32,
    /// 将正置纠偏后坐标映射回原图所需的正向旋转角（等于 +skew_rad）
    cos_inv: f32,
    sin_inv: f32,
}

/// 以白色背景围绕中心将整页双线性旋转 `angle_rad`（用于全局倾斜纠偏）。
fn rotate_rgb_arbitrary(rgb: &RgbImage, angle_rad: f32) -> (RgbImage, ArbitraryRotateMeta) {
    let (sw, sh) = rgb.dimensions();
    let sw_f = sw as f32;
    let sh_f = sh as f32;
    let cos_a = angle_rad.cos();
    let sin_a = angle_rad.sin();
    let dw = (sw_f * cos_a.abs() + sh_f * sin_a.abs()).ceil() as u32;
    let dh = (sw_f * sin_a.abs() + sh_f * cos_a.abs()).ceil() as u32;
    let dw_f = dw as f32;
    let dh_f = dh as f32;

    let scx = sw_f * 0.5;
    let scy = sh_f * 0.5;
    let dcx = dw_f * 0.5;
    let dcy = dh_f * 0.5;

    let mut out = RgbImage::from_pixel(dw, dh, Rgb([255, 255, 255]));
    // 目标像素 (dx, dy) 反向采样源像素：旋转 -angle_rad
    let cos_inv = cos_a;
    let sin_inv = -sin_a;

    for dy in 0..dh {
        let ly = dy as f32 - dcy;
        for dx in 0..dw {
            let lx = dx as f32 - dcx;
            let sx = scx + lx * cos_inv - ly * sin_inv;
            let sy = scy + lx * sin_inv + ly * cos_inv;
            if sx >= 0.0 && sy >= 0.0 && sx < sw_f - 1.0 && sy < sh_f - 1.0 {
                let x0 = sx.floor() as u32;
                let y0 = sy.floor() as u32;
                let fx = sx - x0 as f32;
                let fy = sy - y0 as f32;
                let p00 = rgb.get_pixel(x0, y0);
                let p10 = rgb.get_pixel(x0 + 1, y0);
                let p01 = rgb.get_pixel(x0, y0 + 1);
                let p11 = rgb.get_pixel(x0 + 1, y0 + 1);
                let mut px_rgb = [0u8; 3];
                for c in 0..3 {
                    let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
                    let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
                    px_rgb[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
                out.put_pixel(dx, dy, Rgb(px_rgb));
            }
        }
    }

    (
        out,
        ArbitraryRotateMeta {
            src_w: sw_f,
            src_h: sh_f,
            dst_w: dw_f,
            dst_h: dh_f,
            cos_inv,
            sin_inv,
        },
    )
}

fn unrotate_arbitrary_norm_rect(r: NormRect, meta: &ArbitraryRotateMeta) -> NormRect {
    let corners = [
        (r.x * meta.dst_w, r.y * meta.dst_h),
        (r.right() * meta.dst_w, r.y * meta.dst_h),
        (r.right() * meta.dst_w, r.bottom() * meta.dst_h),
        (r.x * meta.dst_w, r.bottom() * meta.dst_h),
    ];
    let scx = meta.src_w * 0.5;
    let scy = meta.src_h * 0.5;
    let dcx = meta.dst_w * 0.5;
    let dcy = meta.dst_h * 0.5;

    let mut min_x = 1.0f32;
    let mut min_y = 1.0f32;
    let mut max_x = 0.0f32;
    let mut max_y = 0.0f32;

    for (dx, dy) in corners {
        let lx = dx - dcx;
        let ly = dy - dcy;
        let sx = (scx + lx * meta.cos_inv - ly * meta.sin_inv) / meta.src_w;
        let sy = (scy + lx * meta.sin_inv + ly * meta.cos_inv) / meta.src_h;
        min_x = min_x.min(sx);
        min_y = min_y.min(sy);
        max_x = max_x.max(sx);
        max_y = max_y.max(sy);
    }
    NormRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}
