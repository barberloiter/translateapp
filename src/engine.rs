use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rust_i18n::t;
use serde_json::{json, Value};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::popup_host::Host;
use crate::terminal::LaunchMode;
use crate::{
    config, favorites, hotkeys, i18n, ipc, kwin, lang, ocr, screenshot, selection, selection_watch,
    terminal, translate, tts, Action,
};

pub struct Shared {
    pub last_result: Mutex<String>,
    pub last_source: Mutex<String>,
    pub last_source_lang: Mutex<String>,
    pub last_target_lang: Mutex<String>,
    pub last_provider: Mutex<String>,
    pub last_error: AtomicBool,
    pub last_selection: Arc<Mutex<Option<String>>>,
    pub auto_speak: Arc<AtomicBool>,
    pub auto_selection: Arc<AtomicBool>,
    pub hotkeys: Mutex<Vec<(String, String)>>,
    pub status: Mutex<String>,
    pub favorited: AtomicBool,
    pub popup_visible: Arc<AtomicBool>,
    /// 在这之前忽略新的划词事件（我们自己写剪贴板后的静默期）。
    pub suppress_selection_until: Arc<AtomicU64>,
    /// resident 模式下由常驻进程持有的终端进程句柄。
    pub tui_child: Mutex<Option<Child>>,
}

impl Shared {
    pub fn new(config: &config::Config) -> Self {
        Self {
            last_result: Mutex::new(String::new()),
            last_source: Mutex::new(String::new()),
            last_source_lang: Mutex::new(config.source_lang.clone()),
            last_target_lang: Mutex::new(config.target_lang.clone()),
            last_provider: Mutex::new(config::provider_summary(config)),
            last_error: AtomicBool::new(false),
            last_selection: Arc::new(Mutex::new(None)),
            auto_speak: Arc::new(AtomicBool::new(config.behavior.auto_speak)),
            auto_selection: Arc::new(AtomicBool::new(config.behavior.auto_selection)),
            hotkeys: Mutex::new(Vec::new()),
            status: Mutex::new(String::new()),
            favorited: AtomicBool::new(false),
            popup_visible: Arc::new(AtomicBool::new(false)),
            suppress_selection_until: Arc::new(AtomicU64::new(0)),
            tui_child: Mutex::new(None),
        }
    }
}

