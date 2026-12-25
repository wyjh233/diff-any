use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::doc::{DocFormat, LoadOptions, load_document};
use crate::ocr::cache::hash_bytes;

use super::{DiffOptions, compute_diff};

/// 目录批量比对中单个相对路径文件的状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirEntryStatus {
    Changed,
    Identical,
    OnlyLeft,
    OnlyRight,
    Error,
}

impl DirEntryStatus {
    pub fn label(self) -> &'static str {
        match self {
            DirEntryStatus::Changed => "有变更",
            DirEntryStatus::Identical => "一致",
            DirEntryStatus::OnlyLeft => "仅左目录",
            DirEntryStatus::OnlyRight => "仅右目录",
            DirEntryStatus::Error => "解析失败",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            DirEntryStatus::Changed => "Changed",
            DirEntryStatus::Identical => "Identical",
            DirEntryStatus::OnlyLeft => "Left Only",
            DirEntryStatus::OnlyRight => "Right Only",
            DirEntryStatus::Error => "Error",
        }
    }
}

/// 目录比对中的一条文件对比记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirDiffEntry {
    pub rel_path: String,
    pub left_path: Option<PathBuf>,
    pub right_path: Option<PathBuf>,
    pub status: DirEntryStatus,
    pub format_label: String,
    pub total_diffs: usize,
    pub high_risk_diffs: usize,
    pub error_msg: Option<String>,
}

/// 两个文件夹的递归批量比对报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirDiffReport {
    pub left_root: PathBuf,
    pub right_root: PathBuf,
    pub entries: Vec<DirDiffEntry>,
    pub changed_files: usize,
    pub identical_files: usize,
    pub only_left_files: usize,
    pub only_right_files: usize,
    pub error_files: usize,
    pub elapsed_ms: u128,
}

