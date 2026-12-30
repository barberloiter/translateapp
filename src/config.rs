use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

fn default_target() -> String {
    "zh-CN".into()
}

fn default_source() -> String {
    "auto".into()
}

fn default_ocr_langs() -> String {
    "chi_sim+eng".into()
}

fn default_enabled() -> bool {
    true
}

fn default_launch_mode() -> String {
    "window".into()
}

fn default_ui_language() -> String {
    crate::i18n::AUTO.into()
}

fn default_theme_accent() -> String {
    "#5b6cff".into()
}

fn default_theme_background() -> String {
    "#1d2025".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub name: String,
    /// openai | deepl | libre
    pub kind: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// 该模型是否支持图片输入：开启后截图翻译会优先把图片交给模型，
    /// 而不是始终使用系统 OCR。仅 OpenAI 兼容服务支持。
    #[serde(default)]
    pub vision: bool,
    /// OpenAI 兼容请求体是否附带顶层的 source_lang / target_lang。
    /// 留空时自动判断：本地 endpoint 默认开启，官方/远程服务默认关闭。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_lang_fields: Option<bool>,
}

/// 本地词典条目：查询词语时优先使用，未命中再调用翻译 API。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DictionaryConfig {
    /// 词典显示名称（作为译文来源展示）；留空时使用文件名。
    #[serde(default)]
    pub name: String,
    /// 词典文件路径，支持 ~ 展开。
    pub path: String,
    /// 词典的源语言，如 en。
    pub source_lang: String,
    /// 词典的目标语言，如 zh-CN。
    pub target_lang: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Behavior {
    #[serde(default)]
    pub auto_speak: bool,
    #[serde(default)]
    pub auto_selection: bool,
    /// 用“输入翻译”拉起界面时，是否自动填入最近一次选区。
    #[serde(default)]
    pub auto_input_selection: bool,
    /// 朗读时优先使用的语言代码（如 "en"）。设置后：若源语言与之匹配则朗读原文，
    /// 否则朗读译文。留空（默认）时始终朗读译文。源语言为 "auto" 时无法匹配，回退译文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speak_lang: Option<String>,
}

/// 主题配色，保存用户输入的 6 位十六进制颜色（可带 #）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Theme {
    #[serde(default = "default_theme_accent")]
    pub accent: String,
    #[serde(default = "default_theme_background")]
    pub background: String,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            accent: default_theme_accent(),
            background: default_theme_background(),
        }
    }
}

pub type Rgb = (u8, u8, u8);

/// 解析 `1f1f1f` / `#1f1f1f` 形式的颜色。
pub fn parse_hex_color(value: &str) -> Option<Rgb> {
    let value = value.trim();
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let red = u8::from_str_radix(&value[0..2], 16).ok()?;
    let green = u8::from_str_radix(&value[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&value[4..6], 16).ok()?;
    Some((red, green, blue))
}

pub fn hex_color(rgb: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2)
}

/// 由主题色和背景色推导出界面实际使用的颜色。
/// 背景偏亮时自动使用深色文字，避免浅色主题下看不清。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub accent: Rgb,
    pub background: Rgb,
    pub foreground: Rgb,
    pub muted: Rgb,
    pub border: Rgb,
}

impl Default for Palette {
    fn default() -> Self {
        Self::from_theme(&Theme::default())
    }
}

impl Palette {
    pub fn from_theme(theme: &Theme) -> Self {
        let background =
            parse_hex_color(&theme.background).unwrap_or((0x1d, 0x20, 0x25));
        let accent = parse_hex_color(&theme.accent).unwrap_or((0x5b, 0x6c, 0xff));
        let luminance =
            0.299 * background.0 as f32 + 0.587 * background.1 as f32 + 0.114 * background.2 as f32;
        let (foreground, muted, border) = if luminance > 150.0 {
            ((0x1b, 0x1d, 0x22), (0x5a, 0x61, 0x70), (0xc4, 0xc9, 0xd2))
        } else {
            ((0xf2, 0xf4, 0xf8), (0x8b, 0x92, 0x9e), (0x3a, 0x3f, 0x47))
        };
        Self {
            accent,
            background,
            foreground,
            muted,
            border,
        }
    }

