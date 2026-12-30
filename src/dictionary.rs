//! 本地词典：在配置文件中声明词典文件及其语种方向。
//!
//! 查询词语（单词或短语）时优先查词典，未命中再调用翻译 API。
//! 词典文件为纯文本，每行一条，支持以下分隔方式（按优先级）：
//!
//! ```text
//! hello	你好
//! hello: 你好
//! hello：你好
//! hello=你好
//! hello 你好
//! ```
//!
//! 以 `#` 开头的行是注释，空行会被跳过；同一词条的多条释义会合并显示。
//!
//! 一本词典双向可用：反向查询（如词典为英→汉、当前为汉→英）按单个义项
//! 匹配，自动去掉释义开头的音标、词性标记（`n.`、`vt.` 等）和方括号标签
//! （`[医]`、`【圣经】` 等），并按常见分隔符（`；`、`，`、`、`、`;`、`, `）
//! 把多个义项拆开，因此 `word<TAB>/音标/ n. 苹果, 家伙` 也能用"苹果"查到。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use crate::config::{Config, DictionaryConfig};
use crate::lang;
use crate::translate::Output;

/// 一个词典文件加载后的条目索引。
struct DictData {
    /// 文件修改时间；变化时重新加载。
    modified: Option<SystemTime>,
    size: u64,
    /// 词条 -> 释义列表（同一词条可有多条）。键统一小写。
    forward: HashMap<String, Vec<String>>,
    /// 释义 -> 词条列表（用于反向查询）。键统一小写。
    reverse: HashMap<String, Vec<String>>,
}

static CACHE: LazyLock<Mutex<HashMap<PathBuf, DictData>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 查询词语：命中词典时返回结果，未命中返回 None（调用方继续走翻译 API）。
pub fn lookup(config: &Config, text: &str) -> Option<Output> {
    if config.dictionaries.is_empty() {
        return None;
    }
    // 只有词语/短语才查词典；整段文章直接走翻译 API。
    let query = normalize_query(text)?;

    let mut cache = CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for entry in &config.dictionaries {
        let Some(data) = get_or_load(&mut cache, entry) else {
            continue;
        };
        let name = display_name(entry);

        // 正向：词典方向与当前翻译方向一致。
        if lang_matches(&entry.source_lang, &config.source_lang, &query)
            && lang_matches(&entry.target_lang, &config.target_lang, &query)
        {
            if let Some(definitions) = find(&data.forward, &query) {
                return Some(Output {
                    text: definitions.join("\n"),
                    provider: name,
                });
            }
        }

        // 反向：当前方向是词典的逆向（如词典为英→汉，当前为汉→英）。
        if lang_matches(&entry.target_lang, &config.source_lang, &query)
            && lang_matches(&entry.source_lang, &config.target_lang, &query)
        {
            if let Some(words) = find(&data.reverse, &query) {
                return Some(Output {
                    text: words.join("\n"),
                    provider: name,
                });
            }
        }
    }
    None
}

/// 读取（或按修改时间刷新）词典缓存；文件不存在或读取失败时返回 None。
fn get_or_load<'a>(
    cache: &'a mut HashMap<PathBuf, DictData>,
    entry: &DictionaryConfig,
) -> Option<&'a DictData> {
    let path = expand_path(&entry.path);
    let meta = std::fs::metadata(&path).ok()?;
    let modified = meta.modified().ok();
    let size = meta.len();

    let stale = match cache.get(&path) {
        Some(data) => data.modified != modified || data.size != size,
        None => true,
    };
    if stale {
        match parse_file(&path) {
            Some((forward, reverse)) => {
                cache.insert(
                    path.clone(),
                    DictData {
                        modified,
                        size,
                        forward,
                        reverse,
                    },
                );
            }
            None => {
                tracing::warn!(path = %path.display(), "词典文件读取失败");
                // 读取失败时不保留旧缓存，下次查询再试。
                cache.remove(&path);
            }
        }
    }
    cache.get(&path)
}

fn parse_file(path: &Path) -> Option<(HashMap<String, Vec<String>>, HashMap<String, Vec<String>>)> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(parse_lines(&text))
}

