//! niri 合成器下调整 TUI 自身窗口的几何（仅 TUI 进程使用）。
//!
//! Wayland 客户端不能调整自己的窗口（没有 X11 的 XResizeWindow），窗口几何
//! 只能由合成器执行。niri 提供 IPC（`$NIRI_SOCKET` 上的 JSON 行协议），TUI
//! 进程直接连接调整自己的窗口，不需要 spawn `niri msg` 进程。
//!
//! 关键约束（实测）：niri 的尺寸类动作对浮动窗口静默无效，所以唯一有效的
//! 顺序是：
//!   1. 窗口还在平铺层时：SetWindowWidth / SetWindowHeight 设尺寸；
//!   2. 再 MoveWindowToFloating 移入浮动层——浮动窗口会保留上一步的尺寸。
//! 顺序反了则尺寸设置全部无效。
//!
//! 窗口匹配用双条件：pid 必须在本进程的祖先链上（窗口属于拉起 TUI 的终端
//! 进程），且标题以 "TranslateApp TUI" 开头。这样只调整自己的窗口，不会
//! 误伤普通终端窗口或 IDE 集成终端（IDE 窗口标题不会匹配）。
//!
//! 非 niri 环境（没有 `NIRI_SOCKET`）下所有操作静默跳过。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

/// TUI 窗口标题（终端参数 + OSC 0 双保险设置，niri 里按它匹配）。
const TUI_TITLE: &str = "TranslateApp TUI";
/// 配置未设置 [window] 时的默认 TUI 窗口尺寸（与原 niri 规则一致）。
const DEFAULT_TUI_WIDTH: u32 = 400;
const DEFAULT_TUI_HEIGHT: u32 = 300;
/// 单次 IPC 读写超时。
const IO_TIMEOUT: Duration = Duration::from_millis(200);
/// 窗口刚创建时可能还没注册进 niri，重试查找（总计约 2 秒）。
const LOOKUP_ATTEMPTS: u32 = 10;
const LOOKUP_INTERVAL: Duration = Duration::from_millis(200);

fn socket_path() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET").map(PathBuf::from)
}

/// 当前是否运行在 niri 下（有 IPC socket）。
pub fn available() -> bool {
    socket_path().is_some()
}

fn request(payload: &str) -> Option<Value> {
    let path = socket_path()?;
    let mut stream = UnixStream::connect(path).ok()?;
    stream.set_read_timeout(Some(IO_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(IO_TIMEOUT)).ok()?;
    let mut line = payload.to_string();
    line.push('\n');
    stream.write_all(line.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut reply = String::new();
    reader.read_line(&mut reply).ok()?;
    serde_json::from_str(&reply).ok()
}

fn action(value: Value) -> bool {
    let Some(reply) = request(&format!("{value}\n")) else {
        return false;
    };
    match reply.get("Ok") {
        Some(_) => true,
        None => {
            tracing::debug!(error = %reply, "niri IPC 动作失败");
            false
        }
    }
}

/// 沿 /proc/<pid>/stat 向上收集祖先进程 pid（含自身）。
/// niri 报告的窗口 pid 是创建窗口的终端进程（kitty 会 fork 子进程持有窗口，
/// 该子进程即 TUI 的父进程），因此一定落在 TUI 的祖先链上。
fn ancestor_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    let mut pid = std::process::id();
    for _ in 0..12 {
        pids.push(pid);
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        // comm 字段可能含空格/括号，从最后一个 ')' 之后切分。
        let Some((_, after_comm)) = stat.rsplit_once(')') else {
            break;
        };
        let mut fields = after_comm.split_whitespace();
        fields.next(); // state
        let Some(parent) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
            break;
        };
        if parent <= 1 || parent == pid {
            break;
        }
        pid = parent;
    }
    pids
}

/// 查找本 TUI 的窗口：pid 在祖先链上且标题匹配（双条件，防止误伤 IDE
/// 集成终端或其他同名窗口）。
fn find_own_window() -> Option<Value> {
    let reply = request("\"Windows\"\n")?;
    let windows = reply.get("Ok")?.get("Windows")?.as_array()?;
    let ancestors = ancestor_pids();
    windows.iter().find_map(|window| {
        let pid = window.get("pid")?.as_u64()? as u32;
        let title = window.get("title").and_then(Value::as_str).unwrap_or_default();
        (ancestors.contains(&pid) && title.starts_with(TUI_TITLE))
            .then_some(window.clone())
    })
}

/// 轮询等待本窗口在 niri 里出现（窗口刚创建时可能还没注册）。
fn wait_for_own_window() -> Option<Value> {
    for _ in 0..LOOKUP_ATTEMPTS {
        if let Some(window) = find_own_window() {
            return Some(window);
        }
        std::thread::sleep(LOOKUP_INTERVAL);
    }
    find_own_window()
}

/// 从配置读取 TUI 窗口尺寸；未设置或非法时用内置默认值。
fn configured_size() -> (u32, u32) {
    crate::config::load()
        .ok()
        .and_then(|config| config.window.tui_size())
        .unwrap_or((DEFAULT_TUI_WIDTH, DEFAULT_TUI_HEIGHT))
}

/// 在 niri 下把本 TUI 窗口设为配置尺寸并移入浮动层（后台线程，不阻塞界面）。
///
/// 顺序不可反：先在平铺层设尺寸，再浮动。窗口已经浮动时（例如旧的 niri
/// 规则仍生效）尺寸动作无效，直接跳过。非 niri 环境静默返回。
pub fn apply_own_window() {
    if !available() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("niri-window".into())
        .spawn(|| {
            let Some(window) = wait_for_own_window() else {
                tracing::debug!("niri: 未找到 TUI 窗口，跳过尺寸调整");
                return;
            };
            let Some(id) = window.get("id").and_then(Value::as_u64) else {
                return;
            };
            if window
                .get("is_floating")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                tracing::debug!("niri: TUI 窗口已浮动，跳过尺寸调整（尺寸动作对浮动窗口无效）");
                return;
            }

            let (width, height) = configured_size();
            let width_ok = action(json!({
                "Action": {
                    "SetWindowWidth": { "id": id, "change": { "SetFixed": width as i32 } }
                }
            }));
            let height_ok = action(json!({
                "Action": {
                    "SetWindowHeight": { "id": id, "change": { "SetFixed": height as i32 } }
                }
            }));
            // 尺寸设好后立刻移入浮动层；浮动窗口会保留上面的尺寸。
            let floated = action(json!({
                "Action": { "MoveWindowToFloating": { "id": id } }
            }));
            tracing::debug!(
                id,
                width,
                height,
                width_ok,
                height_ok,
                floated,
                "niri: TUI 窗口尺寸调整"
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ancestor_pids_include_self_and_parent() {
        let pids = ancestor_pids();
        assert!(pids.contains(&std::process::id()));
        // 测试进程至少还有父进程（cargo test / shell）。
        assert!(pids.len() >= 2);
    }

    #[test]
    fn default_size_matches_legacy_niri_rule() {
        assert_eq!((DEFAULT_TUI_WIDTH, DEFAULT_TUI_HEIGHT), (400, 300));
    }
}