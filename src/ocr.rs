use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};

/// 调用系统 tesseract 做 OCR。
/// Debian 需安装 tesseract-ocr 及对应语言包（如 tesseract-ocr-chi-sim）。
pub async fn recognize(path: &Path, langs: &str) -> Result<String> {
    let mut command = tokio::process::Command::new("tesseract");
    command
        .kill_on_drop(true)
        .arg(path)
        .arg("stdout")
        .arg("-l")
        .arg(langs);
    let output = tokio::time::timeout(Duration::from_secs(90), command.output())
        .await
        .context("tesseract 执行超时")?
        .context("启动 tesseract 失败（请安装 tesseract-ocr）")?;

    if !output.status.success() {
        bail!(
            "tesseract 失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        bail!("未识别到文字");
    }
    Ok(text)
}