fn parse_lines(text: &str) -> (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
    let mut forward: HashMap<String, Vec<String>> = HashMap::new();
    let mut reverse: HashMap<String, Vec<String>> = HashMap::new();

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((word, definition)) = split_entry(line) else {
            continue;
        };
        let word = word.trim();
        let definition = definition.trim();
        if word.is_empty() || definition.is_empty() {
            continue;
        }

        let entries = forward.entry(word.to_lowercase()).or_default();
        if !entries.iter().any(|item| item == definition) {
            entries.push(definition.to_string());
        }
        // 反向索引按单个义项建键：去掉音标/词性/标签前缀并拆分多个义项，
        // 这样"苹果"能命中 `apple<TAB>/ˈæpl/ n. 苹果, 家伙` 这类释义。
        for meaning in split_meanings(definition) {
            let words = reverse.entry(meaning.to_lowercase()).or_default();
            // 同一单词的大小写变体只保留第一条。
            if !words.iter().any(|item| item.eq_ignore_ascii_case(word)) {
                words.push(word.to_string());
            }
        }
    }
    (forward, reverse)
}

/// 去掉释义开头的音标 `/.../`、方括号标签 `[医]`、`【圣经】` 和词性标记
/// （`n.`、`vt.`、`abbr.` 等字母加点），可叠加出现，循环剥离。
fn strip_markers(text: &str) -> &str {
    let mut rest = text.trim_start();
    loop {
        let before = rest.len();
        // 音标：/.../
        if let Some(after) = rest.strip_prefix('/') {
            if let Some(end) = after.find('/') {
                rest = after[end + 1..].trim_start();
            }
        }
        // 方括号标签：[医]、[网络]、[C] 等。
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(end) = after.find(']') {
                rest = after[end + 1..].trim_start();
            }
        }
        // 书名号标签：【圣经】等。
        if let Some(after) = rest.strip_prefix('【') {
            if let Some(end) = after.find('】') {
                rest = after[end + '】'.len_utf8()..].trim_start();
            }
        }
        // 词性标记：字母 + 点（n.、vt.、abbr.、U.S. 等）。
        if let Some(dot) = rest.find('.') {
            let head = &rest[..dot];
            if !head.is_empty() && head.chars().all(|c| c.is_ascii_alphabetic()) {
                rest = rest[dot + 1..].trim_start();
            }
        }
        if rest.len() == before {
            break;
        }
    }
    rest
}

/// 把一条释义拆成可独立检索的义项：按 `；`、`，`、`、`、`;` 以及
/// "逗号+空格"（ECDICT 义项间的常见分隔）切分；不带空格的逗号
/// （如"使(马,鹰等)戴头罩"）不拆。
fn split_meanings(definition: &str) -> Vec<&str> {
    let text = strip_markers(definition);
    let mut meanings = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        let is_sep = match ch {
            '；' | '，' | '、' | ';' => true,
            // 半角逗号后跟空格才算义项分隔。
            ',' => chars.peek().is_some_and(|(_, next)| *next == ' '),
            _ => false,
        };
        if is_sep {
            push_meaning(&mut meanings, text, start, idx);
            start = idx + ch.len_utf8();
        }
    }
    push_meaning(&mut meanings, text, start, text.len());
    meanings
}

fn push_meaning<'a>(out: &mut Vec<&'a str>, text: &'a str, start: usize, end: usize) {
    let fragment = text[start..end].trim();
    if !fragment.is_empty() {
        out.push(fragment);
    }
}

/// 依次尝试 tab、冒号（半角/全角）、等号、空白分隔。
fn split_entry(line: &str) -> Option<(&str, &str)> {
    if let Some(pos) = line.find('\t') {
        return Some((&line[..pos], &line[pos + 1..]));
    }
    for sep in [':', '：', '='] {
        if let Some(pos) = line.find(sep) {
            return Some((&line[..pos], &line[pos + sep.len_utf8()..]));
        }
    }
    line.split_once(char::is_whitespace)
}