    pub fn accent_hex(&self) -> String {
        hex_color(self.accent)
    }

    pub fn background_hex(&self) -> String {
        hex_color(self.background)
    }

    pub fn foreground_hex(&self) -> String {
        hex_color(self.foreground)
    }

    pub fn muted_hex(&self) -> String {
        hex_color(self.muted)
    }

    pub fn border_hex(&self) -> String {
        hex_color(self.border)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ui {
    /// auto：跟随系统；其余为具体语言代码（zh-CN、en、ja…）。
    #[serde(default = "default_ui_language")]
    pub language: String,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            language: default_ui_language(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tui {
    /// window：每次快捷键新开一个终端窗口；resident：常驻一个窗口，快捷键只把它提到最前。
    #[serde(default = "default_launch_mode")]
    pub launch_mode: String,
}

impl Default for Tui {
    fn default() -> Self {
        Self {
            launch_mode: default_launch_mode(),
        }
    }
}

impl Tui {
    pub fn is_resident(&self) -> bool {
        self.launch_mode.eq_ignore_ascii_case("resident")
    }
}

/// 窗口几何与字体设置。全部可选，只影响 TranslateApp 自己的窗口
/// （TUI 终端窗口 / 划词弹窗），不影响其他终端窗口。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Window {
    /// TUI 窗口宽度（逻辑像素）。仅在 niri 下生效（程序启动 TUI 后
    /// 通过 niri IPC 调整自己的窗口）；未设置时用内置默认值。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_width: Option<u32>,
    /// TUI 窗口高度（逻辑像素）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tui_height: Option<u32>,
    /// kitty 字体大小（磅，可带小数）。仅对程序新开的 kitty 窗口生效
    /// （`kitty -o font_size=N`），已有终端窗口与其他终端不受影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
}

impl Window {
    /// TUI 窗口尺寸；未设置或非法（≤0）时返回 None（用内置默认值）。
    pub fn tui_size(&self) -> Option<(u32, u32)> {
        let width = self.tui_width?;
        let height = self.tui_height?;
        (width > 0 && height > 0).then_some((width, height))
    }

    /// 合法的 kitty 字体大小；未设置或非法（≤0 / 非有限值）时返回 None。
    /// 非法值绝不下发给 kitty——kitty 收到非法 font_size 会拒绝启动。
    pub fn valid_font_size(&self) -> Option<f64> {
        let size = self.font_size?;
        (size.is_finite() && size > 0.0).then_some(size)
    }

    pub fn is_empty(&self) -> bool {
        self.tui_width.is_none() && self.tui_height.is_none() && self.font_size.is_none()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    #[serde(default = "default_target")]
    pub target_lang: String,
    #[serde(default = "default_source")]
    pub source_lang: String,
    #[serde(default = "default_ocr_langs")]
    pub ocr_langs: String,
    #[serde(default)]
    pub providers: Vec<ProviderConfig>,
    /// 当前选用的翻译服务名称（在设置界面里切换）。
    /// 留空时回退到第一个 `enabled = true` 的服务，兼容旧配置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider: Option<String>,
    /// 本地词典列表；查询词语时优先使用，未命中再调用翻译 API。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dictionaries: Vec<DictionaryConfig>,
    #[serde(default)]
    pub behavior: Behavior,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub tui: Tui,
    /// 窗口几何与字体（可选；全空时不写入配置文件）。
    #[serde(default, skip_serializing_if = "Window::is_empty")]
    pub window: Window,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            target_lang: default_target(),
            source_lang: default_source(),
            ocr_langs: default_ocr_langs(),
            providers: vec![ProviderConfig {
                name: "openai".into(),
                kind: "openai".into(),
                endpoint: Some("https://api.openai.com/v1".into()),
                api_key: String::new(),
                model: Some("gpt-4o-mini".into()),
                enabled: true,
                vision: false,
                send_lang_fields: None,
            }],
            active_provider: None,
            dictionaries: Vec::new(),
            behavior: Behavior::default(),
            ui: Ui::default(),
            theme: Theme::default(),
            tui: Tui::default(),
            window: Window::default(),
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("translateapp")
        .join("config.toml")
}

pub fn ensure() -> Result<PathBuf> {
    let path = config_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
        set_mode(dir, 0o700)?;
    }
    if !path.exists() {
        let text = toml::to_string_pretty(&Config::default()).context("序列化默认配置失败")?;
        write_private(&path, &text)?;
        tracing::info!(path = %path.display(), "已生成默认配置");
    } else {
        // 兼容旧版本写出的 0644 配置，避免 API key 被其他用户读取。
        set_mode(&path, 0o600)?;
    }
    Ok(path)
}

/// 最近一次加载/保存的配置快照。用 (mtime, size) 判断文件是否变化，
/// 命中时跳过 ensure/读取/解析，减少热路径上的系统调用与 TOML 解析。
struct CachedConfig {
    config: Config,
    modified: Option<SystemTime>,
    size: u64,
}

static CONFIG_CACHE: LazyLock<Mutex<Option<CachedConfig>>> = LazyLock::new(|| Mutex::new(None));

fn lock_cache() -> std::sync::MutexGuard<'static, Option<CachedConfig>> {
    CONFIG_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn store_cache(config: &Config, modified: Option<SystemTime>, size: u64) {
    *lock_cache() = Some(CachedConfig {
        config: config.clone(),
        modified,
        size,
    });
}

/// 读取并解析配置文件；顺手清理旧版本遗留的 [appearance] 段。
fn read_and_parse(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("读取配置失败: {}", path.display()))?;
    let config: Config = toml::from_str(&text)
        .with_context(|| format!("解析配置失败: {}", path.display()))?;
    // 旧版本写入的 [appearance] 段（背景图/透明度已移除）在加载时顺手清理。
    if text.contains("[appearance") {
        if let Err(err) = save(&config) {
            tracing::warn!(error = %err, "清理旧配置中的外观段失败");
        }
    }
    Ok(config)
}

pub fn load() -> Result<Config> {
    let path = config_path();

    // 文件存在时先用 (mtime, size) 探测缓存；命中即返回，跳过 ensure/读取/解析。
    // 外部（如设置界面）改动配置后 mtime 会变，这里自然失效并重新读取。
    if let Ok(meta) = std::fs::metadata(&path) {
        let modified = meta.modified().ok();
        let size = meta.len();
        if let Some(cached) = lock_cache().as_ref() {
            if cached.modified == modified && cached.size == size {
                return Ok(cached.config.clone());
            }
        }
        let config = read_and_parse(&path)?;
        // read_and_parse 可能触发了 [appearance] 清理并重写文件，重新取一次 mtime/size。
        let (modified, size) = std::fs::metadata(&path)
            .map(|m| (m.modified().ok(), m.len()))
            .unwrap_or((modified, size));
        store_cache(&config, modified, size);
        return Ok(config);
    }

    // 文件不存在（首次运行或被删除）：ensure 生成默认配置后再读取。
    let path = ensure()?;
    let config = read_and_parse(&path)?;
    if let Ok(meta) = std::fs::metadata(&path) {
        store_cache(&config, meta.modified().ok(), meta.len());
    }
    Ok(config)
}

pub fn save(config: &Config) -> Result<()> {
    let path = ensure()?;
    let text = toml::to_string_pretty(config).context("序列化配置失败")?;
    write_private(&path, &text)?;
    // 写入后同步缓存，避免紧接着的 load 再读一遍盘。
    if let Ok(meta) = std::fs::metadata(&path) {
        store_cache(config, meta.modified().ok(), meta.len());
    }
    Ok(())
}

/// 配置可能包含 API key；写入临时文件后原子替换，并强制 0600。
fn write_private(path: &std::path::Path, text: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), stamp));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("创建配置临时文件失败: {}", tmp.display()))?;
    file.write_all(text.as_bytes())
        .with_context(|| format!("写入配置临时文件失败: {}", tmp.display()))?;
    file.sync_all()
        .with_context(|| format!("同步配置临时文件失败: {}", tmp.display()))?;
    drop(file);
    let mut permissions = std::fs::metadata(&tmp)?.permissions();
    permissions.set_mode(0o600);
    std::fs::set_permissions(&tmp, permissions)?;
    std::fs::rename(&tmp, path).with_context(|| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换配置失败: {}", path.display())
    })
}

