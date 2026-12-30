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
//!
//! 为了在几十万到上百万词条时保持低内存与快速查询，索引不使用
//! `HashMap<String, Vec<String>>`（每个键/值都有独立堆分配），而是把
//! 所有文本放进一个连续 `String` arena，再用按字节序排序的紧凑条目数组
//! 记录区间偏移，查询时二分查找；加载后不再保留原始文件内容。

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use crate::config::{Config, DictionaryConfig};
use crate::lang;
use crate::translate::Output;

/// `arena` 中的一段字节区间。
#[derive(Clone, Copy, Debug)]
struct Span {
    start: u32,
    len: u32,
}

impl Span {
    fn get<'a>(&self, arena: &'a str) -> &'a str {
        let start = self.start as usize;
        &arena[start..start + self.len as usize]
    }
}

/// 一条索引记录：键与值都是 `Index::arena` 中的区间。
#[derive(Clone, Copy)]
struct Entry {
    key: Span,
    value: Span,
}

/// 一个词典文件加载后的紧凑索引（正向 + 反向），按 key 字节序排序。
struct Index {
    arena: String,
    forward: Vec<Entry>,
    reverse: Vec<Entry>,
}

/// 一个词典文件加载后的条目索引。
struct DictData {
    /// 文件修改时间；变化时重新加载。
    modified: Option<SystemTime>,
    size: u64,
    index: Index,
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
            if let Some(text) = data.index.lookup_forward(&query) {
                return Some(Output { text, provider: name });
            }
        }

        // 反向：当前方向是词典的逆向（如词典为英→汉，当前为汉→英）。
        if lang_matches(&entry.target_lang, &config.source_lang, &query)
            && lang_matches(&entry.source_lang, &config.target_lang, &query)
        {
            if let Some(text) = data.index.lookup_reverse(&query) {
                return Some(Output { text, provider: name });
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
            Some(index) => {
                cache.insert(
                    path.clone(),
                    DictData {
                        modified,
                        size,
                        index,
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

fn parse_file(path: &Path) -> Option<Index> {
    let file = std::fs::File::open(path).ok()?;
    let capacity = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
    parse_reader(BufReader::new(file), capacity)
}

fn parse_reader(reader: impl BufRead, capacity: usize) -> Option<Index> {
    let mut builder = Builder::new(capacity);
    for line in reader.lines() {
        let line = line.ok()?;
        builder.add_line(&line);
    }
    Some(builder.finish())
}

struct Builder {
    arena: String,
    forward: Vec<Entry>,
    reverse: Vec<Entry>,
}

impl Builder {
    fn new(capacity: usize) -> Self {
        // arena 除了原文释义，还要存词条和拆出的反查义项键，约为文件大小的
        // 2～2.5 倍；一次性预留避免加载过程中反复翻倍扩容造成内存峰值。
        Self {
            arena: String::with_capacity(capacity.saturating_mul(5) / 2),
            forward: Vec::new(),
            reverse: Vec::new(),
        }
    }

    fn push_str(&mut self, text: &str) -> Span {
        let start = self.arena.len();
        debug_assert!(start + text.len() <= u32::MAX as usize);
        self.arena.push_str(text);
        Span {
            start: start as u32,
            len: text.len() as u32,
        }
    }

    fn push_lower(&mut self, text: &str) -> Span {
        if text.chars().any(char::is_uppercase) {
            let lower = text.to_lowercase();
            self.push_str(&lower)
        } else {
            self.push_str(text)
        }
    }

    fn add_line(&mut self, raw: &str) {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            return;
        }
        let Some((word, definition)) = split_entry(line) else {
            return;
        };
        let word = word.trim();
        let definition = definition.trim();
        if word.is_empty() || definition.is_empty() {
            return;
        }

        let word_orig = self.push_str(word);
        let word_key = if word.chars().any(char::is_uppercase) {
            self.push_lower(word)
        } else {
            word_orig
        };
        let definition_span = self.push_str(definition);
        self.forward.push(Entry {
            key: word_key,
            value: definition_span,
        });

        // 反向索引按单个义项建键：去掉音标/词性/标签前缀并拆分多个义项，
        // 这样"苹果"能命中 `apple<TAB>/ˈæpl/ n. 苹果, 家伙` 这类释义。
        for_each_meaning(definition, |meaning| {
            let key = if meaning.chars().any(char::is_uppercase) {
                self.push_lower(meaning)
            } else {
                self.push_str(meaning)
            };
            self.reverse.push(Entry {
                key,
                value: word_orig,
            });
        });
    }

    fn finish(self) -> Index {
        let Builder {
            mut arena,
            mut forward,
            mut reverse,
        } = self;
        // 稳定排序：同一个键下保持文件中的释义/词条顺序。
        forward.sort_by(|a, b| a.key.get(&arena).cmp(b.key.get(&arena)));
        reverse.sort_by(|a, b| a.key.get(&arena).cmp(b.key.get(&arena)));
        // 预留容量通常有富余，收缩到实际大小以降低常驻内存。
        forward.shrink_to_fit();
        reverse.shrink_to_fit();
        arena.shrink_to_fit();
        Index {
            arena,
            forward,
            reverse,
        }
    }
}

impl Index {
    fn lookup_forward(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        if let Some(text) = self.forward_text(&lower) {
            return Some(text);
        }
        self.forward_text(strip_query_punctuation(&lower))
            .filter(|_| {
                let stripped = strip_query_punctuation(&lower);
                !stripped.is_empty() && stripped != lower
            })
    }

    fn lookup_reverse(&self, word: &str) -> Option<String> {
        let lower = word.to_lowercase();
        if let Some(text) = self.reverse_text(&lower) {
            return Some(text);
        }
        self.reverse_text(strip_query_punctuation(&lower))
            .filter(|_| {
                let stripped = strip_query_punctuation(&lower);
                !stripped.is_empty() && stripped != lower
            })
    }

    fn forward_text(&self, key: &str) -> Option<String> {
        let mut index = lower_bound(&self.forward, &self.arena, key);
        let mut definitions: Vec<&str> = Vec::new();
        while index < self.forward.len()
            && self.forward[index].key.get(&self.arena) == key
        {
            let definition = self.forward[index].value.get(&self.arena);
            if !definitions.iter().any(|item| *item == definition) {
                definitions.push(definition);
            }
            index += 1;
        }
        if definitions.is_empty() {
            None
        } else {
            Some(definitions.join("\n"))
        }
    }

    fn reverse_text(&self, key: &str) -> Option<String> {
        let mut index = lower_bound(&self.reverse, &self.arena, key);
        let mut words: Vec<&str> = Vec::new();
        while index < self.reverse.len() && self.reverse[index].key.get(&self.arena) == key {
            let word = self.reverse[index].value.get(&self.arena);
            // 同一词条的大小写变体只保留第一条。
            if !words.iter().any(|item| item.eq_ignore_ascii_case(word)) {
                words.push(word);
            }
            index += 1;
        }
        if words.is_empty() {
            None
        } else {
            Some(words.join("\n"))
        }
    }
}

/// 返回 `entries` 中第一个 key >= `key` 的位置。
fn lower_bound(entries: &[Entry], arena: &str, key: &str) -> usize {
    let mut low = 0;
    let mut high = entries.len();
    while low < high {
        let mid = low + (high - low) / 2;
        if entries[mid].key.get(arena) < key {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

fn strip_query_punctuation(query: &str) -> &str {
    query.trim_end_matches(|ch: char| !ch.is_alphanumeric() && !ch.is_whitespace())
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

/// 把一条释义拆成可独立检索的义项依次回调：按 `；`、`，`、`、`、`;`
/// 以及"逗号+空格"（ECDICT 义项间的常见分隔）切分；不带空格的逗号
/// （如"使(马,鹰等)戴头罩"）不拆。用回调避免为每行分配 Vec。
fn for_each_meaning<'a>(definition: &'a str, mut emit: impl FnMut(&'a str)) {
    let text = strip_markers(definition);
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
            emit_fragment(&mut emit, text, start, idx);
            start = idx + ch.len_utf8();
        }
    }
    emit_fragment(&mut emit, text, start, text.len());
}

fn emit_fragment<'a>(emit: &mut impl FnMut(&'a str), text: &'a str, start: usize, end: usize) {
    let fragment = text[start..end].trim();
    if !fragment.is_empty() {
        emit(fragment);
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

    fn parse_lines(text: &str) -> Index {
        parse_reader(std::io::Cursor::new(text), text.len()).expect("valid utf8")
    }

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
        let index =
            parse_lines("# 注释\n\nhello\t你好\nHELLO\t你好\napple pie\t苹果派\nlonely\n");
        // 大小写合并到同一条目，重复释义去重。
        assert_eq!(index.lookup_forward("hello").as_deref(), Some("你好"));
        assert_eq!(index.lookup_forward("apple pie").as_deref(), Some("苹果派"));
        assert_eq!(index.lookup_reverse("你好").as_deref(), Some("hello"));
        assert_eq!(index.lookup_reverse("苹果派").as_deref(), Some("apple pie"));
        // 没有释义的行会被跳过。
        assert!(index.lookup_forward("lonely").is_none());
    }

    #[test]
    fn merges_definitions_and_words_in_order() {
        let index = parse_lines(
            "apple\t苹果\napple\t苹果\napple\t苹果公司\napple\t苹果派\napples\t苹果\n",
        );
        assert_eq!(
            index.lookup_forward("apple").as_deref(),
            Some("苹果\n苹果公司\n苹果派")
        );
        assert_eq!(
            index.lookup_reverse("苹果").as_deref(),
            Some("apple\napples")
        );
    }

    #[test]
    fn splits_ecdict_style_definitions_for_reverse_lookup() {
        let index = parse_lines(
            "apple\t/'æpl/ n. 苹果, 家伙\n\
             apple\t[医] 苹果\n\
             good\t/gud/ a. 好的, 优良的\n\
             hood\t/hʊd/ n. 罩；风帽；（布质）面罩\n\
             5-hydroxytryptamine\t[医]血清素，血清紧张素\n\
             cover\t/v/ vt. 覆盖；使(马,鹰等)戴头罩\n",
        );
        // 音标、词性、方括号标签被去掉，单个义项可检索。
        assert_eq!(index.lookup_reverse("苹果").as_deref(), Some("apple"));
        assert_eq!(index.lookup_reverse("家伙").as_deref(), Some("apple"));
        assert_eq!(index.lookup_reverse("好的").as_deref(), Some("good"));
        assert_eq!(index.lookup_reverse("优良的").as_deref(), Some("good"));
        assert_eq!(index.lookup_reverse("罩").as_deref(), Some("hood"));
        assert_eq!(index.lookup_reverse("风帽").as_deref(), Some("hood"));
        assert_eq!(
            index.lookup_reverse("血清素").as_deref(),
            Some("5-hydroxytryptamine")
        );
        assert_eq!(
            index.lookup_reverse("血清紧张素").as_deref(),
            Some("5-hydroxytryptamine")
        );
        // 不带空格的半角逗号不拆，整体作为一个义项。
        assert_eq!(
            index.lookup_reverse("使(马,鹰等)戴头罩").as_deref(),
            Some("cover")
        );
        // 整条释义（含音标/词性）不再作为反向键。
        assert!(index.lookup_reverse("/'æpl/ n. 苹果, 家伙").is_none());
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
        let index = parse_lines("hello\t你好\n");
        assert_eq!(index.lookup_forward("hello.").as_deref(), Some("你好"));
        assert_eq!(index.lookup_forward("HELLO!").as_deref(), Some("你好"));
        assert!(index.lookup_forward("goodbye").is_none());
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