/// 只有单行、非空的词语/短语才查词典。
fn normalize_query(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return None;
    }
    Some(trimmed.to_string())
}

fn find<'a>(map: &'a HashMap<String, Vec<String>>, word: &str) -> Option<&'a Vec<String>> {
    let lower = word.to_lowercase();
    if let Some(entries) = map.get(&lower) {
        return Some(entries);
    }
    // 去掉末尾标点再试一次：选区常带句号、叹号等。
    let stripped = lower.trim_end_matches(|ch: char| !ch.is_alphanumeric() && !ch.is_whitespace());
    if stripped.is_empty() || stripped == lower {
        return None;
    }
    map.get(stripped)
}

/// 词典语言与当前语言是否匹配。
/// 源语言为 auto 时按文本探测结果匹配；其余直接比较。
fn lang_matches(dict_lang: &str, current_lang: &str, text: &str) -> bool {
    let dict_lang = normalize_lang(dict_lang);
    if dict_lang.is_empty() {
        return false;
    }
    if current_lang == lang::AUTO {
        return lang::detect(text)
            .map(|detected| lang_eq(&dict_lang, &normalize_lang(detected)))
            .unwrap_or(false);
    }
    lang_eq(&dict_lang, &normalize_lang(current_lang))
}

fn normalize_lang(code: &str) -> String {
    code.trim().replace('_', "-").to_ascii_lowercase()
}

/// en-US 与 en 视为同一语族；zh-CN 与 zh 同理。
fn lang_eq(a: &str, b: &str) -> bool {
    a == b || a.split('-').next() == b.split('-').next()
}

/// 展开 ~ 开头的路径，方便用户在配置里写家目录。
fn expand_path(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    } else if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

