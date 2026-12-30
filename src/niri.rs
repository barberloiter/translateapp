//! niri 合成器窗口定位辅助（仅弹窗进程使用）。
//!
//! Wayland 的 xdg-toplevel 不允许客户端设置窗口绝对位置，winit 在
//! Wayland 下 `set_outer_position` 是空实现。niri 提供了 IPC
//! `MoveFloatingWindow` / `MoveWindowToMonitor`，弹窗进程直接连
//! `$NIRI_SOCKET` 用 JSON 行协议调用，避免再 spawn 一个 `niri msg` 进程。
//!
//! 非 niri 环境（没有 `NIRI_SOCKET`）下所有函数静默返回，弹窗保持
//! 合成器默认位置，不影响其他功能。

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{json, Value};

use crate::pointer::PointerLocation;

/// 弹窗与指针之间留一点间距，避免盖住指针。
const CURSOR_GAP: f64 = 16.0;
/// 等待窗口在 niri 里出现/移动到位的最长时间。
const MAP_TIMEOUT: Duration = Duration::from_millis(400);
/// 单次 IPC 读写超时。
const IO_TIMEOUT: Duration = Duration::from_millis(200);

fn socket_path() -> Option<PathBuf> {
    std::env::var_os("NIRI_SOCKET").map(PathBuf::from)
}

/// 当前是否运行在 niri 下（有 IPC socket）。非 niri 环境弹窗进程会跳过
/// 指针探测与定位，直接以合成器默认位置显示，避免无谓等待。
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

fn action(value: Value) -> Option<()> {
    let reply = request(&format!("{value}\n"))?;
    match reply.get("Ok") {
        Some(_) => Some(()),
        None => {
            tracing::debug!(error = %reply, "niri IPC 动作失败");
            None
        }
    }
}

/// 按 PID 找弹窗窗口 id；弹窗标题固定为 TranslateApp。
fn find_window(pid: u32) -> Option<Value> {
    let reply = request("\"Windows\"\n")?;
    let windows = reply.get("Ok")?.get("Windows")?.as_array()?;
    windows.iter().find_map(|window| {
        let window_pid = window.get("pid")?.as_u64()? as u32;
        let title = window.get("title").and_then(Value::as_str).unwrap_or_default();
        (window_pid == pid && title == "TranslateApp").then_some(window.clone())
    })
}

fn workspace_output(workspace_id: u64) -> Option<String> {
    let reply = request("\"Workspaces\"\n")?;
    let workspaces = reply.get("Ok")?.as_array()?;
    workspaces.iter().find_map(|workspace| {
        let id = workspace.get("id")?.as_u64()?;
        (id == workspace_id).then(|| {
            workspace
                .get("output")
                .and_then(Value::as_str)
                .map(str::to_string)
        })?
    })
}

fn window_position(window: &Value) -> Option<(f64, f64)> {
    let layout = window.get("layout")?;
    let pos = layout.get("tile_pos_in_workspace_view")?.as_array()?;
    Some((pos.first()?.as_f64()?, pos.get(1)?.as_f64()?))
}

/// 把弹窗移动到指针所在输出、并按内容尺寸摆到指针旁边。
///
/// `popup_w` / `popup_h` 是弹窗的逻辑尺寸，用于边缘翻转与夹取。
pub fn position_popup(pid: u32, target: &PointerLocation, popup_w: f64, popup_h: f64) -> bool {
    let Some(window) = wait_for_window(pid) else {
        return false;
    };
    let window_id = match window.get("id").and_then(Value::as_u64) {
        Some(id) => id,
        None => return false,
    };
    let workspace_id = window.get("workspace_id").and_then(Value::as_u64).unwrap_or(0);

    // 指针在另一个输出上时，先把窗口移过去（niri 会放到该输出的活动工作区）。
    if let Some(current_output) = workspace_output(workspace_id) {
        if current_output != target.output {
            if action(json!({
                "Action": {
                    "MoveWindowToMonitor": { "id": window_id, "output": target.output }
                }
            }))
            .is_none()
            {
                return false;
            }
            // 等待窗口落到目标输出后再定位。
            let moved = wait_until(|| {
                let window = find_window(pid)?;
                let ws = window.get("workspace_id")?.as_u64()?;
                let output = workspace_output(ws)?;
                Some(output == target.output)
            });
            if !moved.unwrap_or(false) {
                return false;
            }
        }
    }

    // 先把窗口放到工作区原点（SetProportion 0% = 工作区左上角），
    // 读回全局坐标即工作区原点，再用相对移动摆到指针旁。
    // 这样不需要知道工作区原点/尺寸，niri 自己会做边缘夹取。
    if action(json!({
        "Action": {
            "MoveFloatingWindow": {
                "id": window_id,
                "x": { "SetProportion": 0.0 },
                "y": { "SetProportion": 0.0 }
            }
        }
    }))
    .is_none()
    {
        return false;
    }
    let Some(origin) = wait_until(|| {
        let window = find_window(pid)?;
        let (x, y) = window_position(&window)?;
        Some((x, y))
    }) else {
        return false;
    };

    let desired = desired_position(target, popup_w, popup_h);
    // desired 是全局逻辑坐标；origin 是 SetProportion 0 读回的工作区原点局部坐标
    // （tile_pos_in_workspace_view）。niri 里弹窗全局位置 = 输出原点 + logical_pos，
    // 所以要把 desired 平移到目标输出的局部坐标、再减去 origin，才是 AdjustFixed 的增量。
    // 否则在非 (0,0) 输出上会差一个输出原点（多屏时弹窗位置错误）。
    let dx = desired.0 - target.output_x as f64 - origin.0;
    let dy = desired.1 - target.output_y as f64 - origin.1;
    tracing::info!(
        pointer = ?target,
        origin = ?origin,
        desired = ?desired,
        delta = ?(dx, dy),
        "弹窗定位"
    );
    action(json!({
        "Action": {
            "MoveFloatingWindow": {
                "id": window_id,
                "x": { "AdjustFixed": dx },
                "y": { "AdjustFixed": dy }
            }
        }
    }))
    .is_some()
}

/// 轮询等待条件成立；用于窗口映射/移动这类异步事件。
fn wait_until<T, F>(mut probe: F) -> Option<T>
where
    F: FnMut() -> Option<T>,
{
    let deadline = std::time::Instant::now() + MAP_TIMEOUT;
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_window(pid: u32) -> Option<Value> {
    wait_until(|| find_window(pid))
}

/// 计算弹窗目标全局逻辑坐标：优先放在指针右下方，放不下时翻转到左/上，
/// 最后夹取到输出范围内。
fn desired_position(target: &PointerLocation, popup_w: f64, popup_h: f64) -> (f64, f64) {
    let out_x = target.output_x as f64;
    let out_y = target.output_y as f64;
    let out_right = out_x + target.output_w as f64;
    let out_bottom = out_y + target.output_h as f64;

    let mut x = target.x + CURSOR_GAP;
    let mut y = target.y + CURSOR_GAP;
    if x + popup_w > out_right {
        x = target.x - popup_w - CURSOR_GAP;
    }
    if y + popup_h > out_bottom {
        y = target.y - popup_h - CURSOR_GAP;
    }

    let min_x = out_x;
    let max_x = (out_right - popup_w).max(min_x);
    let min_y = out_y;
    let max_y = (out_bottom - popup_h).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}
