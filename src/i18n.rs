use serde::{Deserialize, Serialize};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiLanguage {
    #[default]
    Auto,
    ZhCn,
    EnUs,
}

impl UiLanguage {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::ZhCn,
            Self::ZhCn => Self::EnUs,
            Self::EnUs => Self::Auto,
        }
    }

    pub fn chip_label(self, resolved: ResolvedLang) -> &'static str {
        match (self, resolved) {
            (Self::Auto, ResolvedLang::Zh) => "语言: 自动",
            (Self::Auto, ResolvedLang::En) => "Lang: Auto",
            (Self::ZhCn, ResolvedLang::Zh) => "语言: 简体中文",
            (Self::ZhCn, ResolvedLang::En) => "Lang: 中文",
            (Self::EnUs, ResolvedLang::Zh) => "语言: English",
            (Self::EnUs, ResolvedLang::En) => "Lang: English",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedLang {
    Zh,
    En,
}

pub fn resolve_language(pref: UiLanguage) -> ResolvedLang {
    match pref {
        UiLanguage::ZhCn => ResolvedLang::Zh,
        UiLanguage::EnUs => ResolvedLang::En,
        UiLanguage::Auto => {
            let lang_id = unsafe { GetUserDefaultUILanguage() };
            // Primary language ID 0x04 = LANG_CHINESE
            if (lang_id & 0x03FF) == 0x04 {
                ResolvedLang::Zh
            } else {
                ResolvedLang::En
            }
        }
    }
}

#[inline]
pub fn tr(lang: ResolvedLang, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        ResolvedLang::Zh => zh,
        ResolvedLang::En => en,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i18n_resolves_explicit_languages_and_translates() {
        assert_eq!(resolve_language(UiLanguage::ZhCn), ResolvedLang::Zh);
        assert_eq!(resolve_language(UiLanguage::EnUs), ResolvedLang::En);
        assert_eq!(tr(ResolvedLang::Zh, "标准平铺", "Standard"), "标准平铺");
        assert_eq!(tr(ResolvedLang::En, "标准平铺", "Standard"), "Standard");
    }
}
