//! KDE Plasma（KWin）窗口辅助。
//!
//! Wayland 没有通用的“置顶 / 激活 / 取消最小化”协议，
//! winit 在 Wayland 下 `focus_window()` 也是空实现，
//! 这里通过 KWin 的 D-Bus 脚本接口完成这些操作。
//! 非 KDE 环境下连接失败会静默跳过，不影响主流程。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::sync::OnceCell;
use zbus::Connection;

static CONN: OnceCell<Connection> = OnceCell::const_new();
static SCRIPT_COUNTER: AtomicU64 = AtomicU64::new(0);

const RAISE_JS: &str = r#"const t = workspace.windowList().find(w => w.resourceClass == "translateapp" || w.resourceClass == "translateapp-popup" || w.caption == "TranslateApp");
if (t) { t.minimized = false; t.keepAbove = true; workspace.activeWindow = t; }"#;

// TUI 运行在用户的终端里。优先按终端进程 PID 匹配（可靠），
// 其次按 TUI 通过 OSC 设置的标题匹配（部分终端会覆盖标题）。
const RAISE_TUI_JS: &str = r#"const pid = PID;
const t = workspace.windowList().find(w => (pid > 0 && w.pid === pid) || (w.caption || "").indexOf("TranslateApp TUI") >= 0);
if (t) { t.minimized = false; workspace.activeWindow = t; }"#;

async fn connection() -> Result<&'static Connection> {
    CONN.get_or_try_init(|| async {
        Connection::session()
            .await
            .context("连接会话 D-Bus 失败")
    })
    .await
}

fn script_path(name: &str) -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(format!("translateapp-kwin-{name}.js"))
}

async fn run_script(js: &str, base: &str) -> Result<()> {
    let path = script_path(base);
    std::fs::write(&path, js).with_context(|| format!("写入 KWin 脚本失败：{}", path.display()))?;
    let path = path.to_string_lossy().to_string();

    // KWin 对同名脚本的重复 loadScript 会返回 0 并跳过执行，
    // 因此每次用唯一名称，避免快捷键连续触发时后续激活失效。
    let name = format!(
        "{base}-{}",
        SCRIPT_COUNTER.fetch_add(1, Ordering::Relaxed)
    );

    let conn = connection().await?;
    let reply = conn
        .call_method(
            Some("org.kde.KWin"),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            "loadScript",
            &(path.as_str(), name.as_str()),
        )
        .await
        .context("调用 KWin loadScript 失败")?;
    let id: i32 = reply
        .body()
        .deserialize()
        .context("解析 KWin 脚本 id 失败")?;

    let script_object = format!("/Scripting/Script{id}");
    let _ = conn
        .call_method(
            Some("org.kde.KWin"),
            script_object.as_str(),
            Some("org.kde.kwin.Script"),
            "run",
            &(),
        )
        .await;

    // KWin 的脚本是排队执行的，run 之后立刻卸载会把尚未执行的脚本取消掉，
    // 所以稍等片刻再卸载；卸载是为了避免 KWin 中累积脚本对象。
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = conn
        .call_method(
            Some("org.kde.KWin"),
            "/Scripting",
            Some("org.kde.kwin.Scripting"),
            "unloadScript",
            &(name.as_str(),),
        )
        .await;

    Ok(())
}

/// 把窗口取消最小化并激活到最前。
pub async fn raise() {
    if let Err(err) = run_script(RAISE_JS, "raise").await {
        tracing::debug!(error = %err, "KWin 激活窗口失败（可能不是 KDE）");
    }
}

/// 稍等一帧再激活，确保窗口已经被映射。
pub fn raise_soon() {
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        raise().await;
    });
}

/// 把 TUI 所在终端窗口提到最前。
pub async fn raise_tui(pid: Option<u32>) {
    tracing::debug!(pid = pid.unwrap_or(0), "KWin 激活 TUI 窗口");
    let script = RAISE_TUI_JS.replace("PID", &pid.unwrap_or(0).to_string());
    if let Err(err) = run_script(&script, "raise-tui").await {
        tracing::debug!(error = %err, "KWin 激活 TUI 窗口失败（可能不是 KDE）");
    }
}

/// 新开终端窗口需要时间映射，稍后重试一次。
pub fn raise_tui_soon(pid: Option<u32>) {
    tokio::spawn(async move {
        for delay in [180u64, 500] {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            raise_tui(pid).await;
        }
    });
}
