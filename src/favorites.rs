//! 收藏持久化：`~/.config/translateapp/favorites.jsonl`，每行一条。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Favorite {
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub source_lang: String,
    #[serde(default)]
    pub target_lang: String,
    #[serde(default)]
    pub created_at: u64,
}

impl Favorite {
    pub fn new(source: &str, target: &str, source_lang: &str, target_lang: &str) -> Self {
        Self {
            source: source.to_string(),
            target: target.to_string(),
            source_lang: source_lang.to_string(),
            target_lang: target_lang.to_string(),
            created_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or(0),
        }
    }
}

pub fn path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("translateapp")
        .join("favorites.jsonl")
}

pub fn load() -> Vec<Favorite> {
    let Ok(text) = std::fs::read_to_string(path()) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<Favorite>(line).ok())
        .collect()
}

pub fn is_favorited(source: &str, target: &str) -> bool {
    load()
        .iter()
        .any(|item| item.source == source && item.target == target)
}

/// 已存在则删除，否则追加；返回操作后是否处于收藏状态。
pub fn toggle(favorite: Favorite) -> bool {
    let mut items = load();
    if let Some(index) = items
        .iter()
        .position(|item| item.source == favorite.source && item.target == favorite.target)
    {
        items.remove(index);
        let _ = write(&items);
        false
    } else {
        items.push(favorite);
        let _ = write(&items);
        true
    }
}

fn write(items: &[Favorite]) -> Result<()> {
    let path = path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("创建目录失败: {}", dir.display()))?;
    }
    let mut text = String::new();
    for item in items {
        text.push_str(&serde_json::to_string(item).context("序列化收藏失败")?);
        text.push('\n');
    }
    std::fs::write(&path, text).with_context(|| format!("写入收藏失败: {}", path.display()))
}
