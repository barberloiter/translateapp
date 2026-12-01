//! 界面语言。
//!
//! 界面语言与翻译语言是两套概念：这里只管理 TUI / 弹窗 / CLI 的界面文案，
//! 文案表在 `locales/<lang>.yml`，由 rust-i18n 在编译期嵌入二进制。

use rust_i18n::t;

pub const AUTO: &str = "auto";

/// 支持的界面语言（代码, 本族名）。顺序同时用于设置页循环切换。
pub const UI_LANGUAGES: &[(&str, &str)] = &[
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("ru", "Русский"),
    ("pt", "Português"),
];

/// 解析用户配置，返回最终生效的语言代码。
pub fn resolve(setting: &str) -> &'static str {
    if setting != AUTO {
        return canonical(setting).unwrap_or("en");
    }
    from_env().unwrap_or("en")
}

/// 初始化翻译表；返回实际生效的语言代码。
pub fn init(setting: &str) -> &'static str {
    let resolved = resolve(setting);
    rust_i18n::set_locale(resolved);
    resolved
}

/// 直接使用已经解析好的语言代码。
pub fn set(resolved: &str) {
    rust_i18n::set_locale(resolve(resolved));
}

pub fn current() -> String {
    rust_i18n::locale().to_string()
}

pub fn is_setting(value: &str) -> bool {
    value == AUTO || canonical(value).is_some()
}

/// 设置页里展示的值：跟随系统时附带当前解析结果。
pub fn label(setting: &str) -> String {
    if setting == AUTO {
        t!(
            "ui.follow_system_with",
            language = native_name(resolve(AUTO))
        )
        .to_string()
    } else {
        native_name(canonical(setting).unwrap_or("en")).to_string()
    }
}

pub fn native_name(code: &str) -> &'static str {
    UI_LANGUAGES
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .map(|(_, name)| *name)
        .unwrap_or("?")
}

/// 在设置页按方向键切换：auto -> zh-CN -> zh-TW -> ... -> pt -> auto。
pub fn cycle(setting: &str, dir: i32) -> &'static str {
    let total = UI_LANGUAGES.len() + 1;
    let position = if setting == AUTO {
        0
    } else {
        UI_LANGUAGES
            .iter()
            .position(|(code, _)| *code == setting)
            .map(|index| index + 1)
            .unwrap_or(0)
    };
    let next = (position as i32 + dir).rem_euclid(total as i32) as usize;
    if next == 0 {
        AUTO
    } else {
        UI_LANGUAGES[next - 1].0
    }
}

fn canonical(code: &str) -> Option<&'static str> {
    UI_LANGUAGES
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .map(|(candidate, _)| *candidate)
}

fn from_env() -> Option<&'static str> {
    // 与 gettext 一致：LANGUAGE 优先级最高，其次是 LC_ALL / LC_MESSAGES / LANG。
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Some(value) = std::env::var_os(var) else {
            continue;
        };
        let value = value.to_string_lossy();
        for item in value.split(':') {
            if let Some(code) = normalize(item) {
                return Some(code);
            }
        }
    }
    None
}

/// `zh_CN.UTF-8` -> `zh-CN`，`de_AT.UTF-8` -> `de`。
fn normalize(raw: &str) -> Option<&'static str> {
    let name = raw.trim().split(['.', '@']).next()?.trim();
    if name.is_empty() || name == "C" || name == "POSIX" {
        return None;
    }
    let lower = name.replace('_', "-").to_ascii_lowercase();
    if lower.starts_with("zh") {
        return Some(if lower.contains("hant")
            || lower.starts_with("zh-tw")
            || lower.starts_with("zh-hk")
            || lower.starts_with("zh-mo")
        {
            "zh-TW"
        } else {
            "zh-CN"
        });
    }
    for (code, _) in UI_LANGUAGES {
        let base = code.split('-').next().unwrap_or(code);
        if lower == *code || lower == base || lower.starts_with(&format!("{base}-")) {
            return Some(code);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_system_locales() {
        assert_eq!(normalize("zh_CN.UTF-8"), Some("zh-CN"));
        assert_eq!(normalize("zh_TW.UTF-8"), Some("zh-TW"));
        assert_eq!(normalize("zh_HK.UTF-8"), Some("zh-TW"));
        assert_eq!(normalize("en_US.UTF-8"), Some("en"));
        assert_eq!(normalize("de_AT.UTF-8"), Some("de"));
        assert_eq!(normalize("pt_BR.UTF-8"), Some("pt"));
        assert_eq!(normalize("ja_JP.UTF-8"), Some("ja"));
        assert_eq!(normalize("C"), None);
        assert_eq!(normalize("POSIX"), None);
    }

    #[test]
    fn cycles_all_ui_languages() {
        assert_eq!(cycle(AUTO, 1), "zh-CN");
        assert_eq!(cycle("zh-CN", -1), AUTO);
        assert_eq!(cycle("pt", 1), AUTO);
        assert_eq!(cycle(AUTO, -1), "pt");
        let mut code = AUTO;
        for _ in 0..UI_LANGUAGES.len() {
            code = cycle(code, 1);
            assert!(is_setting(code));
        }
        assert_eq!(cycle(code, 1), AUTO);
    }

    #[test]
    fn popup_labels_follow_locale() {
        rust_i18n::set_locale("ja");
        assert_eq!(&*t!("popup.copy"), "コピー");
        assert_eq!(&*t!("popup.replace"), "置換");
        assert_eq!(&*t!("popup.speak"), "読み上げ");
        assert_eq!(&*t!("popup.favorite"), "保存");
        rust_i18n::set_locale("de");
        assert_eq!(&*t!("popup.copy"), "Kopieren");
        assert_eq!(&*t!("popup.favorited"), "Gespeichert");
        rust_i18n::set_locale("en");
    }

    fn keys(text: &str) -> std::collections::BTreeSet<&str> {
        text.lines()
            .filter_map(|line| {
                let (key, _) = line.split_once(':')?;
                let key = key.trim();
                if key.is_empty() || key == "_version" || key.starts_with('#') {
                    None
                } else {
                    Some(key)
                }
            })
            .collect()
    }

    #[test]
    fn every_locale_defines_all_core_keys() {
        let en = keys(include_str!("../locales/en.yml"));
        let locales = [
            ("en", include_str!("../locales/en.yml")),
            ("zh-CN", include_str!("../locales/zh-CN.yml")),
            ("zh-TW", include_str!("../locales/zh-TW.yml")),
            ("ja", include_str!("../locales/ja.yml")),
            ("ko", include_str!("../locales/ko.yml")),
            ("de", include_str!("../locales/de.yml")),
            ("fr", include_str!("../locales/fr.yml")),
            ("es", include_str!("../locales/es.yml")),
            ("ru", include_str!("../locales/ru.yml")),
            ("pt", include_str!("../locales/pt.yml")),
        ];
        assert_eq!(locales.len(), UI_LANGUAGES.len());
        for (code, text) in locales {
            let defined = keys(text);
            let missing: Vec<_> = en.difference(&defined).copied().collect();
            assert!(missing.is_empty(), "{code} 缺少文案: {missing:?}");
        }
    }
}
