//! 语言代码、显示名称与轻量语种探测。
//!
//! 只做本地启发式判断（按字符区间），不调用网络；
//! 用于划词弹窗在“源语言=自动”时展示语言名，以及互换语言时确定目标语种。

use rust_i18n::t;

pub const AUTO: &str = "auto";

/// (代码, 本族名)。代码同时用于配置与翻译服务，显示名只用于界面。
/// 语言名使用本族名，任何界面语言下用户都能认出自己的语言。
pub const LANGUAGES: &[(&str, &str)] = &[
    (AUTO, "Auto"),
    ("zh-CN", "简体中文"),
    ("zh-TW", "繁體中文"),
    ("en", "English"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("ru", "Русский"),
    ("pt", "Português"),
    ("it", "Italiano"),
    ("ar", "العربية"),
    ("th", "ไทย"),
    ("vi", "Tiếng Việt"),
    ("id", "Bahasa Indonesia"),
    ("tr", "Türkçe"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("uk", "Українська"),
    ("hi", "हिन्दी"),
];

pub fn name(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(candidate, _)| *candidate == code)
        .map(|(_, label)| *label)
        .unwrap_or("?")
}

/// 界面展示用：auto / 未知语言走翻译表，其余用本族名。
pub fn label(code: &str) -> String {
    if code == AUTO {
        return t!("lang.auto").to_string();
    }
    let name = name(code);
    if name == "?" {
        t!("lang.unknown").to_string()
    } else {
        name.to_string()
    }
}

/// 弹窗顶部展示用：源语言为 auto 时显示探测结果。
pub fn display_name(code: &str, sample: &str) -> String {
    if code != AUTO {
        return label(code);
    }
    if sample.trim().is_empty() {
        return label(AUTO);
    }
    label(detect(sample).unwrap_or("en"))
}

/// 按字符区间做粗略语种判断；无法判断时返回 None。
pub fn detect(text: &str) -> Option<&'static str> {
    let (mut kana, mut hangul, mut han, mut cyrillic, mut arabic, mut thai, mut devanagari) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut latin = 0usize;

    for ch in text.chars() {
        let cp = ch as u32;
        match cp {
            0x3040..=0x30FF => kana += 1,
            0xAC00..=0xD7AF => hangul += 1,
            0x4E00..=0x9FFF => han += 1,
            0x0400..=0x04FF => cyrillic += 1,
            0x0600..=0x06FF => arabic += 1,
            0x0E00..=0x0E7F => thai += 1,
            0x0900..=0x097F => devanagari += 1,
            _ if ch.is_alphabetic() => latin += 1,
            _ => {}
        }
    }

    if kana > 0 {
        return Some("ja");
    }
    if hangul > 0 {
        return Some("ko");
    }
    if cyrillic > 0 {
        return Some("ru");
    }
    if arabic > 0 {
        return Some("ar");
    }
    if thai > 0 {
        return Some("th");
    }
    if devanagari > 0 {
        return Some("hi");
    }
    if han > 0 {
        return Some("zh-CN");
    }
    if latin > 0 {
        return Some("en");
    }
    None
}

fn position(code: &str, with_auto: bool) -> usize {
    let start = if with_auto { 0 } else { 1 };
    LANGUAGES[start..]
        .iter()
        .position(|(candidate, _)| *candidate == code)
        .map(|offset| offset + start)
        .unwrap_or(start)
}

fn step(code: &str, dir: i32, with_auto: bool) -> &'static str {
    let start = if with_auto { 0 } else { 1 };
    let len = LANGUAGES.len() - start;
    if len == 0 {
        return AUTO;
    }
    let current = position(code, with_auto) - start;
    let next = (current as i32 + dir).rem_euclid(len as i32) as usize;
    LANGUAGES[start + next].0
}

/// 源语言可包含“自动检测”。
pub fn cycle_source(code: &str, dir: i32) -> &'static str {
    step(code, dir, true)
}

/// 目标语言不能是“自动检测”。
pub fn cycle_target(code: &str, dir: i32) -> &'static str {
    step(code, dir, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_scripts() {
        assert_eq!(detect("hello world"), Some("en"));
        assert_eq!(detect("你好，世界"), Some("zh-CN"));
        assert_eq!(detect("こんにちは"), Some("ja"));
        assert_eq!(detect("안녕하세요"), Some("ko"));
        assert_eq!(detect("Привет"), Some("ru"));
    }

    #[test]
    fn cycles_without_auto_target() {
        assert_eq!(cycle_target("zh-CN", 1), "zh-TW");
        assert_eq!(cycle_target("hi", 1), "zh-CN");
        assert_eq!(cycle_source("auto", 1), "zh-CN");
        assert_eq!(cycle_source("zh-CN", -1), AUTO);
    }
}
