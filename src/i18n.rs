use serde::{Deserialize, Serialize};

/// 界面与导出报告语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Lang {
    #[default]
    Zh,
    En,
}

impl Lang {
    /// 根据操作系统环境变量自动探测默认界面语言。
    pub fn detect_system() -> Self {
        for var in ["DIFF_ANY_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let lower = val.to_lowercase();
                if lower.starts_with("en") {
                    return Self::En;
                }
                if lower.starts_with("zh") {
                    return Self::Zh;
                }
            }
        }
        Self::Zh
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Zh => "ZH",
            Self::En => "EN",
        }
    }

    pub fn pick(self, zh: &'static str, en: &'static str) -> &'static str {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    pub fn pick_owned(self, zh: String, en: String) -> String {
        match self {
            Self::Zh => zh,
            Self::En => en,
        }
    }

    pub fn app_window_title(self) -> &'static str {
        match self {
            Self::Zh => "DiffAny — 任意文档与扫描件的精准差异校对",
            Self::En => "DiffAny — Diff anything. Native, offline, instant.",
        }
    }
}
