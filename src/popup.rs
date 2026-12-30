//! 划词弹窗进程（`translateapp popup`）。
//!
//! 由常驻进程按需拉起，通过 stdin 接收 JSON：
//! - `{"kind":"show","fields":{...}}` 显示并填充弹窗
//! - `{"kind":"update","fields":{...}}` 只更新字段
//! - `{"kind":"hide"}` 隐藏
//!
//! 关闭/失焦后不会立刻退出，而是闲置 45 秒再退出，
//! 这样连续划词不会反复重启进程；常驻进程退出（stdin EOF）时也会退出。

use std::io::BufRead;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde_json::Value;
use slint::{ComponentHandle, Timer, TimerMode};

use crate::niri;
use crate::pointer;
use crate::socket;
use crate::TranslatePopup;

/// 弹窗关闭后保留的时间：连续划词时复用同一个进程。
const IDLE_EXIT: Duration = Duration::from_secs(45);
/// 显示后短暂延迟再允许“失焦关闭”，避免窗口刚映射时的焦点抖动误关。
const FOCUS_ARM: Duration = Duration::from_millis(280);

thread_local! {
    static IDLE_TIMER: Timer = Timer::default();
}

struct State {
    visible: AtomicBool,
    armed_at: Mutex<Instant>,
}

impl State {
    fn new() -> Self {
        Self {
            visible: AtomicBool::new(false),
            armed_at: Mutex::new(Instant::now()),
        }
    }
}

pub fn run() -> Result<()> {
    let started = Instant::now();
    let popup = TranslatePopup::new()?;
    let state = Arc::new(State::new());
    let weak = popup.as_weak();

    {
        let weak = weak.clone();
        let state = state.clone();
        popup.on_deactivated(move || {
            deactivate(&weak, &state);
        });
    }
    {
        let weak = weak.clone();
        let state = state.clone();
        popup.on_close_requested(move || {
            deactivate(&weak, &state);
        });
    }
    {
        popup.window().on_close_requested({
            let weak = weak.clone();
            let state = state.clone();
            move || {
                deactivate(&weak, &state);
                slint::CloseRequestResponse::HideWindow
            }
        });
    }

    popup.on_copy_requested(|| send_action("copy"));
    popup.on_speak_requested(|| send_action("speak"));
    popup.on_favorite_requested(|| send_action("favorite"));
    // 语言互转：daemon 会交换语言并重译，弹窗原地刷新，无需关闭。
    popup.on_swap_requested(|| send_action("swap"));
    {
        let weak = weak.clone();
        let state = state.clone();
        popup.on_replace_requested(move || {
            hide(&weak, &state);
            send_action("replace");
        });
    }

    // stdin 读取放在独立线程，事件循环保持响应。
    let reader_weak = weak.clone();
    let reader_state = state.clone();
    std::thread::Builder::new()
        .name("popup-stdin".into())
        .spawn(move || {
            let stdin = std::io::stdin();
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                let weak = reader_weak.clone();
                let state = reader_state.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    apply(&weak, &state, message);
                });
            }
            // 常驻进程退出或关闭了管道：弹窗进程也退出。
            let _ = slint::invoke_from_event_loop(|| {
                let _ = slint::quit_event_loop();
            });
        })?;

    tracing::info!("弹窗进程已就绪，等待显示指令");
    slint::run_event_loop_until_quit()?;
    tracing::info!(
        elapsed_ms = started.elapsed().as_millis() as u64,
        "弹窗进程退出"
    );
    Ok(())
}

fn apply(weak: &slint::Weak<TranslatePopup>, state: &Arc<State>, message: Value) {
    let Some(window) = weak.upgrade() else {
        return;
    };
    let kind = message.get("kind").and_then(Value::as_str).unwrap_or_default();
    let fields = message.get("fields").cloned().unwrap_or(Value::Null);
    tracing::debug!(kind, "收到弹窗指令");

    match kind {
        "show" => {
            apply_fields(&window, &fields);
            let was_visible = state.visible.load(Ordering::SeqCst);
            let busy = fields
                .get("busy")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let popup_width = fields
                .get("popup_width")
                .and_then(Value::as_f64)
                .unwrap_or(640.0) as f32;
            let popup_height = fields
                .get("popup_height")
                .and_then(Value::as_f64)
                .unwrap_or(240.0) as f32;
            // 只有首次显示（之前不可见）或开始新的翻译（busy）才把弹窗摆到指针旁。
            // 翻译完成等后续更新原地刷新内容即可：此时指针可能已经移开，重新定位
            // 会让弹窗跟着跳，而且反复的透明/不透明切换会造成闪烁。
            let needs_position = busy || !was_visible;
            // 首次显示先全透明，定位到指针旁再显示内容，避免在默认位置闪现。
            if !was_visible {
                window.set_content_opacity(0.0);
            }
            match window.show() {
                Ok(()) => {
                    tracing::info!(busy, needs_position, "弹窗已显示");
                    window.invoke_grab_focus();
                    state.visible.store(true, Ordering::SeqCst);
                    *state
                        .armed_at
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                        Instant::now() + FOCUS_ARM;
                    cancel_idle_exit();
                    if needs_position {
                        position_at_pointer(&window, popup_width, popup_height);
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "弹窗显示失败");
                    window.set_content_opacity(1.0);
                }
            }
        }
        "update" => {
            apply_fields(&window, &fields);
        }
        "hide" => hide(weak, state),
        _ => {}
    }
}

