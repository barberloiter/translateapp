use anyhow::{bail, Context, Result};
use serde_json::json;
use std::path::Path;
use std::process::Stdio;

use crate::config::{active_provider, config_path, Config, ProviderConfig};
use crate::dictionary;

pub struct Output {
    pub text: String,
    pub provider: String,
}

pub async fn translate(config: &Config, text: &str) -> Result<Output> {
    // 词典优先：词语/短语先查本地词典，未命中再调用翻译 API。
    if let Some(output) = dictionary::lookup(config, text) {
        return Ok(output);
    }

    let provider = active_provider(config).context(format!(
        "未配置可用的翻译服务，请编辑 {}",
        config_path().display()
    ))?;

    let translated = match provider.kind.as_str() {
        "openai" => openai(provider, config, text).await,
        "deepl" => deepl(provider, config, text).await,
        "libre" | "libretranslate" => libre(provider, config, text).await,
        other => bail!("未知的 provider kind: {other}（支持 openai / deepl / libre）"),
    }?;

    Ok(Output {
        text: translated,
        provider: provider.name.clone(),
    })
}

/// 把截图直接交给支持图片输入的模型，由模型识别并翻译。
/// 仅 OpenAI 兼容服务可用；调用方在失败时应回退到系统 OCR。
pub async fn translate_image(config: &Config, image: &Path) -> Result<Output> {
    let provider = active_provider(config).context(format!(
        "未配置可用的翻译服务，请编辑 {}",
        config_path().display()
    ))?;

    if !provider.vision {
        bail!("{} 未开启模型图片翻译", provider.name);
    }
    if provider.kind != "openai" {
        bail!("只有 OpenAI 兼容服务支持模型图片翻译");
    }

    let key = openai_auth(provider)?;
    let endpoint = provider
        .endpoint
        .clone()
        .unwrap_or_else(|| "https://api.openai.com/v1".into());
    let url = chat_completions_url(&endpoint);
    let model = if model_is_unset(provider) {
        detect_model(&endpoint)
            .await
            .unwrap_or_else(|_| "gpt-4o-mini".into())
    } else {
        provider.model.clone().unwrap_or_default()
    };

    let bytes = std::fs::read(image)
        .with_context(|| format!("读取截图失败: {}", image.display()))?;
    let data_url = format!(
        "data:{};base64,{}",
        image_mime(image),
        base64_encode(&bytes)
    );

    let mut body = json!({
        "model": model,
        "temperature": 0.0,
        "messages": [
            {
                "role": "system",
                "content": format!(
                    "You are a translation engine. Read all the text in the image and translate it into {}. Output only the translation, without quotes or explanations.",
                    config.target_lang
                )
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": "Translate the text in this image."
                    },
                    {
                        "type": "image_url",
                        "image_url": { "url": data_url }
                    }
                ]
            }
        ]
    });

    let send_fields = provider
        .send_lang_fields
        .unwrap_or_else(|| is_local_endpoint(&endpoint));
    if send_fields {
        body["target_lang"] = json!(config.target_lang);
        if config.source_lang != "auto" {
            body["source_lang"] = json!(config.source_lang);
        }
    }

    let response = post_json(&url, key, "Bearer", &body)
        .await
        .context("请求模型图片翻译失败")?;
    let value: serde_json::Value =
        serde_json::from_str(&response.body).context("解析模型图片翻译响应失败")?;
    if !(200..300).contains(&response.status) {
        bail!("HTTP {}: {value}", response.status);
    }

    let text = value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .context("模型响应中没有译文")?;

    Ok(Output {
        text,
        provider: provider.name.clone(),
    })
}

fn image_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// 自带 base64 编码，避免为一次截图请求引入额外依赖。
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        output.push(TABLE[(b0 >> 2) as usize] as char);
        output.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    output
}

struct Response {
    status: u16,
    body: String,
}