fn set_mode(path: &std::path::Path, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(mode);
    std::fs::set_permissions(path, permissions)
        .with_context(|| format!("设置权限失败: {}", path.display()))
}

/// 当前实际生效的翻译服务：优先使用 `active_provider` 指定的名称，
/// 没有指定（或名称不存在）时回退到第一个 `enabled = true` 的服务。
pub fn active_provider(config: &Config) -> Option<&ProviderConfig> {
    if let Some(name) = config.active_provider.as_deref() {
        if let Some(provider) = config.providers.iter().find(|p| p.name == name) {
            return Some(provider);
        }
    }
    config.providers.iter().find(|p| p.enabled)
}

pub fn active_provider_mut(config: &mut Config) -> Option<&mut ProviderConfig> {
    let name = config.active_provider.clone();
    if let Some(name) = name {
        if let Some(index) = config.providers.iter().position(|p| p.name == name) {
            return Some(&mut config.providers[index]);
        }
    }
    config.providers.iter_mut().find(|p| p.enabled)
}

/// 当前生效服务的名称；没有可用服务时返回 None。
pub fn active_provider_name(config: &Config) -> Option<String> {
    active_provider(config).map(|provider| provider.name.clone())
}

pub fn provider_summary(config: &Config) -> String {
    match active_provider(config) {
        Some(provider) => format!(
            "{} · {}",
            provider.name,
            provider
                .model
                .clone()
                .unwrap_or_else(|| provider.kind.clone())
        ),
        None => t!("config.no_provider").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(name: &str, enabled: bool) -> ProviderConfig {
        ProviderConfig {
            name: name.into(),
            kind: "openai".into(),
            endpoint: None,
            api_key: String::new(),
            model: Some(format!("{name}-model")),
            enabled,
            vision: false,
            send_lang_fields: None,
        }
    }

    #[test]
    fn falls_back_to_first_enabled_provider() {
        let mut config = Config::default();
        config.providers = vec![
            provider("a", false),
            provider("b", true),
            provider("c", true),
        ];
        config.active_provider = None;
        assert_eq!(active_provider_name(&config).as_deref(), Some("b"));
    }

    #[test]
    fn active_provider_name_selects_by_name() {
        let mut config = Config::default();
        config.providers = vec![provider("a", true), provider("b", true)];
        config.active_provider = Some("b".into());
        assert_eq!(active_provider_name(&config).as_deref(), Some("b"));

        // 选中的服务即使 enabled = false 也生效（用户显式选择优先）。
        config.providers[1].enabled = false;
        assert_eq!(active_provider_name(&config).as_deref(), Some("b"));
    }

    #[test]
    fn unknown_active_name_falls_back() {
        let mut config = Config::default();
        config.providers = vec![provider("a", true)];
        config.active_provider = Some("missing".into());
        assert_eq!(active_provider_name(&config).as_deref(), Some("a"));
    }

    #[test]
    fn dictionaries_round_trip_through_toml() {
        let mut config = Config::default();
        config.active_provider = Some("openai".into());
        config.dictionaries.push(DictionaryConfig {
            name: "英汉词典".into(),
            path: "~/dicts/en-zh.txt".into(),
            source_lang: "en".into(),
            target_lang: "zh-CN".into(),
        });

        // 应用保存配置时（如切换语言/服务）必须原样保留 [[dictionaries]]。
        let text = toml::to_string_pretty(&config).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.dictionaries.len(), 1);
        assert_eq!(parsed.dictionaries[0].name, "英汉词典");
        assert_eq!(parsed.dictionaries[0].path, "~/dicts/en-zh.txt");
        assert_eq!(parsed.dictionaries[0].source_lang, "en");
        assert_eq!(parsed.dictionaries[0].target_lang, "zh-CN");
        assert_eq!(parsed.active_provider.as_deref(), Some("openai"));
        assert_eq!(parsed.providers.len(), config.providers.len());
    }

    #[test]
    fn active_provider_mut_matches_active_provider() {
        let mut config = Config::default();
        config.providers = vec![provider("a", true), provider("b", true)];
        config.active_provider = Some("b".into());
        active_provider_mut(&mut config).unwrap().vision = true;
        assert!(config.providers[1].vision);
        assert!(!config.providers[0].vision);
    }

    #[test]
    fn window_section_parses_and_defaults() {
        let config: Config = toml::from_str(
            r#"
[window]
tui_width = 900
tui_height = 600
font_size = 13.5
"#,
        )
        .unwrap();
        assert_eq!(config.window.tui_size(), Some((900, 600)));
        assert_eq!(config.window.valid_font_size(), Some(13.5));
        assert!(!config.window.is_empty());

        // 旧配置没有 [window] 段：全部为 None，走内置默认值。
        let default: Config = toml::from_str("").unwrap();
        assert_eq!(default.window.tui_size(), None);
        assert_eq!(default.window.valid_font_size(), None);
        assert!(default.window.is_empty());
    }

    #[test]
    fn window_invalid_values_are_ignored() {
        // 0 是合法 u32 但语义上等于“未设置”；负数/非法字体在解析或校验层被拦下，
        // 绝不会下发给 kitty（否则终端拒绝启动）。
        let config: Config = toml::from_str("[window]\ntui_width = 0\ntui_height = 0\nfont_size = 0\n").unwrap();
        assert_eq!(config.window.tui_size(), None);
        assert_eq!(config.window.valid_font_size(), None);
    }

    #[test]
    fn empty_window_section_is_not_serialized() {
        let mut config = Config::default();
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(!text.contains("[window]"));

        config.window.tui_width = Some(800);
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("[window]"));
        assert!(text.contains("tui_width = 800"));
        // 往返解析保持一致。
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.window.tui_width, Some(800));
    }

    #[test]
    fn behavior_speak_lang_parses_and_defaults() {
        let config: Config = toml::from_str(
            r#"
[behavior]
speak_lang = "en"
auto_speak = true
"#,
        )
        .unwrap();
        assert_eq!(config.behavior.speak_lang.as_deref(), Some("en"));
        assert!(config.behavior.auto_speak);

        // 旧配置没有 speak_lang：为 None，始终朗读译文。
        let config: Config = toml::from_str("[behavior]\nauto_speak = true\n").unwrap();
        assert_eq!(config.behavior.speak_lang, None);
    }

    #[test]
    fn speak_lang_round_trip_through_toml() {
        let mut config = Config::default();
        config.behavior.speak_lang = Some("en".into());
        let text = toml::to_string_pretty(&config).unwrap();
        assert!(text.contains("speak_lang = \"en\""));
        // 往返解析保持一致。
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(parsed.behavior.speak_lang.as_deref(), Some("en"));

        // 未设置（默认）时不写入 speak_lang 键。
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!text.contains("speak_lang"));
    }
}
