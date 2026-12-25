use std::path::PathBuf;

use sha2::{Digest as _, Sha256};

use super::OcrLine;

const CACHE_SCHEMA_VERSION: u32 = 2;

/// 计算文档字节流的 SHA-256 十六进制指纹，用于稳定命中 OCR 本地缓存。
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// 返回本地 OCR 缓存目录（`~/.cache/diff-any/ocr_cache` 或 `%LOCALAPPDATA%\diff-any\ocr_cache`）。
pub fn cache_dir() -> PathBuf {
    if let Ok(env_dir) = std::env::var("DIFF_ANY_CACHE_DIR") {
        return PathBuf::from(env_dir);
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("diff-any")
        .join("ocr_cache")
}

fn cache_entry_path(doc_hash: &str, page_index: usize, model_key: &str) -> PathBuf {
    let safe_model: String = model_key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let short_hash = &doc_hash[..doc_hash.len().min(24)];
    cache_dir().join(format!(
        "v{CACHE_SCHEMA_VERSION}_{short_hash}_p{page_index}_{safe_model}.json"
    ))
}

/// 尝试读取单页的本地 OCR 磁盘缓存。
pub fn load_cached_page(doc_hash: &str, page_index: usize, model_key: &str) -> Option<Vec<OcrLine>> {
    let path = cache_entry_path(doc_hash, page_index, model_key);
    let data = std::fs::read(&path).ok()?;
    serde_json::from_slice(&data).ok()
}

/// 将单页 OCR 结果写入本地磁盘缓存（采用原子替换避免半写文件损坏）。
pub fn save_cached_page(doc_hash: &str, page_index: usize, model_key: &str, lines: &[OcrLine]) {
    let dir = cache_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = cache_entry_path(doc_hash, page_index, model_key);
    let tmp_path = path.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_vec(lines) {
        if std::fs::write(&tmp_path, json).is_ok() {
            let _ = std::fs::rename(&tmp_path, &path);
        }
    }
}

/// 统计当前 OCR 磁盘缓存的文件数与总字节数。
pub fn cache_stats() -> (usize, u64) {
    let dir = cache_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return (0, 0);
    };
    let mut count = 0usize;
    let mut bytes = 0u64;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                count += 1;
                bytes += meta.len();
            }
        }
    }
    (count, bytes)
}

/// 清空本地 OCR 磁盘缓存。
pub fn clear_cache() -> anyhow::Result<usize> {
    let dir = cache_dir();
    if !dir.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    for entry in std::fs::read_dir(&dir)?.flatten() {
        if entry.path().is_file() && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}
