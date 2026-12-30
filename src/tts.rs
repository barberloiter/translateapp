use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{anyhow, Result};

/// 朗读文本。优先使用 Microsoft Edge 在线神经语音（edge-tts-rust，
/// Read Aloud WebSocket 协议，音质远好于本地合成）；Edge 不可用
/// （网络失败 / 超时 / 无可用播放器）时回退到系统 TTS
/// （speech-dispatcher，再退回 espeak-ng）。后台执行，不阻塞 UI。
pub async fn speak(text: &str, lang: &str) -> Result<()> {
    // 朗读前先去掉音标（如 /ˈæpl/），弹窗显示不受影响；
    // 去掉后没有可朗读内容就直接返回，避免念出乱码。
    let text = strip_pronunciation(text);
    if text.trim().is_empty() {
        return Ok(());
    }
    if let Some((voice, lang_tag)) = edge_voice(lang) {
        // 网络合成加超时，避免慢网拖住回退；播放是本地操作，不计入超时。
        let synthesis =
            tokio::time::timeout(Duration::from_secs(15), synthesize_edge(&text, voice, lang_tag));
        match synthesis.await {
            Ok(Ok(path)) => {
                // mpv/ffplay 是阻塞进程调用，放到阻塞线程池里等待播放完成，
                // 播完即删除临时文件。
                let played = tokio::task::spawn_blocking(move || {
                    let played = play_audio(&path);
                    let _ = std::fs::remove_file(&path);
                    played
                })
                .await
                .unwrap_or(false);
                if played {
                    return Ok(());
                }
                tracing::debug!("Edge TTS 播放失败，回退系统 TTS");
            }
            Ok(Err(err)) => {
                tracing::debug!(error = %err, "Edge TTS 合成失败，回退系统 TTS");
            }
            Err(_) => {
                tracing::debug!("Edge TTS 合成超时，回退系统 TTS");
            }
        }
    }
    speak_system(&text, lang).await
}

/// 合成一段语音并写入临时 MP3 文件，返回文件路径。
async fn synthesize_edge(text: &str, voice: &str, lang_tag: &str) -> Result<PathBuf> {
    use edge_tts_rust::{EdgeTtsClient, SpeakOptions, DEFAULT_OUTPUT_FORMAT_MP3};

    // 复用同一个客户端（HTTP 连接池 + WebSocket 池），避免每次朗读都重建。
    // 用稳定的 OnceLock get/set；构建失败不缓存，下次朗读会重试。
    static CLIENT: std::sync::OnceLock<EdgeTtsClient> = std::sync::OnceLock::new();
    let client: &EdgeTtsClient = match CLIENT.get() {
        Some(c) => c,
        None => {
            let client = EdgeTtsClient::builder()
                .connect_timeout(Duration::from_secs(10))
                .receive_timeout(Duration::from_secs(30))
                .build()?;
            // 并发下可能已被其他线程写入，set 失败则沿用先到的客户端。
            let _ = CLIENT.set(client);
            CLIENT.get().expect("客户端已写入")
        }
    };

    // 用 MP3 输出：临时文件保持 .mp3 后缀，现有 mpv/ffplay 播放路径不变。
    let options = SpeakOptions {
        voice: voice.to_owned(),
        rate: "+0%".to_owned(),
        output_format: DEFAULT_OUTPUT_FORMAT_MP3.to_owned(),
        ..Default::default()
    };

    let result = client.synthesize(text, options).await?;
    let audio = &result.audio;
    if audio.is_empty() {
        return Err(anyhow!("Edge TTS 未返回音频"));
    }

    // 进程 id + 纳秒时间戳保证并发朗读时文件名唯一。
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "translateapp-tts-{}-{}.mp3",
        std::process::id(),
        nanos
    ));
    std::fs::write(&path, audio)?;
    tracing::debug!(voice, lang_tag, bytes = audio.len(), "Edge TTS 合成完成");
    Ok(path)
}

/// 用可用的播放器播放 MP3，等待播放结束。依次尝试 mpv、ffplay。
fn play_audio(path: &Path) -> bool {
    let players: [(&str, &[&str]); 2] = [
        ("mpv", &["--no-video", "--really-quiet"]),
        ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
    ];
    for (prog, args) in players {
        let ok = Command::new(prog)
            .args(args)
            .arg(path)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if ok {
            return true;
        }
    }
    false
}