fn get<T: Clone>(mutex: &Mutex<T>) -> T {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn set<T>(mutex: &Mutex<T>, value: T) {
    *mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// 自己写剪贴板后短暂忽略划词事件，避免 Klipper 同步等原因把自己写的译文当成新选区。
fn suppress_selection(shared: &Shared, millis: u64) {
    shared
        .suppress_selection_until
        .store(now_ms().saturating_add(millis), Ordering::Relaxed);
}

/// 快捷键摘要按当前界面语言生成，切换语言后由 State 重新取。
fn hotkey_summary(shared: &Shared) -> String {
    let items = get(&shared.hotkeys);
    items
        .iter()
        .map(|(id, trigger)| {
            let name = match id.as_str() {
                "translate-selection" => t!("hotkey.selection").to_string(),
                "translate-input" => t!("hotkey.input").to_string(),
                "ocr-translate" => t!("hotkey.ocr").to_string(),
                _ => id.clone(),
            };
            t!(
                "hotkey.summary",
                name = name.as_str(),
                trigger = trigger.as_str()
            )
            .to_string()
        })
        .collect::<Vec<_>>()
        .join("      ")
}

/// 获取当前选区：优先用常驻监听缓存的 PRIMARY 文本
/// （直接读取剪贴板依赖键盘焦点，快捷键触发时往往拿不到）；
/// 缓存为空时再尝试直接读取。
async fn current_selection(shared: &Shared) -> Option<String> {
    if let Some(text) = get(&shared.last_selection) {
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    match tokio::time::timeout(Duration::from_millis(600), selection::read_selection()).await {
        Ok(Ok(text)) if !text.trim().is_empty() => Some(text.trim().to_string()),
        _ => None,
    }
}

pub async fn run(
    mut rx: UnboundedReceiver<ipc::Job>,
    popup: Arc<Host>,
    tx: UnboundedSender<ipc::Job>,
    shared: Arc<Shared>,
) {
    if let Err(err) = config::ensure() {
        tracing::error!(error = %err, "初始化配置失败");
    }

    // 划词监听常驻启动，开关只控制是否处理事件。
    selection_watch::spawn(
        tx.clone(),
        shared.auto_selection.clone(),
        shared.last_selection.clone(),
        shared.popup_visible.clone(),
        shared.suppress_selection_until.clone(),
    );

    let hotkey_tx = tx.clone();
    tokio::spawn(async move {
        if let Err(err) = hotkeys::run(hotkey_tx).await {
            tracing::warn!(error = %err, "全局快捷键注册失败");
        }
    });

    let ipc_tx = tx.clone();
    tokio::spawn(async move {
        if let Err(err) = ipc::serve(ipc_tx).await {
            tracing::warn!(error = %err, "IPC 服务启动失败");
        }
    });

    while let Some(job) = rx.recv().await {
        let popup = popup.clone();
        let shared = shared.clone();
        tokio::spawn(async move {
            match job {
                ipc::Job::Action(action) => handle_action(action, &popup, &shared).await,
                ipc::Job::Query(query, reply) => {
                    let result = handle_query(query, &popup, &shared).await;
                    let _ = reply.send(result);
                }
            }
        });
    }
}

async fn handle_action(action: Action, popup: &Arc<Host>, shared: &Arc<Shared>) {
    match action {
        Action::Input => {
            let with_selection = config::load()
                .map(|config| config.behavior.auto_input_selection)
                .unwrap_or(false);
            if let Err(err) = launch_tui(shared, false, with_selection) {
                let error = format!("{err:#}");
                let message = t!("status.launch_failed", error = error.as_str()).to_string();
                popup_notice(shared, popup, &message);
            }
        }
        Action::OpenSettings => {
            if let Err(err) = launch_tui(shared, true, false) {
                let error = format!("{err:#}");
                let message = t!("status.launch_failed", error = error.as_str()).to_string();
                popup_notice(shared, popup, &message);
            }
        }
        Action::Selection => match current_selection(shared).await {
            Some(text) => translate_to_popup(text, popup, shared).await,
            None => popup_notice(shared, popup, &t!("status.no_selection")),
        },
        Action::AutoSelection(text) => translate_to_popup(text, popup, shared).await,
        Action::Ocr => ocr_flow(popup, shared).await,
        Action::TranslateText(text) => {
            if text.trim().is_empty() {
                popup_notice(shared, popup, &t!("status.input_empty"));
            } else {
                translate_to_popup(text, popup, shared).await;
            }
        }
        Action::Speak => speak_last(popup, shared).await,
        Action::Status(text) => {
            set(&shared.status, text.clone());
            if shared.popup_visible.load(Ordering::Relaxed) {
                popup_status(popup, &text);
            }
        }
        Action::HotkeySummary(pairs) => set(&shared.hotkeys, pairs),
        Action::Quit => quit_soon(),
    }
}

async fn handle_query(query: ipc::Query, popup: &Arc<Host>, shared: &Arc<Shared>) -> Result<Value, String> {
    use ipc::Query;

    match query {
        Query::Ping => Ok(json!({ "pong": true })),

        Query::State => {
            let config = config::load().map_err(|err| format!("{err:#}"))?;
            let providers = config
                .providers
                .iter()
                .map(|provider| {
                    json!({
                        "name": provider.name,
                        "enabled": provider.enabled,
                        "model": provider.model,
                    })
                })
                .collect::<Vec<_>>();
            Ok(json!({
                "provider_summary": config::provider_summary(&config),
                "active_provider": config::active_provider_name(&config),
                "providers": providers,
                "source_lang": config.source_lang,
                "target_lang": config.target_lang,
                "auto_speak": shared.auto_speak.load(Ordering::Relaxed),
                "auto_selection": shared.auto_selection.load(Ordering::Relaxed),
                "auto_input_selection": config.behavior.auto_input_selection,
                "provider_vision": config::active_provider(&config).map(|p| p.vision).unwrap_or(false),
                "launch_mode": config.tui.launch_mode,
                "hotkey_summary": hotkey_summary(shared),
                "status": get(&shared.status),
                "status_error": shared.last_error.load(Ordering::Relaxed),
                "ui_language": i18n::current(),
                "ui_language_setting": config.ui.language,
            }))
        }

        Query::Translate {
            text,
            source_lang,
            target_lang,
        } => {
            if text.trim().is_empty() {
                return Err(t!("status.input_empty").to_string());
            }
            let config = {
                let _guard = CONFIG_WRITE_LOCK
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut config = config::load().map_err(|err| format!("{err:#}"))?;
                let mut changed = false;
                if let Some(value) = source_lang {
                    if config.source_lang != value {
                        config.source_lang = value;
                        changed = true;
                    }
                }
                if let Some(value) = target_lang {
                    if config.target_lang != value {
                        config.target_lang = value;
                        changed = true;
                    }
                }
                if changed {
                    if let Err(err) = config::save(&config) {
                        tracing::warn!(error = %err, "保存翻译语言失败");
                    }
                }
                config
            };
            let output = translate::translate(&config, &text)
                .await
                .map_err(|err| format!("{err:#}"))?;

            set(&shared.last_source, text.clone());
            set(&shared.last_result, output.text.clone());
            set(&shared.last_source_lang, config.source_lang.clone());
            set(&shared.last_target_lang, config.target_lang.clone());
            set(&shared.last_provider, output.provider.clone());
            shared.last_error.store(false, Ordering::Relaxed);
            shared.favorited.store(
                favorites::is_favorited(&text, &output.text),
                Ordering::Relaxed,
            );

            Ok(json!({
                "text": output.text,
                "provider": output.provider,
                "source_lang": config.source_lang,
                "target_lang": config.target_lang,
                "favorited": shared.favorited.load(Ordering::Relaxed),
            }))
        }

        Query::SelectionText => Ok(json!({
            "text": get(&shared.last_selection).unwrap_or_default(),
        })),

        Query::Speak { text, lang } => {
            // 显式文本优先；未提供文本时按 [behavior] speak_lang 选择原文或译文。
            let (text, lang) = match text.filter(|value| !value.trim().is_empty()) {
                Some(value) => {
                    let lang = lang.unwrap_or_else(|| {
                        config::load()
                            .map(|config| config.target_lang)
                            .unwrap_or_else(|_| "en".into())
                    });
                    (value, lang)
                }
                None => {
                    if shared.last_error.load(Ordering::Relaxed) {
                        return Err(t!("status.no_result_speak").to_string());
                    }
                    let source = get(&shared.last_source);
                    let source_lang = get(&shared.last_source_lang);
                    let result = get(&shared.last_result);
                    let result_lang = get(&shared.last_target_lang);
                    let speak_lang = config::load()
                        .ok()
                        .and_then(|config| config.behavior.speak_lang);
                    let (picked_text, picked_lang) = pick_speak_target(
                        &source,
                        &source_lang,
                        &result,
                        &result_lang,
                        speak_lang.as_deref(),
                    );
                    if picked_text.is_empty() {
                        return Err(t!("status.no_result_speak").to_string());
                    }
                    // 显式指定的语言仍然优先，否则用所选内容自身的语言。
                    (picked_text, lang.unwrap_or(picked_lang))
                }
            };
            tokio::spawn(async move {
                let _ = tts::speak(&text, &lang).await;
            });
            Ok(json!({ "spoken": true }))
        }

        Query::Copy { text } => {
            selection::write_clipboard(&text)
                .await
                .map_err(|err| format!("{err:#}"))?;
            suppress_selection(shared, 1500);
            Ok(json!({ "copied": true }))
        }

        Query::PopupAction { action } => {
            tracing::debug!(action = action.as_str(), "弹窗动作");
            match action.as_str() {
                "close" => popup_hide(shared, popup),
                "replace" => replace_selection(popup, shared).await,
                "copy" => copy_last(popup, shared).await,
                "speak" => speak_last(popup, shared).await,
                "favorite" => toggle_favorite(popup, shared),
                "swap" => swap_and_retranslate(popup, shared).await,
                other => return Err(format!("未知的弹窗动作: {other}")),
            }
            Ok(json!({ "ok": true }))
        }

        Query::SetBehavior {
            auto_speak,
            auto_selection,
            auto_input_selection,
        } => {
            if let Some(value) = auto_speak {
                shared.auto_speak.store(value, Ordering::Relaxed);
            }
            if let Some(value) = auto_selection {
                shared.auto_selection.store(value, Ordering::Relaxed);
            }
            update_config(move |config| {
                if let Some(value) = auto_speak {
                    config.behavior.auto_speak = value;
                }
                if let Some(value) = auto_selection {
                    config.behavior.auto_selection = value;
                }
                if let Some(value) = auto_input_selection {
                    config.behavior.auto_input_selection = value;
                }
            });
            Ok(json!({
                "auto_speak": shared.auto_speak.load(Ordering::Relaxed),
                "auto_selection": shared.auto_selection.load(Ordering::Relaxed),
                "auto_input_selection": auto_input_selection,
            }))
        }

        Query::SetProviderVision { enabled } => {
            update_config(move |config| {
                if let Some(provider) = config::active_provider_mut(config) {
                    provider.vision = enabled;
                }
            });
            Ok(json!({ "provider_vision": enabled }))
        }

        Query::SetProvider { name } => {
            let name = name.filter(|value| !value.trim().is_empty());
            if let Some(name) = &name {
                let exists = config::load()
                    .map(|config| config.providers.iter().any(|p| &p.name == name))
                    .unwrap_or(false);
                if !exists {
                    return Err(format!("翻译服务不存在: {name}"));
                }
            }
            update_config(move |config| config.active_provider = name);
            let config = config::load().map_err(|err| format!("{err:#}"))?;
            let summary = config::provider_summary(&config);
            set(&shared.last_provider, summary.clone());
            Ok(json!({
                "provider_summary": summary,
                "active_provider": config::active_provider_name(&config),
            }))
        }

        Query::SetLaunchMode { mode } => {
            if mode != "window" && mode != "resident" {
                return Err(t!("error.launch_mode").to_string());
            }
            update_config({
                let mode = mode.clone();
                move |config| config.tui.launch_mode = mode
            });
            Ok(json!({ "launch_mode": mode }))
        }

        Query::SetUiLanguage { language } => {
            if !i18n::is_setting(&language) {
                return Err(format!("unsupported interface language: {language}"));
            }
            update_config({
                let language = language.clone();
                move |config| config.ui.language = language
            });
            let resolved = i18n::init(&language);
            set(&shared.status, t!("status.ready").to_string());
            shared.last_error.store(false, Ordering::Relaxed);
            Ok(json!({
                "ui_language": resolved,
                "ui_language_setting": language,
            }))
        }

        Query::SetLangs {
            source_lang,
            target_lang,
        } => {
            if target_lang.as_deref() == Some(lang::AUTO) {
                return Err(t!("error.target_auto").to_string());
            }
            update_config(|config| {
                if let Some(value) = &source_lang {
                    config.source_lang = value.clone();
                }
                if let Some(value) = &target_lang {
                    config.target_lang = value.clone();
                }
            });
            let config = config::load().map_err(|err| format!("{err:#}"))?;
            Ok(json!({
                "source_lang": config.source_lang,
                "target_lang": config.target_lang,
            }))
        }

        Query::SwapLangs { source_text } => {
            let sample = source_text.unwrap_or_else(|| get(&shared.last_source));
            let (source_lang, target_lang) = swap_languages(&sample)?;
            Ok(json!({
                "source_lang": source_lang,
                "target_lang": target_lang,
            }))
        }

        Query::OpenConfig => {
            let path = config::config_path();
            let _ = tokio::process::Command::new("xdg-open").arg(path).spawn();
            Ok(json!({ "opened": true }))
        }

        Query::Favorite {
            source,
            target,
            source_lang,
            target_lang,
        } => {
            let favorite = favorites::Favorite::new(&source, &target, &source_lang, &target_lang);
            let favorited = favorites::toggle(favorite);
            if source == get(&shared.last_source) && target == get(&shared.last_result) {
                shared.favorited.store(favorited, Ordering::Relaxed);
            }
            Ok(json!({ "favorited": favorited }))
        }

        Query::Favorites => {
            let items: Vec<Value> = favorites::load()
                .iter()
                .map(|item| {
                    json!({
                        "source": item.source,
                        "target": item.target,
                        "source_lang": item.source_lang,
                        "target_lang": item.target_lang,
                        "created_at": item.created_at,
                    })
                })
                .collect();
            Ok(json!({ "items": items }))
        }

        Query::Quit => {
            quit_soon();
            Ok(json!({ "quitting": true }))
        }
    }
}

fn quit_soon() {
    // 留出时间让 IPC 响应写出，再退出进程；弹窗子进程会在 stdin EOF 后退出。
    tokio::spawn(async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        std::process::exit(0);
    });
}

fn launch_tui(shared: &Arc<Shared>, settings: bool, with_selection: bool) -> Result<()> {
    let config = config::load().unwrap_or_default();
    let mut args = Vec::new();
    if settings {
        args.push("--settings".into());
    }
    if with_selection {
        args.push("--with-selection".into());
    }
    let mode = if config.tui.is_resident() {
        LaunchMode::Resident
    } else {
        LaunchMode::Window
    };
    terminal::launch(mode, &args, &shared.tui_child)
}

fn swap_languages(sample: &str) -> Result<(String, String), String> {
    let _guard = CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut config = config::load().map_err(|err| format!("{err:#}"))?;
    if config.target_lang == lang::AUTO {
        return Err(t!("error.target_auto").to_string());
    }

    let mut next_source = if config.source_lang == lang::AUTO {
        lang::detect(sample).unwrap_or("en").to_string()
    } else {
        config.source_lang.clone()
    };
    let next_target = config.target_lang.clone();
    if next_source == next_target {
        // 自动探测结果与目标语言相同时，换成一个不同的常见语言，避免原地互译。
        next_source = if next_target.starts_with("zh") {
            "en".into()
        } else {
            "zh-CN".into()
        };
    }

    config.source_lang = next_target;
    config.target_lang = next_source;
    config::save(&config).map_err(|err| format!("{err:#}"))?;
    Ok((config.source_lang, config.target_lang))
}

async fn ocr_flow(popup: &Arc<Host>, shared: &Arc<Shared>) {
    popup_hide(shared, popup);
    tokio::time::sleep(Duration::from_millis(120)).await;

    tracing::info!("开始截图");
    let path = match screenshot::capture().await {
        Ok(path) => {
            tracing::info!(path = %path.display(), "截图完成");
            path
        }
        Err(err) => {
            tracing::warn!(error = %err, "截图失败");
            let error = format!("{err:#}");
            let message = t!("status.screenshot_failed", error = error.as_str()).to_string();
            popup_notice(shared, popup, &message);
            return;
        }
    };

    let config = config::load().unwrap_or_default();

    // 模型支持图片输入时优先让模型直接识别并翻译，失败再回退系统 OCR。
    let vision = config
        .providers
        .iter()
        .find(|provider| provider.enabled)
        .map(|provider| provider.vision && provider.kind == "openai")
        .unwrap_or(false);

    if vision {
        tracing::info!("使用模型图片翻译");
        let source = t!("status.image_source").to_string();
        set(&shared.last_source, source.clone());
        set(&shared.last_result, String::new());
        set(&shared.last_source_lang, config.source_lang.clone());
        set(&shared.last_target_lang, config.target_lang.clone());
        set(&shared.last_provider, config::provider_summary(&config));
        shared.last_error.store(false, Ordering::Relaxed);
        shared.favorited.store(false, Ordering::Relaxed);
        popup_refresh(shared, popup, true, &t!("status.vision_running"));

        match translate::translate_image(&config, &path).await {
            Ok(output) => {
                let _ = std::fs::remove_file(&path);
                tracing::info!(chars = output.text.chars().count(), "模型图片翻译完成");
                set(&shared.last_result, output.text.clone());
                set(&shared.last_provider, output.provider.clone());
                shared.favorited.store(
                    favorites::is_favorited(&source, &output.text),
                    Ordering::Relaxed,
                );
                popup_refresh(
                    shared,
                    popup,
                    false,
                    &t!("status.done_with", provider = output.provider.as_str()),
                );
                if shared.auto_speak.load(Ordering::Relaxed) {
                    let (text, lang) = pick_speak_target(
                        &source,
                        &config.source_lang,
                        &output.text,
                        &config.target_lang,
                        config.behavior.speak_lang.as_deref(),
                    );
                    tokio::spawn(async move {
                        let _ = tts::speak(&text, &lang).await;
                    });
                }
                return;
            }
            Err(err) => {
                tracing::warn!(error = %err, "模型图片翻译失败，回退系统 OCR");
            }
        }
    }

    set(&shared.last_source, String::new());
    set(&shared.last_result, String::new());
    set(&shared.last_source_lang, config.source_lang.clone());
    set(&shared.last_target_lang, config.target_lang.clone());
    set(&shared.last_provider, config::provider_summary(&config));
    shared.last_error.store(false, Ordering::Relaxed);
    popup_refresh(shared, popup, true, &t!("status.ocr_running"));

    let result = ocr::recognize(&path, &config.ocr_langs).await;
    let _ = std::fs::remove_file(&path);

    match result {
        Ok(text) => {
            tracing::info!(chars = text.chars().count(), "OCR 完成");
            translate_to_popup(text, popup, shared).await;
        }
        Err(err) => {
            tracing::warn!(error = %err, "OCR 失败");
            set(&shared.last_result, format!("{err:#}"));
            shared.last_error.store(true, Ordering::Relaxed);
            popup_refresh(shared, popup, false, &t!("status.ocr_failed"));
        }
    }
}

async fn translate_to_popup(text: String, popup: &Arc<Host>, shared: &Arc<Shared>) {
    let config = match config::load() {
        Ok(config) => config,
        Err(err) => {
            let error = format!("{err:#}");
            let message = t!("status.config_read_failed", error = error.as_str()).to_string();
            popup_notice(shared, popup, &message);
            return;
        }
    };

    set(&shared.last_source, text.clone());
    set(&shared.last_result, String::new());
    set(&shared.last_source_lang, config.source_lang.clone());
    set(&shared.last_target_lang, config.target_lang.clone());
    set(&shared.last_provider, config::provider_summary(&config));
    shared.last_error.store(false, Ordering::Relaxed);
    shared.favorited.store(false, Ordering::Relaxed);
    popup_refresh(shared, popup, true, "");

    match translate::translate(&config, &text).await {
        Ok(output) => {
            set(&shared.last_result, output.text.clone());
            set(&shared.last_provider, output.provider.clone());
            shared.favorited.store(
                favorites::is_favorited(&text, &output.text),
                Ordering::Relaxed,
            );
            popup_refresh(
                shared,
                popup,
                false,
                &t!("status.done_with", provider = output.provider.as_str()),
            );

            if shared.auto_speak.load(Ordering::Relaxed) {
                let (text, lang) = pick_speak_target(
                    &text,
                    &config.source_lang,
                    &output.text,
                    &config.target_lang,
                    config.behavior.speak_lang.as_deref(),
                );
                tokio::spawn(async move {
                    let _ = tts::speak(&text, &lang).await;
                });
            }
        }
        Err(err) => {
            set(&shared.last_result, format!("{err:#}"));
            shared.last_error.store(true, Ordering::Relaxed);
            popup_refresh(shared, popup, false, &t!("status.translate_failed"));
        }
    }
}

/// 语言代码匹配：忽略大小写与地区后缀（"en" 匹配 "en-US"）；"auto" 不匹配任何具体语言。
fn lang_matches(a: &str, b: &str) -> bool {
    let a = a.trim().to_lowercase();
    let b = b.trim().to_lowercase();
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == "auto" || b == "auto" {
        return false;
    }
    if a == b {
        return true;
    }
    let a_primary = a.split(['-', '_']).next().unwrap_or(&a);
    let b_primary = b.split(['-', '_']).next().unwrap_or(&b);
    a_primary == b_primary
}

/// 按 [behavior] speak_lang 选择朗读内容：源语言匹配 speak_lang 且原文非空时读原文，
/// 否则读译文（译文语言）。speak_lang 未设置时始终读译文。
///
/// 已知限制：source_lang 为 "auto" 时应用不知道探测出的语言，"auto" 永远不会
/// 匹配具体的 speak_lang，因此总是回退朗读译文。
fn pick_speak_target(
    source: &str,
    source_lang: &str,
    result: &str,
    result_lang: &str,
    speak_lang: Option<&str>,
) -> (String, String) {
    let speak_lang = speak_lang.map(str::trim).filter(|s| !s.is_empty());
    match speak_lang {
        Some(sl) if lang_matches(source_lang, sl) && !source.trim().is_empty() => {
            (source.to_string(), source_lang.to_string())
        }
        _ => (result.to_string(), result_lang.to_string()),
    }
}

async fn speak_last(popup: &Arc<Host>, shared: &Arc<Shared>) {
    let source = get(&shared.last_source);
    let source_lang = get(&shared.last_source_lang);
    let result = get(&shared.last_result);
    let result_lang = get(&shared.last_target_lang);
    let speak_lang = config::load()
        .ok()
        .and_then(|config| config.behavior.speak_lang);
    let (text, lang) = pick_speak_target(
        &source,
        &source_lang,
        &result,
        &result_lang,
        speak_lang.as_deref(),
    );
    if text.is_empty() || shared.last_error.load(Ordering::Relaxed) {
        popup_status(popup, &t!("status.no_result_speak"));
        return;
    }
    tokio::spawn(async move {
        let _ = tts::speak(&text, &lang).await;
    });
    popup_status(popup, &t!("status.speaking"));
}

async fn copy_last(popup: &Arc<Host>, shared: &Arc<Shared>) {
    let text = get(&shared.last_result);
    if text.is_empty() || shared.last_error.load(Ordering::Relaxed) {
        popup_status(popup, &t!("status.no_result_copy"));
        return;
    }
    match selection::write_clipboard(&text).await {
        Ok(()) => {
            suppress_selection(shared, 1500);
            popup_status(popup, &t!("status.copied"));
        }
        Err(err) => {
            let error = format!("{err:#}");
            let message = t!("status.copy_failed", error = error.as_str()).to_string();
            popup_status(popup, &message);
        }
    }
}

async fn replace_selection(popup: &Arc<Host>, shared: &Arc<Shared>) {
    let text = get(&shared.last_result);
    if text.is_empty() || shared.last_error.load(Ordering::Relaxed) {
        popup_status(popup, &t!("status.no_result_replace"));
        return;
    }
    if let Err(err) = selection::write_clipboard(&text).await {
        let error = format!("{err:#}");
        let message = t!("status.copy_failed", error = error.as_str()).to_string();
        popup_status(popup, &message);
        return;
    }
    suppress_selection(shared, 1500);

    // 没有 wtype 时无法模拟 Ctrl+V；保留弹窗并提示用户手动粘贴。
    if !command_exists("wtype") {
        tracing::warn!("wtype 不可用：译文已复制，请手动 Ctrl+V");
        popup_status(popup, &t!("status.replace_manual"));
        return;
    }

    popup_hide(shared, popup);
    tokio::time::sleep(Duration::from_millis(150)).await;

    let ok = tokio::process::Command::new("wtype")
        .args(["-M", "ctrl", "-k", "v", "-m", "ctrl"])
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false);
    if !ok {
        tracing::warn!("wtype 执行失败：译文已复制到剪贴板，请手动 Ctrl+V");
    }
}

fn command_exists(name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .any(|candidate| candidate.is_file())
}

fn toggle_favorite(popup: &Arc<Host>, shared: &Arc<Shared>) {
    let source = get(&shared.last_source);
    let target = get(&shared.last_result);
    if target.is_empty() || shared.last_error.load(Ordering::Relaxed) {
        popup_status(popup, &t!("status.no_result_favorite"));
        return;
    }

    let favorite = favorites::Favorite::new(
        &source,
        &target,
        &get(&shared.last_source_lang),
        &get(&shared.last_target_lang),
    );
    let favorited = favorites::toggle(favorite);
    shared.favorited.store(favorited, Ordering::Relaxed);

    let message = if favorited {
        t!("status.favorited")
    } else {
        t!("status.unfavorited")
    }
    .to_string();
    popup.update(json!({
        "favorited": favorited,
        "status_text": message,
    }));
}

async fn swap_and_retranslate(popup: &Arc<Host>, shared: &Arc<Shared>) {
    let source = get(&shared.last_source);
    match swap_languages(&source) {
        Ok((source_lang, target_lang)) => {
            set(&shared.last_source_lang, source_lang);
            set(&shared.last_target_lang, target_lang);
            if source.trim().is_empty() {
                popup_status(popup, &t!("status.no_source"));
            } else {
                translate_to_popup(source, popup, shared).await;
            }
        }
        Err(err) => popup_status(popup, &err),
    }
}

fn popup_notice(shared: &Shared, popup: &Arc<Host>, message: &str) {
    let config = config::load().unwrap_or_default();
    set(&shared.last_source, String::new());
    set(&shared.last_result, String::new());
    set(&shared.last_provider, config::provider_summary(&config));
    set(&shared.last_source_lang, config.source_lang);
    set(&shared.last_target_lang, config.target_lang);
    shared.last_error.store(false, Ordering::Relaxed);
    shared.favorited.store(false, Ordering::Relaxed);
    popup_refresh(shared, popup, false, message);
}

fn popup_refresh(shared: &Shared, popup: &Arc<Host>, busy: bool, status: &str) {
    let source = get(&shared.last_source);
    let result = get(&shared.last_result);
    let favorited = shared.favorited.load(Ordering::Relaxed);
    let error = shared.last_error.load(Ordering::Relaxed);

    // 词典结果首行的音标提到词头行，义项从音标之后开始显示。
    let (phonetic, result_text) = split_phonetic(&result);
    let source_text = if phonetic.is_empty() {
        source
    } else {
        format!("{} {}", source.trim(), phonetic)
    };
    let width = popup_width(&source_text, &result_text);
    let height = popup_height(&source_text, &result_text, status, width);
    let palette = config::load()
        .map(|config| config::Palette::from_theme(&config.theme))
        .unwrap_or_default();

    popup.show(json!({
        "source_text": source_text,
        "result_text": result_text,
        "status_text": status,
        "busy": busy,
        "error": error,
        "favorited": favorited,
        "busy_text": t!("popup.translating").to_string(),
        "theme_accent": palette.accent_hex(),
        "theme_background": palette.background_hex(),
        "theme_foreground": palette.foreground_hex(),
        "theme_muted": palette.muted_hex(),
        "theme_border": palette.border_hex(),
        "popup_width": width,
        "popup_height": height,
    }));
    kwin::raise_soon();
    shared.popup_visible.store(true, Ordering::Relaxed);
}

/// 拆出词典结果开头的音标：`/kəˈmɑːnd/ n. 命令` -> `("/kəˈmɑːnd/", "n. 命令")`。
/// 只认行首 `/.../` 且后面紧跟空白或行尾的格式，非词典结果原样返回。
fn split_phonetic(result: &str) -> (String, String) {
    let line_end = result.find('\n').unwrap_or(result.len());
    let first = result[..line_end].trim_start();
    let rest = &result[line_end..];
    if let Some(after_open) = first.strip_prefix('/') {
        if let Some(close) = after_open.find('/') {
            let after = &after_open[close + 1..];
            if after.chars().next().map_or(true, char::is_whitespace) {
                let phonetic = format!("/{}/", &after_open[..close]);
                let remainder = after.trim_start();
                let mut text = String::with_capacity(remainder.len() + rest.len());
                text.push_str(remainder);
                text.push_str(rest);
                return (phonetic, text);
            }
        }
    }
    (String::new(), result.to_string())
}

fn popup_hide(shared: &Shared, popup: &Arc<Host>) {
    popup.hide();
    shared.popup_visible.store(false, Ordering::Relaxed);
    // 关闭弹窗的那次点击/按键可能改变选区，短暂静默避免立刻再次触发。
    suppress_selection(shared, 600);
}

fn popup_status(popup: &Arc<Host>, text: &str) {
    popup.update(json!({ "status_text": text }));
}

/// 弹窗内容区左右的固定占位：卡片外边距 8 + 图标栏 42 + 正文左 20 / 右 6。
const CHROME_WIDTH: f32 = 76.0;
/// 词头 20px 字号下，一个「单位宽」（CJK 记 2）约 10px。
const SOURCE_UNIT: f32 = 10.0;
/// 译文 24px 字号下，一个单位宽约 12px。
const RESULT_UNIT: f32 = 12.0;

/// 根据内容估算弹窗宽度：短词收窄、长文加宽，最高 720、最低 240。
fn popup_width(source: &str, result: &str) -> f32 {
    let source_units = max_line_units(source);
    let result_units = max_line_units(result);
    let natural = (source_units as f32 * SOURCE_UNIT)
        .max(result_units as f32 * RESULT_UNIT)
        + CHROME_WIDTH;
    natural.clamp(240.0, 720.0)
}

/// 根据内容和已确定的宽度估算弹窗高度：短文本紧凑、长文本最高 620。
/// 对应 ui/app.slint 的排版：上下 4px 外边距、正文 16px 内边距、
/// 词头 20px 行高 28、间距 12、译文 24px 行高 34、状态行 11px 行高 16。
fn popup_height(source: &str, result: &str, status: &str, width: f32) -> f32 {
    let content = (width - CHROME_WIDTH).max(1.0);
    let source_cols = (content / SOURCE_UNIT).floor().max(1.0) as usize;
    let result_cols = (content / RESULT_UNIT).floor().max(1.0) as usize;
    let source_lines = wrapped_lines(source, source_cols);
    let result_lines = wrapped_lines(result, result_cols);
    let mut height = 8.0
        + 16.0
        + 16.0
        + 28.0 * source_lines as f32
        + 12.0
        + 34.0 * result_lines as f32;
    if !status.trim().is_empty() {
        height += 8.0 + 16.0;
    }
    height.clamp(110.0, 620.0)
}

/// 文本中最长一行占用的「单位宽」（CJK 记 2，其余记 1）。
fn max_line_units(text: &str) -> usize {
    text.lines()
        .map(|line| {
            line.chars()
                .map(|ch| if ch as u32 > 0x2E80 { 2 } else { 1 })
                .sum()
        })
        .max()
        .unwrap_or(1)
        .max(1)
}

/// 按显示宽度估算换行行数（CJK 记 2 个单位）。
fn wrapped_lines(text: &str, width: usize) -> usize {
    if text.trim().is_empty() {
        return 1;
    }
    text.lines()
        .map(|line| {
            let units: usize = line
                .chars()
                .map(|ch| if ch as u32 > 0x2E80 { 2 } else { 1 })
                .sum();
            ((units + width - 1) / width).max(1)
        })
        .sum::<usize>()
        .max(1)
}

// 配置写入串行化：连续操作会短时间产生多次保存请求，
// 并发 load+save 可能互相覆盖。
static CONFIG_WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn update_config(update: impl FnOnce(&mut config::Config)) {
    let _guard = CONFIG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match config::load() {
        Ok(mut config) => {
            update(&mut config);
            match config::save(&config) {
                Ok(()) => tracing::debug!(providers = config.providers.len(), "配置已保存"),
                Err(err) => tracing::warn!(error = %err, "保存配置失败"),
            }
        }
        Err(err) => tracing::warn!(error = %err, "读取配置失败，本次修改未保存"),
    }
}

#[cfg(test)]
mod popup_size_tests {
    use super::*;

    #[test]
    fn cjk_counts_double_width() {
        assert_eq!(max_line_units("ab"), 2);
        assert_eq!(max_line_units("你"), 2);
        assert_eq!(max_line_units("你好"), 4);
        assert_eq!(max_line_units(""), 1);
    }

    #[test]
    fn wrapped_lines_counts_display_width() {
        // 宽度 4 个单位：「你好」(4) 一行，「你好你」(6) 两行。
        assert_eq!(wrapped_lines("你好", 4), 1);
        assert_eq!(wrapped_lines("你好你", 4), 2);
        assert_eq!(wrapped_lines("", 4), 1);
        // 多行分别计算再求和。
        assert_eq!(wrapped_lines("ab\ncd", 4), 2);
    }

    #[test]
    fn short_word_is_compact() {
        let width = popup_width("word /wə:d/", "n. 话, 消息, 词");
        assert!(width >= 240.0 && width <= 320.0, "短词宽度应紧凑: {width}");
        let height = popup_height("word /wə:d/", "n. 话, 消息, 词", "", width);
        assert!(height >= 110.0 && height <= 160.0, "短词高度应紧凑: {height}");
    }

    #[test]
    fn long_text_widens_and_clamps() {
        let source = "a".repeat(120);
        let result = "译".repeat(120);
        let width = popup_width(&source, &result);
        assert!((width - 720.0).abs() < f32::EPSILON, "长文应夹到最大宽: {width}");
        let height = popup_height(&source, &result, "", width);
        assert!(height <= 620.0, "高度应夹到最大: {height}");
    }

    #[test]
    fn status_line_adds_height() {
        let width = 400.0;
        let without = popup_height("hi", "你好", "", width);
        let with_status = popup_height("hi", "你好", "正在翻译…", width);
        assert!(with_status > without, "状态行应增加高度");
    }

    #[test]
    fn phonetic_split_moves_to_headword() {
        let (phonetic, rest) = split_phonetic("/kəˈmɑːnd/ n. 命令");
        assert_eq!(phonetic, "/kəˈmɑːnd/");
        assert_eq!(rest.trim(), "n. 命令");
        // 非词典结果原样返回。
        let (phonetic2, rest2) = split_phonetic("Hello world");
        assert!(phonetic2.is_empty());
        assert_eq!(rest2, "Hello world");
    }
}

#[cfg(test)]
mod speak_target_tests {
    use super::*;

    #[test]
    fn lang_matches_ignores_case_and_region() {
        assert!(lang_matches("en", "en-US"));
        assert!(!lang_matches("en", "zh-CN"));
        // "auto" 不匹配任何具体语言。
        assert!(!lang_matches("auto", "en"));
        assert!(lang_matches("EN", "en"));
        assert!(lang_matches("zh", "zh-CN"));
    }

    #[test]
    fn pick_speak_target_reads_source_when_lang_matches() {
        // 源语言匹配 speak_lang → 朗读原文。
        assert_eq!(
            pick_speak_target("hello", "en", "你好", "zh-CN", Some("en")),
            ("hello".to_string(), "en".to_string())
        );
    }

    #[test]
    fn pick_speak_target_falls_back_to_translation() {
        // 源语言不匹配 → 朗读译文。
        assert_eq!(
            pick_speak_target("你好", "zh-CN", "hello", "en", Some("en")),
            ("hello".to_string(), "en".to_string())
        );
        // 两者都不匹配 → 仍朗读译文（回退）。
        assert_eq!(
            pick_speak_target("你好", "zh-CN", "こんにちは", "ja", Some("en")),
            ("こんにちは".to_string(), "ja".to_string())
        );
        // source_lang 为 "auto"：无法匹配，回退译文。
        assert_eq!(
            pick_speak_target("hello", "auto", "你好", "zh-CN", Some("en")),
            ("你好".to_string(), "zh-CN".to_string())
        );
        // speak_lang 未设置 → 始终朗读译文。
        assert_eq!(
            pick_speak_target("hello", "en", "你好", "zh-CN", None),
            ("你好".to_string(), "zh-CN".to_string())
        );
        // 原文为空 → 朗读译文。
        assert_eq!(
            pick_speak_target("", "en", "你好", "zh-CN", Some("en")),
            ("你好".to_string(), "zh-CN".to_string())
        );
    }
}
