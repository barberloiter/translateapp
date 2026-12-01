//! 常驻进程侧的划词弹窗管理。
//!
//! 弹窗是一个按需拉起的独立子进程（`translateapp popup`），
//! 常驻进程只通过 stdin 给它推送 JSON 更新，因此后台待机时不会加载 Slint。
//! 弹窗关闭后子进程会再存活一段时间（见 `popup` 模块），连续划词无需重启。

use std::io::Write;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

pub struct Host {
    session: Mutex<Option<Session>>,
}

struct Session {
    stdin: ChildStdin,
    alive: Arc<AtomicBool>,
}

impl Host {
    pub fn new() -> Self {
        Self {
            session: Mutex::new(None),
        }
    }

    /// 显示（或更新并显示）弹窗；没有子进程时按需拉起。
    pub fn show(&self, fields: Value) {
        self.send(fields, "show", true);
    }

    /// 只更新已存在弹窗的字段；没有弹窗时忽略。
    pub fn update(&self, fields: Value) {
        self.send(fields, "update", false);
    }

    /// 隐藏弹窗；子进程保留一段时间等待下一次划词。
    pub fn hide(&self) {
        self.send(Value::Null, "hide", false);
    }

    fn send(&self, fields: Value, kind: &str, allow_spawn: bool) {
        let mut guard = self
            .session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(session) = guard.as_ref() {
            if !session.alive.load(Ordering::Relaxed) {
                *guard = None;
            }
        }

        if guard.is_none() {
            if !allow_spawn {
                return;
            }
            match spawn() {
                Ok(session) => *guard = Some(session),
                Err(err) => {
                    tracing::warn!(error = %err, "启动弹窗进程失败");
                    return;
                }
            }
        }

        let message = match kind {
            "show" => json!({ "kind": "show", "fields": fields }),
            "update" => json!({ "kind": "update", "fields": fields }),
            other => json!({ "kind": other }),
        };
        let mut line = message.to_string();
        line.push('\n');

        let Some(session) = guard.as_mut() else {
            return;
        };
        let written = session
            .stdin
            .write_all(line.as_bytes())
            .and_then(|_| session.stdin.flush());

        if written.is_err() {
            tracing::warn!("弹窗进程已退出，重新拉起");
            *guard = None;
            if !allow_spawn {
                return;
            }
            match spawn() {
                Ok(mut session) => {
                    let _ = session
                        .stdin
                        .write_all(line.as_bytes())
                        .and_then(|_| session.stdin.flush());
                    *guard = Some(session);
                }
                Err(err) => tracing::warn!(error = %err, "重启弹窗进程失败"),
            }
        }
    }
}

fn popup_binary() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("translateapp-popup"))
        .filter(|candidate| candidate.exists())
        .unwrap_or_else(|| std::path::PathBuf::from("translateapp-popup"))
}

fn spawn() -> std::io::Result<Session> {
    let exe = popup_binary();
    let mut child = Command::new(exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| std::io::Error::other("弹窗进程没有 stdin"))?;
    tracing::debug!(pid = child.id(), "弹窗进程已启动");

    // 子进程退出后由这个线程回收，避免留下僵尸进程。
    let alive = Arc::new(AtomicBool::new(true));
    let flag = alive.clone();
    std::thread::Builder::new()
        .name("popup-reaper".into())
        .spawn(move || {
            let _ = child.wait();
            flag.store(false, Ordering::Relaxed);
        })
        .ok();

    Ok(Session { stdin, alive })
}