/// 递归扫描左右两个文件夹，自动匹配同名相对路径的所有受支持文档并批量执行内容级差异比对。
pub fn compare_directories(
    left_dir: &Path,
    right_dir: &Path,
    load_options: &LoadOptions,
    diff_options: &DiffOptions,
) -> Result<DirDiffReport> {
    if !left_dir.is_dir() {
        bail!("左侧路径不是有效文件夹: {}", left_dir.display());
    }
    if !right_dir.is_dir() {
        bail!("右侧路径不是有效文件夹: {}", right_dir.display());
    }

    let start = std::time::Instant::now();
    let mut left_map = BTreeMap::new();
    let mut right_map = BTreeMap::new();
    collect_supported_files(left_dir, left_dir, &mut left_map);
    collect_supported_files(right_dir, right_dir, &mut right_map);

    let mut all_keys: Vec<String> = left_map
        .keys()
        .chain(right_map.keys())
        .cloned()
        .collect();
    all_keys.sort();
    all_keys.dedup();

    let total = all_keys.len().max(1);
    let mut entries = Vec::with_capacity(all_keys.len());
    let mut changed_files = 0usize;
    let mut identical_files = 0usize;
    let mut only_left_files = 0usize;
    let mut only_right_files = 0usize;
    let mut error_files = 0usize;

    for (idx, rel_path) in all_keys.into_iter().enumerate() {
        if load_options.is_cancelled() {
            bail!("DIFF_ANY_CANCELLED: 用户取消了文件夹批量比对");
        }
        load_options.report_progress(
            idx + 1,
            total,
            format!("比对目录 ({}/{total}): {rel_path}", idx + 1),
        );

        let l_opt = left_map.get(&rel_path).cloned();
        let r_opt = right_map.get(&rel_path).cloned();
        let sample_path = l_opt.as_ref().or(r_opt.as_ref()).unwrap();
        let format_label = DocFormat::from_path(sample_path)
            .map(|f| f.label().to_string())
            .unwrap_or_else(|| "文档".to_string());

        match (l_opt, r_opt) {
            (Some(lp), None) => {
                only_left_files += 1;
                entries.push(DirDiffEntry {
                    rel_path,
                    left_path: Some(lp),
                    right_path: None,
                    status: DirEntryStatus::OnlyLeft,
                    format_label,
                    total_diffs: 0,
                    high_risk_diffs: 0,
                    error_msg: None,
                });
            }
            (None, Some(rp)) => {
                only_right_files += 1;
                entries.push(DirDiffEntry {
                    rel_path,
                    left_path: None,
                    right_path: Some(rp),
                    status: DirEntryStatus::OnlyRight,
                    format_label,
                    total_diffs: 0,
                    high_risk_diffs: 0,
                    error_msg: None,
                });
            }
            (Some(lp), Some(rp)) => {
                // 字节完全一致的文件走 SHA-256 极速短路，无需耗费 OCR 与解析开销
                let fast_same = match (std::fs::read(&lp), std::fs::read(&rp)) {
                    (Ok(lb), Ok(rb)) => lb.len() == rb.len() && hash_bytes(&lb) == hash_bytes(&rb),
                    _ => false,
                };

                if fast_same {
                    identical_files += 1;
                    entries.push(DirDiffEntry {
                        rel_path,
                        left_path: Some(lp),
                        right_path: Some(rp),
                        status: DirEntryStatus::Identical,
                        format_label,
                        total_diffs: 0,
                        high_risk_diffs: 0,
                        error_msg: None,
                    });
                    continue;
                }

                let sub_opts = LoadOptions {
                    force_ocr: load_options.force_ocr,
                    password: load_options.password.clone(),
                    use_ocr_cache: load_options.use_ocr_cache,
                    cancel: load_options.cancel.clone(),
                    on_progress: None,
                };

                match (load_document(&lp, sub_opts.clone()), load_document(&rp, sub_opts)) {
                    (Ok(ld), Ok(rd)) => {
                        let rep = compute_diff(&ld, &rd, diff_options);
                        if rep.stats.total == 0 {
                            identical_files += 1;
                            entries.push(DirDiffEntry {
                                rel_path,
                                left_path: Some(lp),
                                right_path: Some(rp),
                                status: DirEntryStatus::Identical,
                                format_label,
                                total_diffs: 0,
                                high_risk_diffs: 0,
                                error_msg: None,
                            });
                        } else {
                            changed_files += 1;
                            entries.push(DirDiffEntry {
                                rel_path,
                                left_path: Some(lp),
                                right_path: Some(rp),
                                status: DirEntryStatus::Changed,
                                format_label,
                                total_diffs: rep.stats.total,
                                high_risk_diffs: rep.stats.high_risk,
                                error_msg: None,
                            });
                        }
                    }
                    (Err(e), _) | (_, Err(e)) => {
                        error_files += 1;
                        entries.push(DirDiffEntry {
                            rel_path,
                            left_path: Some(lp),
                            right_path: Some(rp),
                            status: DirEntryStatus::Error,
                            format_label,
                            total_diffs: 0,
                            high_risk_diffs: 0,
                            error_msg: Some(format!("{e}")),
                        });
                    }
                }
            }
            (None, None) => {}
        }
    }

    // 优先把有变更和仅单侧存在的文件排在前面，审阅效率更高
    entries.sort_by_key(|e| {
        let rank = match e.status {
            DirEntryStatus::Changed => 0,
            DirEntryStatus::OnlyLeft => 1,
            DirEntryStatus::OnlyRight => 2,
            DirEntryStatus::Error => 3,
            DirEntryStatus::Identical => 4,
        };
        (rank, std::cmp::Reverse(e.high_risk_diffs), std::cmp::Reverse(e.total_diffs), e.rel_path.clone())
    });

    Ok(DirDiffReport {
        left_root: left_dir.to_path_buf(),
        right_root: right_dir.to_path_buf(),
        entries,
        changed_files,
        identical_files,
        only_left_files,
        only_right_files,
        error_files,
        elapsed_ms: start.elapsed().as_millis(),
    })
}

fn collect_supported_files(root: &Path, cur: &Path, out: &mut BTreeMap<String, PathBuf>) {
    let Ok(read_dir) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || name_str == "node_modules" || name_str == "target" {
            continue;
        }
        if path.is_dir() {
            collect_supported_files(root, &path, out);
        } else if path.is_file() && DocFormat::is_supported_path(&path) {
            if let Ok(rel) = path.strip_prefix(root) {
                let norm = rel.to_string_lossy().replace('\\', "/");
                out.insert(norm, path);
            }
        }
    }
}
