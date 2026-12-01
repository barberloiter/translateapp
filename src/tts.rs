use anyhow::Result;

/// 朗读文本。优先用 speech-dispatcher（KDE 默认集成），失败再退回 espeak-ng。
/// 后台执行，不阻塞 UI。
pub async fn speak(text: &str, lang: &str) -> Result<()> {
    let text = text.to_string();
    let lang = map_lang(lang);
    tokio::task::spawn_blocking(move || {
        use std::process::Command;

        let ok = Command::new("spd-say")
            .arg("-l")
            .arg(&lang)
            .arg("--")
            .arg(&text)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);

        if !ok {
            let _ = Command::new("espeak-ng")
                .arg("-v")
                .arg(&lang)
                .arg(&text)
                .status();
        }
    })
    .await?;
    Ok(())
}

fn map_lang(lang: &str) -> String {
    match lang.to_ascii_lowercase().as_str() {
        code if code.starts_with("zh") => "zh".into(),
        code if code.starts_with("ja") => "ja".into(),
        code if code.starts_with("ko") => "ko".into(),
        code if code.starts_with("de") => "de".into(),
        code if code.starts_with("fr") => "fr".into(),
        code if code.starts_with("es") => "es".into(),
        code if code.starts_with("ru") => "ru".into(),
        _ => "en".into(),
    }
}
