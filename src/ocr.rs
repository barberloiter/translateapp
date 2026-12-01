use std::path::Path;

use anyhow::{bail, Context, Result};

/// 调用系统 tesseract 做 OCR。
/// Debian 需安装 tesseract-ocr 及对应语言包（如 tesseract-ocr-chi-sim）。
pub async fn recognize(path: &Path, langs: &str) -> Result<String> {
    let output = tokio::process::Command::new("tesseract")
        .arg(path)
        .arg("stdout")
        .arg("-l")
        .arg(langs)
        .output()
        .await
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