/// 系统 TTS 回退：优先 speech-dispatcher（spd-say），失败再退回 espeak-ng。
async fn speak_system(text: &str, lang: &str) -> Result<()> {
    let text = text.to_string();
    let lang = map_lang(lang);
    tokio::task::spawn_blocking(move || {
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

/// 把应用语言代码映射到 Edge 神经语音 (voice short-name, BCP-47 tag)。
/// 语音名均对照 Microsoft 官方语音目录核实过。中文区分简/繁；
/// 未识别的语言返回 None，交给系统 TTS 回退。
fn edge_voice(lang: &str) -> Option<(&'static str, &'static str)> {
    let lower = lang.to_ascii_lowercase();
    if lower.starts_with("zh") {
        return Some(if lower.contains("tw") || lower.contains("hk") {
            ("zh-TW-HsiaoChenNeural", "zh-TW")
        } else {
            ("zh-CN-XiaoxiaoNeural", "zh-CN")
        });
    }
    let prefix = lower.split('-').next().unwrap_or(&lower);
    Some(match prefix {
        "en" => ("en-US-AriaNeural", "en-US"),
        "ja" => ("ja-JP-NanamiNeural", "ja-JP"),
        "ko" => ("ko-KR-SunHiNeural", "ko-KR"),
        "fr" => ("fr-FR-YvetteNeural", "fr-FR"),
        "de" => ("de-DE-TanjaNeural", "de-DE"),
        "es" => ("es-ES-ElviraNeural", "es-ES"),
        "ru" => ("ru-RU-SvetlanaNeural", "ru-RU"),
        "pt" => ("pt-BR-FranciscaNeural", "pt-BR"),
        "it" => ("it-IT-IsabellaNeural", "it-IT"),
        "ar" => ("ar-SA-ZariyahNeural", "ar-SA"),
        "th" => ("th-TH-PremwadeeNeural", "th-TH"),
        "vi" => ("vi-VN-HoaiMyNeural", "vi-VN"),
        "id" => ("id-ID-GadisNeural", "id-ID"),
        "tr" => ("tr-TR-EmelNeural", "tr-TR"),
        "nl" => ("nl-NL-ColetteNeural", "nl-NL"),
        "pl" => ("pl-PL-ZofiaNeural", "pl-PL"),
        "uk" => ("uk-UA-PolinaNeural", "uk-UA"),
        "hi" => ("hi-IN-SwaraNeural", "hi-IN"),
        _ => return None,
    })
}

/// 系统 TTS 用的短语言码（spd-say / espeak-ng）。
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

/// 去掉文本中的音标片段（如 `/ˈæpl/`），供 TTS 朗读前清洗。
/// 只删除“内容含 IPA 字符且不太长（≤40 字符）”的 `/.../` 片段；
/// `and/or`、`他/她` 这类普通斜杠分隔保留原样。删除后整理多余空白。
fn strip_pronunciation(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '/' {
            // 找闭合斜杠；未闭合的 `/` 一律保留。
            if let Some(offset) = chars[i + 1..].iter().position(|&c| c == '/') {
                let end = i + 1 + offset;
                let content: String = chars[i + 1..end].iter().collect();
                let ipa = content.chars().any(is_ipa_char);
                // 非空、含 IPA、长度合理才当作音标删除，避免误伤长句。
                if !content.is_empty() && ipa && content.chars().count() <= 40 {
                    i = end + 1;
                    continue;
                }
            }
            out.push('/');
            i += 1;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    tidy_whitespace(&out)
}

/// 判断单个字符是否属于 IPA 音标相关 Unicode 区段。
fn is_ipa_char(c: char) -> bool {
    matches!(c as u32,
        0x0250..=0x02AF   // IPA Extensions（æ ɛ ʊ ə ...）
        | 0x02B0..=0x02FF // Spacing Modifier Letters（ˈ ˌ ː ʰ ...）
        | 0x1D00..=0x1D7F // Phonetic Extensions
        | 0x1D80..=0x1DBF // Phonetic Extensions Supplement
        | 0x0300..=0x036F // Combining Diacritical Marks
    )
}

/// 保守地整理空白：折叠连续空白为单个空格、去掉标点前的空格、
/// 去掉首尾空白。只动空白，不删任何真实词。
fn tidy_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            // 行首空白直接跳过；连续空白只留一个。
            if !out.is_empty() {
                prev_space = true;
            }
        } else {
            if prev_space {
                // 标点紧跟前词，不留空格（如 "word ." → "word."）。
                if !is_punct(c) {
                    out.push(' ');
                }
                prev_space = false;
            }
            out.push(c);
        }
    }
    out
}

/// 判断是否为常见中英文标点（用于去掉其前面的多余空格）。
fn is_punct(c: char) -> bool {
    matches!(c,
        ',' | '.' | '!' | '?' | ';' | ':' | ')' | ']' | '}'
        | '，' | '。' | '！' | '？' | '；' | '：' | '、' | '）' | '】' | '》'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_voice_covers_every_app_language() {
        // 应用支持的全部具体语言都必须能映射到 Edge 语音。
        let langs = [
            "zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es", "ru", "pt",
            "it", "ar", "th", "vi", "id", "tr", "nl", "pl", "uk", "hi",
        ];
        for lang in langs {
            let (voice, tag) = edge_voice(lang).unwrap_or_else(|| panic!("{lang} 缺少 Edge 语音映射"));
            assert!(!voice.is_empty() && !tag.is_empty(), "{lang} 映射为空");
            // 语音名的 locale 前缀应与 BCP-47 tag 一致。
            assert!(
                voice.to_ascii_lowercase().starts_with(&tag.to_lowercase()),
                "{lang}: voice {voice} 与 tag {tag} 不一致"
            );
        }
    }

    #[test]
    fn edge_voice_chinese_distinguishes_scripts() {
        assert_eq!(edge_voice("zh-CN").unwrap().0, "zh-CN-XiaoxiaoNeural");
        assert_eq!(edge_voice("zh-TW").unwrap().0, "zh-TW-HsiaoChenNeural");
        // 裸 "zh" 默认简体。
        assert_eq!(edge_voice("zh").unwrap().0, "zh-CN-XiaoxiaoNeural");
    }

    #[test]
    fn edge_voice_unknown_or_auto_falls_back() {
        // auto / 未识别语言返回 None，交给系统 TTS 回退。
        assert!(edge_voice("auto").is_none());
        assert!(edge_voice("sv").is_none());
        assert!(edge_voice("").is_none());
    }

    #[test]
    fn edge_voice_is_case_insensitive() {
        assert_eq!(edge_voice("EN").unwrap().0, edge_voice("en").unwrap().0);
        assert_eq!(edge_voice("JA").unwrap().0, edge_voice("ja").unwrap().0);
    }

    #[test]
    fn strip_pronunciation_removes_leading_phonetic() {
        // 词典结果开头的音标要删掉，释义保留。
        assert_eq!(strip_pronunciation("/ˈæpl/ n. 苹果, 家伙"), "n. 苹果, 家伙");
    }

    #[test]
    fn strip_pronunciation_keeps_plain_slashes() {
        // 不含 IPA 的斜杠分隔原样保留。
        assert_eq!(strip_pronunciation("and/or"), "and/or");
        assert_eq!(strip_pronunciation("他/她"), "他/她");
        assert_eq!(strip_pronunciation("w/w"), "w/w");
    }

    #[test]
    fn strip_pronunciation_handles_mid_and_multiple() {
        assert_eq!(strip_pronunciation("Hello /həˈloʊ/ world"), "Hello world");
        assert_eq!(strip_pronunciation("word /ˈwɜːd/ means 意思"), "word means 意思");
        // 多个音标片段都要删掉，只剩空白时返回空串。
        assert_eq!(strip_pronunciation("/ˈheloʊ/ /həˈloʊ/"), "");
    }

    #[test]
    fn strip_pronunciation_keeps_unterminated_slash() {
        // 未闭合的 `/` 一律保留。
        assert_eq!(strip_pronunciation("a / b /c"), "a / b /c");
    }

    /// 联网冒烟测试：验证 Edge TTS 协议与所选语音名仍然有效。
    /// 需要网络，默认忽略；用 `cargo test --release -- --ignored` 运行。
    #[test]
    #[ignore = "需要网络"]
    fn edge_tts_synthesizes_real_audio() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            use edge_tts_rust::{EdgeTtsClient, SpeakOptions, DEFAULT_OUTPUT_FORMAT_MP3};
            // 关闭预热，避免后台任务干扰测试。
            let client = EdgeTtsClient::builder()
                .ws_warmup(false)
                .build()
                .unwrap();
            for (text, voice) in [
                ("你好，世界", "zh-CN-XiaoxiaoNeural"),
                ("Hello world", "en-US-AriaNeural"),
                ("Bonjour le monde", "fr-FR-YvetteNeural"),
            ] {
                let options = SpeakOptions {
                    voice: voice.to_owned(),
                    output_format: DEFAULT_OUTPUT_FORMAT_MP3.to_owned(),
                    ..Default::default()
                };
                let result = client
                    .synthesize(text, options)
                    .await
                    .unwrap_or_else(|e| panic!("{voice} 合成失败: {e}"));
                let bytes = result.audio.len();
                assert!(bytes > 1000, "{voice} 返回音频过小: {bytes} bytes");
                println!("{voice}: {bytes} bytes");
            }
        });
    }
}
