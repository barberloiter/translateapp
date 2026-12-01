use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use ashpd::desktop::screenshot::Screenshot;

/// 框选屏幕区域并返回截图文件。
///
/// KDE 下优先用 Spectacle 的选区模式：直接进入框选浮层，
/// 不经过 xdg-desktop-portal 的授权弹窗，也不会把 Spectacle 主界面截进去。
/// 其他桌面回退到 portal 的交互式截图。
pub async fn capture() -> Result<PathBuf> {
    if is_kde() && which("spectacle").is_some() {
        // KDE 下直接用 Spectacle；用户取消时不要把 portal 对话框再弹一遍。
        return capture_spectacle().await;
    }
    capture_portal().await
}

fn is_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .map(|value| value.to_ascii_uppercase().contains("KDE"))
        .unwrap_or(false)
}

fn which(program: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

fn output_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0);
    base.join(format!("translateapp-ocr-{stamp}.png"))
}

async fn capture_spectacle() -> Result<PathBuf> {
    let path = output_path();
    let _ = std::fs::remove_file(&path);

    tokio::time::timeout(
        Duration::from_secs(180),
        tokio::process::Command::new("spectacle")
            .args(["-r", "-b", "-n", "-o"])
            .arg(&path)
            .status(),
    )
    .await
    .context("Spectacle 截图超时")?
    .context("启动 Spectacle 失败（请安装 spectacle）")?;

    if !path.exists() || file_len(&path) == 0 {
        bail!("截图已取消（Spectacle 未生成图片）");
    }
    Ok(path)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

async fn capture_portal() -> Result<PathBuf> {
    let response = Screenshot::request()
        .interactive(true)
        .modal(true)
        .send()
        .await
        .context("调用截图 portal 失败（请确认 xdg-desktop-portal 正在运行）")?
        .response()
        .context("截图被取消或 portal 返回错误")?;

    let uri = response.uri();
    let path = uri
        .to_file_path()
        .map_err(|_| anyhow!("截图返回了非本地文件 URI: {uri}"))?;

    if !path.exists() || file_len(&path) == 0 {
        return Err(anyhow!("截图文件不存在或为空: {}", path.display()));
    }
    Ok(path)
}