fn apply_fields(window: &TranslatePopup, fields: &Value) {
    let text = |key: &str| fields.get(key).and_then(Value::as_str);
    let boolean = |key: &str| fields.get(key).and_then(Value::as_bool);

    if let Some(value) = text("source_text") {
        window.set_source_text(value.into());
    }
    if let Some(value) = text("result_text") {
        window.set_result_text(value.into());
    }
    if let Some(value) = text("status_text") {
        window.set_status_text(value.into());
    }
    if let Some(value) = boolean("busy") {
        window.set_busy(value);
    }
    if let Some(value) = boolean("error") {
        window.set_error(value);
    }
    if let Some(value) = boolean("favorited") {
        window.set_favorited(value);
    }
    if let Some(value) = text("busy_text") {
        window.set_busy_text(value.into());
    }
    if let Some(value) = fields.get("popup_width").and_then(Value::as_f64) {
        window.set_popup_width(value as f32);
    }
    if let Some(value) = fields.get("popup_height").and_then(Value::as_f64) {
        window.set_popup_height(value as f32);
    }
    if let Some(color) = text("theme_accent").and_then(parse_color) {
        window.set_theme_accent(color);
    }
    if let Some(color) = text("theme_background").and_then(parse_color) {
        window.set_theme_background(color);
    }
    if let Some(color) = text("theme_foreground").and_then(parse_color) {
        window.set_theme_foreground(color);
    }
    if let Some(color) = text("theme_muted").and_then(parse_color) {
        window.set_theme_muted(color);
    }
    if let Some(color) = text("theme_border").and_then(parse_color) {
        window.set_theme_border(color);
    }
}

/// 解析 `#rrggbb` / `rrggbb` 形式的主题色。
fn parse_color(value: &str) -> Option<slint::Color> {
    let value = value.trim();
    let value = value.strip_prefix('#').unwrap_or(value);
    if value.len() != 6 || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    let red = u8::from_str_radix(&value[0..2], 16).ok()?;
    let green = u8::from_str_radix(&value[2..4], 16).ok()?;
    let blue = u8::from_str_radix(&value[4..6], 16).ok()?;
    Some(slint::Color::from_rgb_u8(red, green, blue))
}

fn deactivate(weak: &slint::Weak<TranslatePopup>, state: &Arc<State>) {
    if !state.visible.load(Ordering::SeqCst) {
        return;
    }
    let armed = *state
        .armed_at
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if Instant::now() < armed {
        return;
    }
    tracing::info!("弹窗失焦，自动隐藏");
    hide(weak, state);
    send_action("close");
}

fn hide(weak: &slint::Weak<TranslatePopup>, state: &Arc<State>) {
    // 先标记不可见，避免窗口 hide 过程中的焦点事件再次触发关闭。
    let was_visible = state.visible.swap(false, Ordering::SeqCst);
    if let Some(window) = weak.upgrade() {
        let _ = window.hide();
    }
    if was_visible {
        tracing::info!("弹窗已隐藏，保留进程等待下一次划词");
    }
    schedule_idle_exit();
}

fn schedule_idle_exit() {
    IDLE_TIMER.with(|timer| {
        timer.start(TimerMode::SingleShot, IDLE_EXIT, || {
            tracing::info!("弹窗闲置超时，退出进程");
            let _ = slint::quit_event_loop();
        });
    });
}

fn cancel_idle_exit() {
    IDLE_TIMER.with(|timer| timer.stop());
}

/// 在后台线程探测指针位置并把弹窗摆过去，完成后恢复内容不透明度。
///
/// 探测/定位失败（非 niri、无指针、超时）时也会恢复不透明度，
/// 弹窗保持合成器默认位置，不影响使用。
fn position_at_pointer(window: &TranslatePopup, popup_width: f32, popup_height: f32) {
    let weak = window.as_weak();
    let pid = std::process::id();
    // 非 niri 环境无法定位，直接显示内容，跳过指针探测。
    if !niri::available() {
        window.set_content_opacity(1.0);
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("popup-position".into())
        .spawn(move || {
            let target = pointer::query();
            if let Some(target) = target {
                niri::position_popup(pid, &target, popup_width as f64, popup_height as f64);
            }
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    window.set_content_opacity(1.0);
                }
            });
        });
    // 线程创建失败时直接显示内容，保证弹窗一定可见。
    if spawned.is_err() {
        window.set_content_opacity(1.0);
    }
}

fn send_action(action: &'static str) {
    std::thread::Builder::new()
        .name("popup-action".into())
        .spawn(move || {
            use std::io::{Read, Write};

            let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket::socket_path()) else {
                return;
            };
            let body = serde_json::json!({
                "id": 1,
                "cmd": "popup_action",
                "payload": { "action": action },
            });
            let mut line = body.to_string();
            line.push('\n');
            if stream.write_all(line.as_bytes()).is_err() {
                return;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
            let mut reply = String::new();
            let _ = stream.read_to_string(&mut reply);
        })
        .ok();
}
