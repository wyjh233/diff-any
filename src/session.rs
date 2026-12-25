use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::diff::DiffOptions;

/// 单条差异的人工审阅结论状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ReviewDecision {
    #[default]
    Pending,
    Approved,
    Rejected,
}

impl ReviewDecision {
    pub fn label_zh(self) -> &'static str {
        match self {
            ReviewDecision::Pending => "待核对",
            ReviewDecision::Approved => "已通过",
            ReviewDecision::Rejected => "需退回",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            ReviewDecision::Pending => "Pending",
            ReviewDecision::Approved => "Approved",
            ReviewDecision::Rejected => "Rejected",
        }
    }
}

/// 审阅状态与批注集合（用于 UI 展示、会话保存与报告导出共享）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewState {
    #[serde(default)]
    pub decisions: BTreeMap<usize, ReviewDecision>,
    #[serde(default)]
    pub notes: BTreeMap<usize, String>,
}

impl ReviewState {
    pub fn decision(&self, change_id: usize) -> ReviewDecision {
        self.decisions.get(&change_id).copied().unwrap_or_default()
    }

    pub fn is_reviewed(&self, change_id: usize) -> bool {
        self.decision(change_id) != ReviewDecision::Pending
    }

    pub fn set_decision(&mut self, change_id: usize, decision: ReviewDecision) {
        if decision == ReviewDecision::Pending {
            self.decisions.remove(&change_id);
        } else {
            self.decisions.insert(change_id, decision);
        }
    }

    pub fn toggle_approved(&mut self, change_id: usize) {
        if self.decision(change_id) == ReviewDecision::Approved {
            self.decisions.remove(&change_id);
        } else {
            self.decisions.insert(change_id, ReviewDecision::Approved);
        }
    }

    pub fn note(&self, change_id: usize) -> &str {
        self.notes.get(&change_id).map(String::as_str).unwrap_or("")
    }

    pub fn set_note(&mut self, change_id: usize, note: String) {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            self.notes.remove(&change_id);
        } else {
            self.notes.insert(change_id, trimmed.to_string());
        }
    }

    pub fn reviewed_count(&self) -> usize {
        self.decisions
            .values()
            .filter(|&&d| d != ReviewDecision::Pending)
            .count()
    }

    pub fn approved_count(&self) -> usize {
        self.decisions
            .values()
            .filter(|&&d| d == ReviewDecision::Approved)
            .count()
    }

    pub fn rejected_count(&self) -> usize {
        self.decisions
            .values()
            .filter(|&&d| d == ReviewDecision::Rejected)
            .count()
    }
}

/// 可持久化到 `.diffany` JSON 文件的完整校对工程会话。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffSessionFile {
    pub version: u32,
    pub left_paths: Vec<PathBuf>,
    pub right_paths: Vec<PathBuf>,
    pub force_ocr: bool,
    pub diff_options: DiffOptions,
    pub review: ReviewState,
}

impl DiffSessionFile {
    pub const CURRENT_VERSION: u32 = 1;

    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self).context("序列化校对会话失败")?;
        std::fs::write(path, json)
            .with_context(|| format!("写入校对会话文件失败: {}", path.display()))
    }

    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("读取校对会话文件失败: {}", path.display()))?;
        let parsed: Self = serde_json::from_str(&raw)
            .with_context(|| format!("解析 .diffany 会话文件失败: {}", path.display()))?;
        Ok(parsed)
    }
}
