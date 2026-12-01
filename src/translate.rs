use anyhow::{bail, Context, Result};
use serde_json::json;
use std::process::Stdio;

use crate::config::{active_provider, config_path, Config, ProviderConfig};

pub struct Output {
    pub text: String,
    pub provider: String,
}

pub async fn translate(config: &Config, text: &str) -> Result<Output> {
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

async fn openai(provider: &ProviderConfig, config: &Config, text: &str) -> Result<String> {
    let key = require_key(provider)?;
    let endpoint = provider
        .endpoint
        .clone()
        .unwrap_or_else(|| "https://api.openai.com/v1".into());
    let url = format!("{}/chat/completions", endpoint.trim_end_matches('/'));
    let model = provider
        .model
        .clone()
        .unwrap_or_else(|| "gpt-4o-mini".into());

    let body = json!({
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

    let response = post_json(&url, Some(key), "Bearer", &body)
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
