use std::io::Read;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};

const READ_TIMEOUT: Duration = Duration::from_secs(3);

/// 读取当前选区。
/// Wayland 下先读 PRIMARY selection，失败/为空再退回普通剪贴板。
pub async fn read_selection() -> Result<String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        bail!("当前会话不是 Wayland，X11 取词尚未实现");
    }

    for clipboard in [ClipboardType::Primary, ClipboardType::Regular] {
        let result = tokio::time::timeout(
            READ_TIMEOUT,
            tokio::task::spawn_blocking(move || read_wayland(clipboard)),
        )
        .await;

        if let Ok(Ok(Ok(text))) = result {
            let text = text.trim().to_string();
            if !text.is_empty() {
                return Ok(text);
            }
        }
    }

    bail!("没有读到选中文本（PRIMARY/剪贴板均为空）")
}

fn read_wayland(clipboard: ClipboardType) -> Result<String> {
    let (mut pipe, _mime) = get_contents(clipboard, Seat::Unspecified, MimeType::Text)
        .context("读取 Wayland 剪贴板失败")?;
    let mut text = String::new();
    pipe.read_to_string(&mut text)
        .context("读取剪贴板内容失败")?;
    Ok(text)
}

/// 同步读取 PRIMARY 选区，供划词监听的防抖线程使用。
/// 读取放到独立线程并加超时，避免选区所有者卡住监听。
pub fn read_primary_timeout(timeout: Duration) -> Option<String> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("selection-read".into())
        .spawn(move || {
            let text = read_wayland(ClipboardType::Primary).unwrap_or_default();
            let _ = tx.send(text);
        })
        .ok()?;
    let text = rx.recv_timeout(timeout).ok()?;
    let text = text.trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 写入普通剪贴板（用于“复制译文”）。
pub async fn write_clipboard(text: &str) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    use tokio::process::Command;

    let mut child = Command::new("wl-copy")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .context("启动 wl-copy 失败（请安装 wl-clipboard）")?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes()).await?;
        drop(stdin);
    }

    let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .context("wl-copy 超时")??;
    if !status.success() {
        bail!("wl-copy 退出码 {:?}", status.code());
    }
    Ok(())
}