/// 用系统 curl 发 JSON POST。
/// 相比内置 reqwest/rustls，常驻进程可以少链接 ~2MB 代码，
/// 启动和常驻内存都更低；请求延迟由网络决定，curl 进程开销可忽略。
async fn post_json(url: &str, api_key: Option<&str>, scheme: &str, body: &serde_json::Value) -> Result<Response> {
    use tokio::io::AsyncWriteExt;

    let mut command = tokio::process::Command::new("curl");
    command
        .args(["-sS", "--max-time", "30"])
        .args(["-H", "Content-Type: application/json"])
        .args(["--data-binary", "@-"])
        .args(["--write-out", "\n%{http_code}"])
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(key) = api_key {
        // 用 curl 变量展开，避免 API key 出现在进程命令行（ps）里。
        command
            .args(["--variable", "%TRANSLATEAPP_AUTH"])
            .args([
                "--expand-header",
                "Authorization: {{TRANSLATEAPP_AUTH}}",
            ])
            .env("TRANSLATEAPP_AUTH", format!("{scheme} {key}"));
    }

    let mut child = command
        .spawn()
        .context("启动 curl 失败（请安装 curl）")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.to_string().as_bytes())
            .await
            .context("写入 curl 请求体失败")?;
    }
    let output = child.wait_with_output().await.context("等待 curl 失败")?;
    if !output.status.success() {
        bail!(
            "curl 请求失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let (body, status) = stdout.rsplit_once('\n').unwrap_or((stdout.as_ref(), "0"));
    let status = status.trim().parse::<u16>().unwrap_or(0);
    Ok(Response {
        status,
        body: body.to_string(),
    })
}

fn require_key(provider: &ProviderConfig) -> Result<&str> {
    let key = provider.api_key.trim();
    if key.is_empty() {
        bail!(
            "{} 未填写 api_key（配置文件: {}）",
            provider.name,
            config_path().display()
        );
    }
    Ok(key)
}

/// OpenAI 兼容服务的鉴权头。
/// 本地推理服务（llama.cpp、vLLM、LM Studio 等）通常不校验 API key，
/// 因此本地 endpoint 允许留空；远程服务仍然要求填写。
fn openai_auth(provider: &ProviderConfig) -> Result<Option<&str>> {
    let key = provider.api_key.trim();
    if key.is_empty() {
        let endpoint = provider.endpoint.as_deref().unwrap_or("");
        if is_local_endpoint(endpoint) {
            return Ok(None);
        }
        bail!(
            "{} 未填写 api_key（配置文件: {}）",
            provider.name,
            config_path().display()
        );
    }
    Ok(Some(key))
}

/// 把用户填写的 endpoint 补全成 OpenAI 兼容服务的 API 根路径：
/// 只写了 host:port 时补上常见的 `/v1` 前缀；已带路径时原样保留。
fn openai_base(endpoint: &str) -> String {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let path_start = match endpoint.find("://") {
        Some(scheme_end) => {
            let rest = &endpoint[scheme_end + 3..];
            match rest.find('/') {
                Some(slash) => scheme_end + 3 + slash,
                None => endpoint.len(),
            }
        }
        None => match endpoint.find('/') {
            Some(slash) => slash,
            None => endpoint.len(),
        },
    };
    let (base, path) = endpoint.split_at(path_start);
    if path.is_empty() {
        return format!("{base}/v1");
    }
    // 用户直接粘贴了完整接口地址时去掉尾部，避免重复拼接。
    const SUFFIX: &str = "/chat/completions";
    if path == SUFFIX || path.ends_with(SUFFIX) {
        return format!("{}{}", base, &path[..path.len() - SUFFIX.len()]);
    }
    format!("{base}{path}")
}

fn chat_completions_url(endpoint: &str) -> String {
    format!("{}/chat/completions", openai_base(endpoint))
}

fn model_is_unset(provider: &ProviderConfig) -> bool {
    provider
        .model
        .as_deref()
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
}

/// 未填写 model 时，尝试从服务的 `/models` 接口取第一个模型 id。
/// 本地推理服务大多暴露该接口，这样配置里只写 endpoint 也能用。
async fn detect_model(endpoint: &str) -> Result<String> {
    let url = format!("{}/models", openai_base(endpoint));
    let output = tokio::process::Command::new("curl")
        .args(["-sS", "--max-time", "10"])
        .arg(&url)
        .output()
        .await
        .context("启动 curl 失败（请安装 curl）")?;
    if !output.status.success() {
        bail!(
            "curl 请求失败: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("解析 /models 响应失败")?;
    value["data"][0]["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .context("/models 响应中没有可用模型")
}

async fn openai(provider: &ProviderConfig, config: &Config, text: &str) -> Result<String> {
    let key = openai_auth(provider)?;
    let endpoint = provider
        .endpoint
        .clone()
        .unwrap_or_else(|| "https://api.openai.com/v1".into());
    let url = chat_completions_url(&endpoint);
    let mut body = openai_body(provider, config, text);

    if model_is_unset(provider) {
        if let Ok(model) = detect_model(&endpoint).await {
            body["model"] = json!(model);
        }
    }

    let response = post_json(&url, key, "Bearer", &body)
        .await
        .context("请求 OpenAI 兼容接口失败")?;
    let value: serde_json::Value =
        serde_json::from_str(&response.body).context("解析 OpenAI 响应失败")?;
    if !(200..300).contains(&response.status) {
        bail!("HTTP {}: {value}", response.status);
    }

    value["choices"][0]["message"]["content"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .context("OpenAI 响应中没有译文")
}

fn openai_body(provider: &ProviderConfig, config: &Config, text: &str) -> serde_json::Value {
    let endpoint = provider
        .endpoint
        .clone()
        .unwrap_or_else(|| "https://api.openai.com/v1".into());
    let model = provider
        .model
        .as_deref()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .unwrap_or("gpt-4o-mini")
        .to_string();
    let mut body = json!({
        "model": model,
        "temperature": 0.0,
        "messages": [
            {
                "role": "system",
                "content": format!(
                    "You are a translation engine. Translate the user's text into {}. Output only the translation, without quotes or explanations.",
                    config.target_lang
                )
            },
            { "role": "user", "content": text }
        ]
    });

    // 一部分 OpenAI 兼容翻译服务（例如本地 ct2/Opus-MT）会忽略 system 消息，
    // 只从请求体顶层读取语言；对本地 endpoint 默认发送这两个字段。
    let send_fields = provider
        .send_lang_fields
        .unwrap_or_else(|| is_local_endpoint(&endpoint));
    if send_fields {
        body["target_lang"] = json!(config.target_lang);
        if config.source_lang != "auto" {
            body["source_lang"] = json!(config.source_lang);
        }
    }

    body
}

fn is_local_endpoint(endpoint: &str) -> bool {
    let rest = endpoint
        .trim()
        .strip_prefix("http://")
        .or_else(|| endpoint.trim().strip_prefix("https://"))
        .unwrap_or(endpoint.trim());
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host.starts_with('[') {
        host.trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or(host)
    } else {
        host.split(':').next().unwrap_or(host)
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
}

async fn deepl(provider: &ProviderConfig, config: &Config, text: &str) -> Result<String> {
    let key = require_key(provider)?;
    let endpoint = provider.endpoint.clone().unwrap_or_else(|| {
        if key.ends_with(":fx") {
            "https://api-free.deepl.com/v2/translate".into()
        } else {
            "https://api.deepl.com/v2/translate".into()
        }
    });

    let mut body = json!({
        "text": [text],
        "target_lang": deepl_lang(&config.target_lang),
    });
    if config.source_lang != "auto" {
        body["source_lang"] = json!(deepl_lang(&config.source_lang));
    }

    let response = post_json(&endpoint, Some(key), "DeepL-Auth-Key", &body)
        .await
        .context("请求 DeepL 失败")?;
    let value: serde_json::Value =
        serde_json::from_str(&response.body).context("解析 DeepL 响应失败")?;
    if !(200..300).contains(&response.status) {
        bail!("HTTP {}: {value}", response.status);
    }

    value["translations"][0]["text"]
        .as_str()
        .map(str::to_string)
        .context("DeepL 响应中没有译文")
}

async fn libre(provider: &ProviderConfig, config: &Config, text: &str) -> Result<String> {
    let endpoint = provider
        .endpoint
        .clone()
        .unwrap_or_else(|| "http://127.0.0.1:5000".into());
    let url = format!("{}/translate", endpoint.trim_end_matches('/'));

    let mut body = json!({
        "q": text,
        "source": if config.source_lang == "auto" { "auto".to_string() } else { libre_lang(&config.source_lang) },
        "target": libre_lang(&config.target_lang),
        "format": "text",
    });
    let key = provider.api_key.trim();
    if !key.is_empty() {
        body["api_key"] = json!(key);
    }

    let response = post_json(&url, None, "", &body)
        .await
        .context("请求 LibreTranslate 失败")?;
    let value: serde_json::Value = serde_json::from_str(&response.body)
        .context("解析 LibreTranslate 响应失败")?;
    if !(200..300).contains(&response.status) {
        bail!("HTTP {}: {value}", response.status);
    }

    value["translatedText"]
        .as_str()
        .map(str::to_string)
        .context("LibreTranslate 响应中没有译文")
}

fn deepl_lang(code: &str) -> String {
    match code.to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" => "ZH".into(),
        "zh-tw" | "zh-hant" => "ZH-HANT".into(),
        "en" | "en-us" => "EN-US".into(),
        "en-gb" => "EN-GB".into(),
        "pt" | "pt-br" => "PT-BR".into(),
        "pt-pt" => "PT-PT".into(),
        other => other.split('-').next().unwrap_or(other).to_ascii_uppercase(),
    }
}

fn libre_lang(code: &str) -> String {
    match code.to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-hans" => "zh".into(),
        "zh-tw" | "zh-hant" => "zt".into(),
        other => other.split('-').next().unwrap_or(other).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(endpoint: &str, send_lang_fields: Option<bool>) -> ProviderConfig {
        ProviderConfig {
            name: "test".into(),
            kind: "openai".into(),
            endpoint: Some(endpoint.into()),
            api_key: "test".into(),
            model: Some("test-model".into()),
            enabled: true,
            vision: false,
            send_lang_fields,
        }
    }

    fn config(source_lang: &str, target_lang: &str) -> Config {
        let mut config = Config::default();
        config.source_lang = source_lang.into();
        config.target_lang = target_lang.into();
        config
    }

    #[test]
    fn local_endpoint_sends_language_fields_by_default() {
        let body = openai_body(
            &provider("http://127.0.0.1:8085/v1", None),
            &config("zh-CN", "ja"),
            "你好",
        );
        assert_eq!(body["target_lang"], "ja");
        assert_eq!(body["source_lang"], "zh-CN");
    }

    #[test]
    fn official_endpoint_keeps_language_in_prompt_only() {
        let body = openai_body(
            &provider("https://api.openai.com/v1", None),
            &config("zh-CN", "ja"),
            "你好",
        );
        assert!(body.get("target_lang").is_none());
        assert!(body.get("source_lang").is_none());
    }

    #[test]
    fn explicit_override_wins_over_endpoint_default() {
        let local = openai_body(
            &provider("http://localhost:8085/v1", Some(false)),
            &config("zh-CN", "ja"),
            "你好",
        );
        assert!(local.get("target_lang").is_none());

        let remote = openai_body(
            &provider("https://translate.example.com/v1", Some(true)),
            &config("zh-CN", "ja"),
            "你好",
        );
        assert_eq!(remote["target_lang"], "ja");
        assert_eq!(remote["source_lang"], "zh-CN");
    }

    #[test]
    fn auto_source_is_omitted_but_target_is_sent() {
        let body = openai_body(
            &provider("http://127.0.0.1:8085/v1", None),
            &config("auto", "ja"),
            "你好",
        );
        assert_eq!(body["target_lang"], "ja");
        assert!(body.get("source_lang").is_none());
    }

    #[test]
    fn detects_loopback_hosts() {
        for endpoint in [
            "http://127.0.0.1:8085/v1",
            "http://localhost:8085/v1",
            "https://[::1]:8085/v1",
            "127.0.0.1:8085/v1",
        ] {
            assert!(is_local_endpoint(endpoint), "{endpoint}");
        }
        assert!(!is_local_endpoint("https://api.openai.com/v1"));
        assert!(!is_local_endpoint("https://translate.example.com/v1"));
    }

    #[test]
    fn normalizes_openai_endpoints() {
        // 只写 host:port 时自动补 /v1。
        assert_eq!(openai_base("http://localhost:8080"), "http://localhost:8080/v1");
        assert_eq!(openai_base("http://localhost:8080/"), "http://localhost:8080/v1");
        assert_eq!(
            chat_completions_url("http://localhost:8080"),
            "http://localhost:8080/v1/chat/completions"
        );
        // 已带 /v1 时原样保留。
        assert_eq!(openai_base("http://127.0.0.1:8085/v1"), "http://127.0.0.1:8085/v1");
        // 用户粘贴完整接口地址时去掉尾部，避免重复拼接。
        assert_eq!(
            openai_base("http://localhost:8080/v1/chat/completions"),
            "http://localhost:8080/v1"
        );
        // 其他路径前缀保留。
        assert_eq!(
            openai_base("https://example.com/api/openai"),
            "https://example.com/api/openai"
        );
    }

    #[test]
    fn local_endpoints_allow_empty_api_key() {
        let mut local = provider("http://localhost:8080", None);
        local.api_key = String::new();
        assert_eq!(openai_auth(&local).unwrap(), None);

        let mut remote = provider("https://api.openai.com/v1", None);
        remote.api_key = String::new();
        assert!(openai_auth(&remote).is_err());
    }

    #[test]
    fn encodes_base64_for_vision_payloads() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"hello"), "aGVsbG8=");
    }

    #[test]
    fn detects_image_mime_type() {
        assert_eq!(image_mime(Path::new("a.png")), "image/png");
        assert_eq!(image_mime(Path::new("a.JPG")), "image/jpeg");
        assert_eq!(image_mime(Path::new("a.webp")), "image/webp");
    }

    #[tokio::test]
    async fn translate_sends_language_fields_to_local_openai_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = tokio::sync::oneshot::channel();

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = Vec::new();
            let header_end;
            loop {
                let mut chunk = [0u8; 1024];
                let read = socket.read(&mut chunk).await.unwrap();
                assert!(read > 0, "client closed before headers");
                buffer.extend_from_slice(&chunk[..read]);
                if let Some(position) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = position + 4;
                    break;
                }
            }

            let headers = String::from_utf8_lossy(&buffer[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    line.split_once(':')
                        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                })
                .unwrap_or(0);
            while buffer.len() < header_end + content_length {
                let mut chunk = [0u8; 1024];
                let read = socket.read(&mut chunk).await.unwrap();
                assert!(read > 0, "client closed before body");
                buffer.extend_from_slice(&chunk[..read]);
            }

            let body: serde_json::Value =
                serde_json::from_slice(&buffer[header_end..header_end + content_length]).unwrap();
            request_tx.send(body).unwrap();

            let response_body = r#"{"choices":[{"message":{"content":"こんにちは"}}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let mut config = Config::default();
        config.source_lang = "zh-CN".into();
        config.target_lang = "ja".into();
        config.providers[0].endpoint = Some(format!("http://{address}/v1"));
        config.providers[0].api_key = "test".into();

        let output = translate(&config, "你好").await.unwrap();
        assert_eq!(output.text, "こんにちは");

        let request = request_rx.await.unwrap();
        assert_eq!(request["target_lang"], "ja");
        assert_eq!(request["source_lang"], "zh-CN");
    }
}
