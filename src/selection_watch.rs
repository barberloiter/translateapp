use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc::UnboundedSender;
use wl_clipboard_rs::paste::Seat;
use wl_clipboard_rs::watch::{ClipboardEvent, ClipboardType, Watcher};

use crate::ipc::Job;
use crate::selection;
use crate::Action;

/// 选区稳定多久后才算一次有效划词；打字/拖选过程中的中间状态都会被合并掉。
const DEBOUNCE: Duration = Duration::from_millis(300);
const READ_TIMEOUT: Duration = Duration::from_millis(1500);
/// 同一段文字在这么长时间内只自动触发一次。
const DEDUPE: Duration = Duration::from_secs(30);
/// 太短（单个字符）不自动触发，避免输入法/输入框里逐字变化误触发。
const MIN_CHARS: usize = 2;
const MAX_BYTES: usize = 8000;

enum GateEvent {
    Changed,
    Cleared,
}

/// 监听 PRIMARY selection（划词）变化。
/// 事件驱动，不轮询；watcher 线程只负责收集变化，防抖与过滤在 gate 线程完成。
pub fn spawn(
    tx: UnboundedSender<Job>,
    enabled: Arc<AtomicBool>,
    last: Arc<Mutex<Option<String>>>,
    popup_visible: Arc<AtomicBool>,
    suppress_until: Arc<AtomicU64>,
) {
    let (event_tx, event_rx) = mpsc::channel();

    {
        let last = last.clone();
        let _ = std::thread::Builder::new()
            .name("selection-watch".into())
            .spawn(move || run_watcher(last, event_tx));
    }

    let _ = std::thread::Builder::new()
        .name("selection-gate".into())
        .spawn(move || run_gate(tx, enabled, last, popup_visible, suppress_until, event_rx));
}

fn run_watcher(last: Arc<Mutex<Option<String>>>, events: Sender<GateEvent>) {
    let mut watcher = match Watcher::new(ClipboardType::Primary, Seat::Unspecified) {
        Ok(watcher) => watcher,
        Err(err) => {
            tracing::warn!(error = %err, "划词监听启动失败（合成器不支持 data-control）");
            return;
        }
    };
    tracing::info!("划词监听已启动（PRIMARY selection）");

    // 第一次报告的是当前已有选区，不是用户新的划词，直接忽略。
    let mut first = true;

    loop {
        match watcher.next_event() {
            Ok(Some(ClipboardEvent::Changed {
                mime_types,
                mut offer,
                ..
            })) => {
                let Some(mime) = mime_types
                    .iter()
                    .find(|mime| mime.starts_with("text/plain"))
                    .cloned()
                else {
                    continue;
                };

                let Ok(mut reader) = offer.receive(&mime) else {
                    continue;
                };
                let mut text = String::new();
                if reader.read_to_string(&mut text).is_err() {
                    continue;
                }
                let text = text.trim().to_string();

                if text.is_empty() {
                    // 选区被清空：取消待触发的防抖。
                    let _ = events.send(GateEvent::Cleared);
                    first = false;
                    continue;
                }
                if text.len() > MAX_BYTES {
                    continue;
                }

                // 无论是否自动翻译，都缓存最新选区，供快捷键读取。
                if let Ok(mut cached) = last.lock() {
                    *cached = Some(text);
                }

                if first {
                    first = false;
                    continue;
                }
                let _ = events.send(GateEvent::Changed);
            }
            Ok(Some(ClipboardEvent::Cleared { .. })) => {
                first = false;
                let _ = events.send(GateEvent::Cleared);
            }
            Ok(None) => break,
            Err(err) => {
                tracing::warn!(error = %err, "划词监听已停止");
                break;
            }
        }
    }
}

fn run_gate(
    tx: UnboundedSender<Job>,
    enabled: Arc<AtomicBool>,
    last: Arc<Mutex<Option<String>>>,
    popup_visible: Arc<AtomicBool>,
    suppress_until: Arc<AtomicU64>,
    events: Receiver<GateEvent>,
) {
    let mut deadline: Option<Instant> = None;
    let mut last_text = String::new();
    let mut last_at = Instant::now() - DEDUPE;

    loop {
        let wait = deadline
            .map(|at| at.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(3600));

        match events.recv_timeout(wait) {
            Ok(GateEvent::Changed) => {
                // 选区还在变化（拖选/输入），不断后移触发时间。
                deadline = Some(Instant::now() + DEBOUNCE);
            }
            Ok(GateEvent::Cleared) => {
                deadline = None;
            }
            Err(RecvTimeoutError::Timeout) => {
                if deadline.take().is_none() {
                    continue;
                }
                if !enabled.load(Ordering::Relaxed) {
                    continue;
                }
                // 弹窗正在显示时用户通常在看译文，不再连续触发。
                if popup_visible.load(Ordering::Relaxed) {
                    continue;
                }
                if now_ms() < suppress_until.load(Ordering::Relaxed) {
                    continue;
                }

                let Some(text) = selection::read_primary_timeout(READ_TIMEOUT) else {
                    continue;
                };
                if !valid(&text) {
                    continue;
                }
                if text == last_text && last_at.elapsed() < DEDUPE {
                    continue;
                }

                if let Ok(mut cached) = last.lock() {
                    *cached = Some(text.clone());
                }
                tracing::debug!(chars = text.chars().count(), "划词触发");
                last_text = text.clone();
                last_at = Instant::now();
                let _ = tx.send(Job::Action(Action::AutoSelection(text)));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn valid(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_BYTES {
        return false;
    }
    if text.chars().count() < MIN_CHARS {
        return false;
    }
    text.chars().any(char::is_alphanumeric)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}
