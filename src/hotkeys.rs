use anyhow::{Context, Result};
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;
use rust_i18n::t;
use tokio::sync::mpsc::UnboundedSender;

use crate::ipc::Job;
use crate::Action;

pub const SHORTCUTS: &[(&str, &str, &str)] = &[
    ("translate-selection", "划词翻译", "CTRL+ALT+e"),
    ("translate-input", "输入翻译", "CTRL+ALT+i"),
    ("ocr-translate", "截图翻译", "CTRL+ALT+o"),
];

/// 通过 xdg-desktop-portal 注册 Wayland 全局快捷键。
/// KDE Plasma 6 自带该 portal 实现，快捷键会出现在“系统设置 -> 快捷键”。
pub async fn run(tx: UnboundedSender<Job>) -> Result<()> {
    let proxy = GlobalShortcuts::new()
        .await
        .context("GlobalShortcuts portal 不可用")?;
    let session = proxy
        .create_session()
        .await
        .context("创建快捷键会话失败")?;

    let shortcuts: Vec<NewShortcut> = SHORTCUTS
        .iter()
        .map(|(id, description, trigger)| {
            let description = match *id {
                "translate-selection" => t!("hotkey.selection").to_string(),
                "translate-input" => t!("hotkey.input").to_string(),
                "ocr-translate" => t!("hotkey.ocr").to_string(),
                _ => (*description).to_string(),
            };
            NewShortcut::new(*id, description).preferred_trigger(Some(*trigger))
        })
        .collect();

    tracing::info!("正在注册全局快捷键（KDE 可能弹出确认窗口）");
    let request = proxy
        .bind_shortcuts(&session, &shortcuts, None)
        .await
        .context("调用 BindShortcuts 失败")?;
    let bound = request.response().context("快捷键绑定被拒绝")?;

    let mut pairs = Vec::new();
    for shortcut in bound.shortcuts() {
        tracing::info!(
            id = shortcut.id(),
            trigger = shortcut.trigger_description(),
            "已注册快捷键"
        );
        let trigger = shortcut
            .trigger_description()
            .trim()
            .trim_start_matches([',', ' '])
            .to_string();
        pairs.push((shortcut.id().to_string(), trigger));
    }
    let _ = tx.send(Job::Action(Action::HotkeySummary(pairs)));
    let _ = tx.send(Job::Action(Action::Status(
        t!("status.hotkeys_registered").to_string(),
    )));

    let mut activated = proxy
        .receive_activated()
        .await
        .context("订阅快捷键事件失败")?;

    while let Some(event) = activated.next().await {
        let action = match event.shortcut_id() {
            "translate-selection" => Action::Selection,
            "translate-input" => Action::Input,
            "ocr-translate" => Action::Ocr,
            other => {
                tracing::warn!(other, "收到未知快捷键事件");
                continue;
            }
        };
        tracing::info!(?action, "快捷键触发");
        let _ = tx.send(Job::Action(action));
    }

    Ok(())
}
