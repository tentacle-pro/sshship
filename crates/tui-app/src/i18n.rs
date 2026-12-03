//! Lightweight bilingual (English / Simplified Chinese) localization for `sshship`.
//!
//! Startup rule: if `LANG` starts with `zh_CN` (e.g. `zh_CN` or `zh_CN.UTF-8`),
//! default to Chinese (`Lang::Zh`); otherwise default to English (`Lang::En`).

use std::env;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Zh,
}

impl Lang {
    pub fn from_env() -> Self {
        let lang = env::var("LANG").unwrap_or_default();
        let lower = lang.trim().to_ascii_lowercase();
        if lower == "zh_cn" || lower.starts_with("zh_cn.") {
            Lang::Zh
        } else {
            Lang::En
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Lang::En => Lang::Zh,
            Lang::Zh => Lang::En,
        }
    }

    pub fn toggle_label(self) -> &'static str {
        match self {
            Lang::En => "[EN/中]",
            Lang::Zh => "[中/EN]",
        }
    }
}

pub fn tr(lang: Lang, en: &'static str, zh: &'static str) -> &'static str {
    match lang {
        Lang::En => en,
        Lang::Zh => zh,
    }
}
