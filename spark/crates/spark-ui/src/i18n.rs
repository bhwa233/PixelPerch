use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    Auto,
    ZhHans,
    En,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::Auto, Self::ZhHans, Self::En];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => tr("跟随系统", "Follow System"),
            Self::ZhHans => "简体中文",
            Self::En => "English",
        }
    }

    pub fn resolve(self) -> ResolvedLanguage {
        match self {
            Self::ZhHans => ResolvedLanguage::ZhHans,
            Self::En => ResolvedLanguage::En,
            Self::Auto => detect_system_language(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ResolvedLanguage {
    ZhHans = 0,
    En = 1,
}

static ACTIVE: AtomicU8 = AtomicU8::new(ResolvedLanguage::ZhHans as u8);

pub fn set_language(language: Language) {
    let resolved = language.resolve();
    ACTIVE.store(resolved as u8, Ordering::Relaxed);
    gpui_kit::component::set_locale(match resolved {
        ResolvedLanguage::ZhHans => "zh-CN",
        ResolvedLanguage::En => "en",
    });
}

pub fn current() -> ResolvedLanguage {
    match ACTIVE.load(Ordering::Relaxed) {
        1 => ResolvedLanguage::En,
        _ => ResolvedLanguage::ZhHans,
    }
}

fn detect_system_language() -> ResolvedLanguage {
    if let Ok(lang) = std::env::var("PANE_UI_LANG") {
        let lower = lang.to_ascii_lowercase();
        if lower.starts_with("zh") {
            return ResolvedLanguage::ZhHans;
        }
        if lower.starts_with("en") {
            return ResolvedLanguage::En;
        }
    }
    #[cfg(windows)]
    {
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        let lang_id = unsafe { GetUserDefaultUILanguage() };
        let primary = lang_id & 0x03ff;
        if primary == 0x04 {
            return ResolvedLanguage::ZhHans;
        }
    }
    ResolvedLanguage::En
}

/// Returns localized text for simplified Chinese or English.
pub fn tr(zh_hans: &'static str, en: &'static str) -> &'static str {
    match current() {
        ResolvedLanguage::ZhHans => zh_hans,
        ResolvedLanguage::En => en,
    }
}

/// Formats a message with the same language selection as tr().
macro_rules! tr_format {
    ($zh:literal, $en:literal $(, $($args:tt)*)?) => {
        match $crate::i18n::current() {
            $crate::i18n::ResolvedLanguage::ZhHans => format!($zh $(, $($args)*)?),
            $crate::i18n::ResolvedLanguage::En => format!($en $(, $($args)*)?),
        }
    };
}
pub(crate) use tr_format;

// An input stores its placeholder at construction; refresh it when the language changes.
macro_rules! refresh_placeholder {
    ($state:expr, $text:expr, $window:expr, $cx:expr) => {{
        let text = $text;
        if $state.read($cx).presentation().placeholder().as_ref() != text {
            $state.update($cx, |state, cx| state.set_placeholder(text, $window, cx));
        }
    }};
}
pub(crate) use refresh_placeholder;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_between_simplified_chinese_and_english() {
        set_language(Language::ZhHans);
        assert_eq!(tr("设置", "Settings"), "设置");
        set_language(Language::En);
        assert_eq!(tr("设置", "Settings"), "Settings");
    }
}