/// 状态栏里展示的来源名称：优先用配置的 name，留空时用文件名。
fn display_name(entry: &DictionaryConfig) -> String {
    let name = entry.name.trim();
    if !name.is_empty() {
        return name.to_string();
    }
    let path = Path::new(&entry.path);
    path.file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| entry.path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_entries_by_separators() {
        assert_eq!(split_entry("hello\t你好"), Some(("hello", "你好")));
        assert_eq!(split_entry("hello: 你好"), Some(("hello", " 你好")));
        assert_eq!(split_entry("hello：你好"), Some(("hello", "你好")));
        assert_eq!(split_entry("hello=你好"), Some(("hello", "你好")));
        assert_eq!(split_entry("hello 你好"), Some(("hello", "你好")));
        assert_eq!(split_entry("hello"), None);
        // 释义里的分隔符保留在释义中。
        assert_eq!(split_entry("set: 放置; 集合"), Some(("set", " 放置; 集合")));
    }

    #[test]
    fn parses_lines_into_indexes() {
        let (forward, reverse) = parse_lines(
            "# 注释\n\nhello\t你好\nHELLO\t你好\napple pie\t苹果派\nlonely\n",
        );
        // 大小写合并到同一条目，重复释义去重。
        assert_eq!(forward["hello"], vec!["你好"]);
        assert_eq!(forward["apple pie"], vec!["苹果派"]);
        assert_eq!(reverse["你好"], vec!["hello"]);
        assert_eq!(reverse["苹果派"], vec!["apple pie"]);
        // 没有释义的行会被跳过。
        assert!(!forward.contains_key("lonely"));
    }

    #[test]
    fn splits_ecdict_style_definitions_for_reverse_lookup() {
        let (_, reverse) = parse_lines(
            "apple\t/'æpl/ n. 苹果, 家伙\n\
             apple\t[医] 苹果\n\
             good\t/gud/ a. 好的, 优良的\n\
             hood\t/hʊd/ n. 罩；风帽；（布质）面罩\n\
             5-hydroxytryptamine\t[医]血清素，血清紧张素\n\
             cover\t/v/ vt. 覆盖；使(马,鹰等)戴头罩\n",
        );
        // 音标、词性、方括号标签被去掉，单个义项可检索。
        assert_eq!(reverse["苹果"], vec!["apple"]);
        assert_eq!(reverse["家伙"], vec!["apple"]);
        assert_eq!(reverse["好的"], vec!["good"]);
        assert_eq!(reverse["优良的"], vec!["good"]);
        assert_eq!(reverse["罩"], vec!["hood"]);
        assert_eq!(reverse["风帽"], vec!["hood"]);
        assert_eq!(reverse["血清素"], vec!["5-hydroxytryptamine"]);
        assert_eq!(reverse["血清紧张素"], vec!["5-hydroxytryptamine"]);
        // 不带空格的半角逗号不拆，整体作为一个义项。
        assert!(reverse.contains_key("使(马,鹰等)戴头罩"));
        // 整条释义（含音标/词性）不再作为反向键。
        assert!(!reverse.contains_key("/'æpl/ n. 苹果, 家伙"));
    }

    #[test]
    fn normalizes_queries() {
        assert_eq!(normalize_query("  hello  ").as_deref(), Some("hello"));
        assert_eq!(normalize_query("hello\nworld"), None);
        assert_eq!(normalize_query("   "), None);
    }

    #[test]
    fn matches_language_families() {
        assert!(lang_eq("en", "en-us"));
        assert!(lang_eq("zh-cn", "zh"));
        assert!(!lang_eq("en", "zh"));
        assert!(lang_matches("en", "auto", "hello world"));
        assert!(!lang_matches("en", "auto", "你好"));
        assert!(lang_matches("en_us", "en", "x"));
        assert!(!lang_matches("", "en", "x"));
    }

    #[test]
    fn strips_trailing_punctuation_when_looking_up() {
        let (forward, _) = parse_lines("hello\t你好\n");
        assert_eq!(find(&forward, "hello.").unwrap(), &vec!["你好".to_string()]);
        assert_eq!(find(&forward, "HELLO!").unwrap(), &vec!["你好".to_string()]);
        assert!(find(&forward, "goodbye").is_none());
    }

    #[test]
    fn lookup_prefers_dictionary_over_api() {
        let dir =
            std::env::temp_dir().join(format!("translateapp-dict-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("en-zh.txt");
        std::fs::write(&path, "hello\t你好\napple pie\t苹果派\n").unwrap();

        let mut config = Config::default();
        config.source_lang = "en".into();
        config.target_lang = "zh-CN".into();
        config.dictionaries.push(DictionaryConfig {
            name: "英汉词典".into(),
            path: path.to_string_lossy().into_owned(),
            source_lang: "en".into(),
            target_lang: "zh-CN".into(),
        });

        // 正向命中。
        let output = lookup(&config, "hello").unwrap();
        assert_eq!(output.text, "你好");
        assert_eq!(output.provider, "英汉词典");

        // 短语、大小写、末尾标点。
        assert_eq!(lookup(&config, "apple pie").unwrap().text, "苹果派");
        assert_eq!(lookup(&config, "HELLO").unwrap().text, "你好");
        assert_eq!(lookup(&config, "hello.").unwrap().text, "你好");

        // 未命中、多行文本不查词典。
        assert!(lookup(&config, "goodbye").is_none());
        assert!(lookup(&config, "hello\nworld").is_none());

        // 方向不符时不命中。
        let mut wrong = config.clone();
        wrong.source_lang = "ja".into();
        assert!(lookup(&wrong, "hello").is_none());

        // 反向：汉→英 时用逆向索引。
        let mut reverse_config = Config::default();
        reverse_config.source_lang = "zh-CN".into();
        reverse_config.target_lang = "en".into();
        reverse_config.dictionaries = config.dictionaries.clone();
        assert_eq!(
            lookup(&reverse_config, "苹果派").unwrap().text,
            "apple pie"
        );

        // 源语言 auto 时按探测结果匹配。
        let mut auto_config = Config::default();
        auto_config.source_lang = "auto".into();
        auto_config.target_lang = "zh-CN".into();
        auto_config.dictionaries = config.dictionaries.clone();
        assert_eq!(lookup(&auto_config, "hello").unwrap().text, "你好");

        let _ = std::fs::remove_dir_all(&dir);
    }
}