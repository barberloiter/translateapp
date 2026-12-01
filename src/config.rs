use std::path::PathBuf;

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
    /// OpenAI 兼容请求体是否附带顶层的 source_lang / target_lang。
    /// 留空时自动判断：本地 endpoint 默认开启，官方/远程服务默认关闭。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_lang_fields: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Behavior {
    #[serde(default)]
    pub auto_speak: bool,
    #[serde(default)]
    pub auto_selection: bool,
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
    #[serde(default)]
    pub behavior: Behavior,
    #[serde(default)]
    pub ui: Ui,
    #[serde(default)]
    pub tui: Tui,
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
                send_lang_fields: None,
            }],
            behavior: Behavior::default(),
            ui: Ui::default(),
            tui: Tui::default(),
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
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("创建配置目录失败: {}", dir.display()))?;
        }
        let text = toml::to_string_pretty(&Config::default()).context("序列化默认配置失败")?;
        std::fs::write(&path, text).with_context(|| format!("写入配置失败: {}", path.display()))?;
        tracing::info!(path = %path.display(), "已生成默认配置");
    }
    Ok(path)
}

pub fn load() -> Result<Config> {
    let path = ensure()?;
    let text = std::fs::read_to_string(&path)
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

pub fn save(config: &Config) -> Result<()> {
    let path = ensure()?;
    let text = toml::to_string_pretty(config).context("序列化配置失败")?;
    std::fs::write(&path, text).with_context(|| format!("写入配置失败: {}", path.display()))?;
    Ok(())
}

pub fn active_provider(config: &Config) -> Option<&ProviderConfig> {
    config.providers.iter().find(|p| p.enabled)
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
