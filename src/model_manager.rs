use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, anyhow, bail};

use crate::ocr::{discover_installed_models, probe_ocr_status, user_models_dir};

/// 官方预置可下载/可切换的 PP-OCR ONNX 模型方案。
#[derive(Debug, Clone)]
pub struct ModelCatalogEntry {
    pub id: &'static str,
    pub name: &'static str,
    pub size_label: &'static str,
    pub desc_zh: &'static str,
    pub desc_en: &'static str,
    pub det_filename: &'static str,
    pub rec_filename: &'static str,
    pub dict_filename: &'static str,
    pub det_repo: &'static str,
    pub rec_repo: &'static str,
}

pub const MODEL_CATALOG: &[ModelCatalogEntry] = &[
    ModelCatalogEntry {
        id: "ppocr_v6_tiny",
        name: "PP-OCRv6 Tiny",
        size_label: "~13 MB",
        desc_zh: "极速轻量版，适合老旧笔记本 CPU 快速批量扫描",
        desc_en: "Ultra-fast lightweight model ideal for CPU-only machines",
        det_filename: "ppocr_v6_tiny_det.onnx",
        rec_filename: "ppocr_v6_tiny_rec.onnx",
        dict_filename: "ppocr_v6_tiny_rec.yml",
        det_repo: "PaddlePaddle/PP-OCRv6_tiny_det_onnx",
        rec_repo: "PaddlePaddle/PP-OCRv6_tiny_rec_onnx",
    },
    ModelCatalogEntry {
        id: "ppocr_v6_small",
        name: "PP-OCRv6 Small",
        size_label: "~31 MB",
        desc_zh: "默认推荐 · 精度与速度黄金平衡，覆盖中英日韩与复杂合同",
        desc_en: "Recommended balance of speed & accuracy for CJK/English docs",
        det_filename: "ppocr_v6_small_det.onnx",
        rec_filename: "ppocr_v6_small_rec.onnx",
        dict_filename: "ppocr_v6_small_rec.yml",
        det_repo: "PaddlePaddle/PP-OCRv6_small_det_onnx",
        rec_repo: "PaddlePaddle/PP-OCRv6_small_rec_onnx",
    },
    ModelCatalogEntry {
        id: "ppocr_v6_medium",
        name: "PP-OCRv6 Medium",
        size_label: "~74 MB",
        desc_zh: "高精旗舰版，复杂公章压字、手写体、模糊照片识别率最高",
        desc_en: "Flagship accuracy for stamps, handwriting, and blurry scans",
        det_filename: "ppocr_v6_medium_det.onnx",
        rec_filename: "ppocr_v6_medium_rec.onnx",
        dict_filename: "ppocr_v6_medium_rec.yml",
        det_repo: "PaddlePaddle/PP-OCRv6_medium_det_onnx",
        rec_repo: "PaddlePaddle/PP-OCRv6_medium_rec_onnx",
    },
];

/// 模型管理器 UI 展示状态行。
#[derive(Debug, Clone)]
pub struct ModelStatusRow {
    pub entry: ModelCatalogEntry,
    pub installed: bool,
    pub active: bool,
    pub local_dir: Option<PathBuf>,
}

/// 列举目录中全部官方模型及其本地安装与激活状态。
pub fn list_model_statuses() -> Vec<ModelStatusRow> {
    let installed = discover_installed_models();
    let status = probe_ocr_status();

    MODEL_CATALOG
        .iter()
        .map(|entry| {
            let hit = installed.iter().find(|m| m.model_id == entry.id);
            let is_active = status.available && status.model_name == entry.name;
            ModelStatusRow {
                entry: entry.clone(),
                installed: hit.is_some(),
                active: is_active,
                local_dir: hit.and_then(|m| m.rec.parent().map(PathBuf::from)),
            }
        })
        .collect()
}

/// 在线下载指定官方 PP-OCRv6 模型至本地 `models/` 目录（支持切换国内 hf-mirror 镜像、流式进度与取消）。
pub fn download_model(
    model_id: &str,
    use_china_mirror: bool,
    cancel: Option<Arc<AtomicBool>>,
    on_progress: impl Fn(f32, String),
) -> Result<PathBuf> {
    let entry = MODEL_CATALOG
        .iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| anyhow!("未知的模型 ID: {model_id}"))?;

    let target_dir = user_models_dir();
    std::fs::create_dir_all(&target_dir)
        .with_context(|| format!("无法创建模型目录: {}", target_dir.display()))?;

    let host = if use_china_mirror {
        "https://hf-mirror.com"
    } else {
        "https://huggingface.co"
    };

    let files = [
        (
            format!("{host}/{}/resolve/main/inference.onnx", entry.det_repo),
            target_dir.join(entry.det_filename),
            "DET",
        ),
        (
            format!("{host}/{}/resolve/main/inference.onnx", entry.rec_repo),
            target_dir.join(entry.rec_filename),
            "REC",
        ),
        (
            format!("{host}/{}/resolve/main/inference.yml", entry.rec_repo),
            target_dir.join(entry.dict_filename),
            "DICT",
        ),
    ];

    let agent = build_http_agent();
    let total_files = files.len() as f32;

    for (idx, (url, dest, tag)) in files.iter().enumerate() {
        if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
            bail!("DIFF_ANY_CANCELLED: 用户取消了模型下载");
        }
        on_progress(
            idx as f32 / total_files,
            format!("正在下载 {} [{tag}]...", entry.name),
        );

        let response = agent
            .get(url)
            .call()
            .with_context(|| format!("请求模型文件失败 ({url})"))?;
        let content_len = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);

        let tmp_dest = dest.with_extension("download.tmp");
        let mut out_file = std::fs::File::create(&tmp_dest)
            .with_context(|| format!("无法创建临时文件: {}", tmp_dest.display()))?;

        let mut reader = response.into_body().into_reader();
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded = 0u64;
        loop {
            if cancel.as_ref().is_some_and(|c| c.load(Ordering::Relaxed)) {
                let _ = std::fs::remove_file(&tmp_dest);
                bail!("DIFF_ANY_CANCELLED: 用户取消了模型下载");
            }
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            std::io::Write::write_all(&mut out_file, &buf[..n])?;
            downloaded += n as u64;
            if content_len > 0 {
                let file_frac = (downloaded as f32 / content_len as f32).clamp(0.0, 1.0);
                let overall = (idx as f32 + file_frac) / total_files;
                on_progress(
                    overall,
                    format!(
                        "下载 {} [{tag}] {:.1}/{:.1} MB",
                        entry.name,
                        downloaded as f64 / 1_048_576.0,
                        content_len as f64 / 1_048_576.0
                    ),
                );
            }
        }
        drop(out_file);
        std::fs::rename(&tmp_dest, dest)
            .with_context(|| format!("写入模型文件失败: {}", dest.display()))?;
    }

    on_progress(1.0, format!("{} 下载完成", entry.name));
    Ok(target_dir)
}

#[cfg(target_os = "linux")]
fn build_http_agent() -> ureq::Agent {
    #[allow(deprecated)]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::Rustls)
                .unversioned_rustls_crypto_provider(crypto)
                .build(),
        )
        .build()
        .new_agent()
}

#[cfg(not(target_os = "linux"))]
fn build_http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build()
        .new_agent()
}
