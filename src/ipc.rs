use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::Action;

pub type Reply = oneshot::Sender<Result<Value, String>>;

/// 常驻进程收到的任务：快捷键/划词监听产生的动作，或 TUI 发来的结构化查询。
pub enum Job {
    Action(Action),
    Query(Query, Reply),
}

/// TUI 通过 Unix socket 发送的查询。
#[derive(Debug)]
pub enum Query {
    State,
    Translate {
        text: String,
        source_lang: Option<String>,
        target_lang: Option<String>,
    },
    SelectionText,
    Speak {
        text: Option<String>,
        lang: Option<String>,
    },
    Copy {
        text: String,
    },
    SetBehavior {
        auto_speak: Option<bool>,
        auto_selection: Option<bool>,
        auto_input_selection: Option<bool>,
    },
    SetProviderVision {
        enabled: bool,
    },
    /// 切换当前使用的翻译服务；`name` 为空时清除选择，
    /// 回退到配置里第一个 `enabled = true` 的服务。
    SetProvider {
        name: Option<String>,
    },
    SetTheme {
        accent: Option<String>,
        background: Option<String>,
    },
    SetLaunchMode {
        mode: String,
    },
    SetUiLanguage {
        language: String,
    },
    SetLangs {
        source_lang: Option<String>,
        target_lang: Option<String>,
    },
    SwapLangs {
        source_text: Option<String>,
    },
    OpenConfig,
    Favorite {
        source: String,
        target: String,
        source_lang: String,
        target_lang: String,
    },
    /// 弹窗底栏动作：close / replace / copy / speak / favorite / swap。
    PopupAction {
        action: String,
    },
    Favorites,
    Ping,
    Quit,
}

impl Query {
    fn parse(cmd: &str, payload: &Value) -> Result<Query, String> {
        let string = |key: &str| {
            payload
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let required = |key: &str| string(key).ok_or_else(|| format!("缺少字段 {key}"));

        Ok(match cmd {
            "state" => Query::State,
            "ping" => Query::Ping,
            "translate" => Query::Translate {
                text: required("text")?,
                source_lang: string("source_lang"),
                target_lang: string("target_lang"),
            },
            "selection_text" => Query::SelectionText,
            "speak" => Query::Speak {
                text: string("text"),
                lang: string("lang"),
            },
            "copy" => Query::Copy {
                text: required("text")?,
            },
            "set_behavior" => Query::SetBehavior {
                auto_speak: payload.get("auto_speak").and_then(Value::as_bool),
                auto_selection: payload.get("auto_selection").and_then(Value::as_bool),
                auto_input_selection: payload
                    .get("auto_input_selection")
                    .and_then(Value::as_bool),
            },
            "set_provider_vision" => Query::SetProviderVision {
                enabled: payload
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| "缺少字段 enabled".to_string())?,
            },
            "set_provider" => Query::SetProvider {
                name: string("name"),
            },
            "set_theme" => Query::SetTheme {
                accent: string("accent"),
                background: string("background"),
            },
            "set_launch_mode" => Query::SetLaunchMode {
                mode: required("mode")?,
            },
            "set_ui_language" => Query::SetUiLanguage {
                language: required("language")?,
            },
            "set_langs" => Query::SetLangs {
                source_lang: string("source_lang"),
                target_lang: string("target_lang"),
            },
            "swap_langs" => Query::SwapLangs {
                source_text: string("source_text"),
            },
            "open_config" => Query::OpenConfig,
            "favorite" => Query::Favorite {
                source: required("source")?,
                target: required("target")?,
                source_lang: string("source_lang").unwrap_or_default(),
                target_lang: string("target_lang").unwrap_or_default(),
            },
            "favorites" => Query::Favorites,
            "popup_action" => Query::PopupAction {
                action: required("action")?,
            },
            "quit" => Query::Quit,
            other => return Err(format!("未知命令: {other}")),
        })
    }
}

#[derive(Deserialize)]
struct Request {
    #[serde(default)]
    id: Value,
    cmd: String,
    #[serde(default)]
    payload: Value,
}

pub use crate::socket::{is_running, socket_path};

/// 若已有实例在运行，把旧式命令发给它并返回 true。
pub fn try_send(command: &str) -> bool {
    use std::io::{Read, Write};

    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket_path()) else {
        return false;
    };
    if stream
        .write_all(format!("{command}\n").as_bytes())
        .is_err()
    {
        return false;
    }
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut reply = String::new();
    let _ = stream.read_to_string(&mut reply);
    true
}

/// 本地单实例 IPC：首字符 `{` 走 JSON 请求/响应，否则按旧式单行命令处理。
pub async fn serve(tx: UnboundedSender<Job>) -> Result<()> {
    let path = socket_path();
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener = UnixListener::bind(&path)?;
    tracing::info!(path = %path.display(), "IPC socket 已就绪");

    loop {
        let (stream, _) = listener.accept().await?;
        let tx = tx.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_connection(stream, tx).await {
                tracing::debug!(error = %err, "IPC 连接处理结束");
            }
        });
    }
}

async fn handle_connection(stream: tokio::net::UnixStream, tx: UnboundedSender<Job>) -> Result<()> {
    let (read_half, write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();

    let writer = tokio::spawn(async move {
        let mut write_half = write_half;
        while let Some(bytes) = out_rx.recv().await {
            if write_half.write_all(&bytes).await.is_err() {
                break;
            }
            if write_half.flush().await.is_err() {
                break;
            }
        }
        let _ = write_half.shutdown().await;
    });

    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line).await?;
        if read == 0 {
            break;
        }
        let command = line.trim();
        if command.is_empty() {
            continue;
        }

        if !command.starts_with('{') {
            // 旧式命令：回复后关闭连接，保持命令行调用兼容。
            let reply: &[u8] = match Action::from_cli(command) {
                Some(action) => {
                    let _ = tx.send(Job::Action(action));
                    b"ok\n"
                }
                None => b"unknown\n",
            };
            let _ = out_tx.send(reply.to_vec());
            break;
        }

        let request: Request = match serde_json::from_str(command) {
            Ok(request) => request,
            Err(err) => {
                let body = json!({ "id": Value::Null, "ok": false, "error": format!("请求格式错误: {err}") });
                let _ = out_tx.send(with_newline(body));
                continue;
            }
        };

        let id = request.id.clone();
        let query = match Query::parse(&request.cmd, &request.payload) {
            Ok(query) => query,
            Err(err) => {
                let body = json!({ "id": id, "ok": false, "error": err });
                let _ = out_tx.send(with_newline(body));
                continue;
            }
        };

        let (reply_tx, reply_rx) = oneshot::channel();
        if tx.send(Job::Query(query, reply_tx)).is_err() {
            let body = json!({ "id": id, "ok": false, "error": "常驻进程已停止" });
            let _ = out_tx.send(with_newline(body));
            break;
        }

        let out_tx = out_tx.clone();
        tokio::spawn(async move {
            let body = match reply_rx.await {
                Ok(Ok(data)) => json!({ "id": id, "ok": true, "data": data }),
                Ok(Err(error)) => json!({ "id": id, "ok": false, "error": error }),
                Err(_) => json!({ "id": id, "ok": false, "error": "后台处理被中断" }),
            };
            let _ = out_tx.send(with_newline(body));
        });
    }

    drop(out_tx);
    let _ = writer.await;
    Ok(())
}

fn with_newline(body: Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    bytes.push(b'\n');
    bytes
}
