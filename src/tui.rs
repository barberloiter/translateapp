//! 终端翻译界面（ratatui）。
//!
//! TUI 是独立客户端：通过 Unix socket 的 JSON 协议连常驻进程，
//! 自己只负责输入、展示和设置页；快捷键、选区、OCR、TTS、划词弹窗仍在常驻进程里。

use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use anyhow::{Context, Result};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers,
};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding, Paragraph, Wrap};
use ratatui::Terminal;
use rust_i18n::t;
use serde_json::{json, Value};
use tui_textarea::{Input, TextArea};

use crate::{config, i18n, lang, socket};

fn c(rgb: config::Rgb) -> Color {
    Color::Rgb(rgb.0, rgb.1, rgb.2)
}

fn placeholder() -> String {
    t!("tui.placeholder").to_string()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Translate,
    Settings,
}

#[derive(Clone, Copy)]
enum PendingKind {
    State,
    Translate,
    Swap,
    Favorite,
    Copy,
    Speak,
    Settings,
    OpenConfig,
    InitialSelection,
}

struct IpcCall {
    id: u64,
    cmd: String,
    payload: Value,
}

struct IpcResult {
    id: u64,
    result: Result<Value, String>,
}

/// 设置页里可切换的翻译服务条目。
#[derive(Clone)]
struct ProviderInfo {
    name: String,
    enabled: bool,
}

struct App {
    view: View,
    textarea: TextArea<'static>,
    last_source: String,
    result: String,
    provider: String,
    providers: Vec<ProviderInfo>,
    active_provider: Option<String>,
    status: String,
    status_error: bool,
    busy: bool,
    favorited: bool,
    source_lang: String,
    target_lang: String,
    launch_mode: String,
    ui_language: String,
    auto_speak: bool,
    auto_selection: bool,
    auto_input_selection: bool,
    provider_vision: bool,
    theme_accent: String,
    theme_background: String,
    palette: config::Palette,
    edit_index: Option<usize>,
    edit_buffer: String,
    hotkey_summary: String,
    settings_index: usize,
    result_scroll: u16,
    pending: Vec<(u64, PendingKind)>,
    next_id: u64,
    ipc_tx: Sender<IpcCall>,
    ipc_rx: Receiver<IpcResult>,
    start_with_selection: bool,
    dirty: bool,
}

impl App {
    fn new(
        ipc_tx: Sender<IpcCall>,
        ipc_rx: Receiver<IpcResult>,
        settings: bool,
        with_selection: bool,
    ) -> Self {
        let config = config::load().unwrap_or_default();
        let palette = config::Palette::from_theme(&config.theme);

        let mut textarea = TextArea::default();
        textarea.set_placeholder_text(placeholder());
        textarea.set_style(Style::default().fg(c(palette.foreground)));
        textarea.set_cursor_line_style(Style::default());

        Self {
            view: if settings { View::Settings } else { View::Translate },
            textarea,
            last_source: String::new(),
            result: String::new(),
            provider: String::new(),
            providers: config
                .providers
                .iter()
                .map(|provider| ProviderInfo {
                    name: provider.name.clone(),
                    enabled: provider.enabled,
                })
                .collect(),
            active_provider: config::active_provider_name(&config),
            status: String::new(),
            status_error: false,
            busy: false,
            favorited: false,
            source_lang: lang::AUTO.to_string(),
            target_lang: "zh-CN".into(),
            launch_mode: "window".into(),
            ui_language: config.ui.language.clone(),
            auto_speak: false,
            auto_selection: false,
            auto_input_selection: config.behavior.auto_input_selection,
            provider_vision: config::active_provider(&config)
                .map(|provider| provider.vision)
                .unwrap_or(false),
            theme_accent: config.theme.accent.clone(),
            theme_background: config.theme.background.clone(),
            palette,
            edit_index: None,
            edit_buffer: String::new(),
            hotkey_summary: String::new(),
            settings_index: 0,
            result_scroll: 0,
            pending: Vec::new(),
            next_id: 1,
            ipc_tx,
            ipc_rx,
            start_with_selection: with_selection,
            dirty: true,
        }
    }

    fn request(&mut self, cmd: &str, payload: Value, kind: PendingKind) -> bool {
        let id = self.next_id;
        self.next_id += 1;
        match self.ipc_tx.send(IpcCall {
            id,
            cmd: cmd.to_string(),
            payload,
        }) {
            Ok(()) => {
                self.pending.push((id, kind));
                true
            }
            Err(_) => {
                self.status = t!("error.daemon_down").to_string();
                self.status_error = true;
                false
            }
        }
    }

    fn run_loop(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
        self.request("state", json!({}), PendingKind::State);
        if self.start_with_selection {
            self.request("selection_text", json!({}), PendingKind::InitialSelection);
        }

        loop {
            if self.dirty {
                terminal.draw(|frame| self.draw(frame))?;
                self.dirty = false;
            }

            if self.drain_ipc() {
                self.dirty = true;
            }

            if event::poll(Duration::from_millis(60))? {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        if self.handle_key(key) {
                            break;
                        }
                        self.dirty = true;
                    }
                    Event::Paste(text) => {
                        self.insert_text(&text);
                        self.dirty = true;
                    }
                    Event::Resize(_, _) => self.dirty = true,
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn drain_ipc(&mut self) -> bool {
        let mut received = false;
        while let Ok(message) = self.ipc_rx.try_recv() {
            received = true;
            let kind = self
                .pending
                .iter()
                .position(|(id, _)| *id == message.id)
                .map(|index| self.pending.remove(index).1);
            if let Some(kind) = kind {
                self.handle_result(kind, message.result);
            }
        }
        received
    }

    fn handle_result(&mut self, kind: PendingKind, result: Result<Value, String>) {
        match kind {
            PendingKind::State => match result {
                Ok(value) => {
                    self.provider = text_field(&value, "provider_summary");
                    self.providers = value
                        .get("providers")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|item| {
                                    let name = item.get("name").and_then(Value::as_str)?;
                                    let enabled = item
                                        .get("enabled")
                                        .and_then(Value::as_bool)
                                        .unwrap_or(true);
                                    Some(ProviderInfo {
                                        name: name.to_string(),
                                        enabled,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if let Some(name) = value.get("active_provider").and_then(Value::as_str) {
                        self.active_provider = Some(name.to_string());
                    }
                    self.source_lang = text_field(&value, "source_lang");
                    self.target_lang = text_field(&value, "target_lang");
                    self.launch_mode = text_field(&value, "launch_mode");
                    self.hotkey_summary = text_field(&value, "hotkey_summary");
                    if let Some(value) = value.get("auto_speak").and_then(Value::as_bool) {
                        self.auto_speak = value;
                    }
                    if let Some(value) = value.get("auto_selection").and_then(Value::as_bool) {
                        self.auto_selection = value;
                    }
                    if let Some(value) = value.get("auto_input_selection").and_then(Value::as_bool) {
                        self.auto_input_selection = value;
                    }
                    if let Some(value) = value.get("provider_vision").and_then(Value::as_bool) {
                        self.provider_vision = value;
                    }
                    self.apply_theme_fields(&value);
                    let daemon_status = text_field(&value, "status");
                    if let Some(error) = value.get("status_error").and_then(Value::as_bool) {
                        self.status_error = error;
                    }
                    let ui_language = text_field(&value, "ui_language_setting");
                    if !ui_language.is_empty() && i18n::is_setting(&ui_language) {
                        self.ui_language = ui_language.clone();
                        let resolved = text_field(&value, "ui_language");
                        if resolved.is_empty() {
                            i18n::init(&ui_language);
                        } else {
                            i18n::set(&resolved);
                        }
                        self.textarea.set_placeholder_text(placeholder());
                    }
                    if !daemon_status.is_empty() {
                        self.status = daemon_status;
                    } else if self.status.is_empty() {
                        self.status = t!("status.ready").to_string();
                    }
                }
                Err(err) => self.status = err,
            },

            PendingKind::Translate => {
                self.busy = false;
                match result {
                    Ok(value) => {
                        self.result = text_field(&value, "text");
                        let provider = text_field(&value, "provider");
                        let source_lang = text_field(&value, "source_lang");
                        if !source_lang.is_empty() {
                            self.source_lang = source_lang;
                        }
                        let target_lang = text_field(&value, "target_lang");
                        if !target_lang.is_empty() {
                            self.target_lang = target_lang;
                        }
                        self.favorited = value
                            .get("favorited")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        self.result_scroll = 0;
                        self.status = if provider.is_empty() {
                            t!("status.done").to_string()
                        } else {
                            t!("status.done_with", provider = provider.as_str()).to_string()
                        };
                        self.status_error = false;
                    }
                    Err(err) => {
                        self.status = err;
                        self.status_error = true;
                    }
                }
            }

            PendingKind::Swap => match result {
                Ok(value) => {
                    let source_lang = text_field(&value, "source_lang");
                    let target_lang = text_field(&value, "target_lang");
                    if !source_lang.is_empty() {
                        self.source_lang = source_lang;
                    }
                    if !target_lang.is_empty() {
                        self.target_lang = target_lang;
                    }
                    let text = self.text();
                    if text.trim().is_empty() {
                        self.status = t!("status.langs_swapped").to_string();
                        self.status_error = false;
                    } else {
                        self.submit();
                    }
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::Favorite => match result {
                Ok(value) => {
                    self.favorited = value
                        .get("favorited")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    self.status = if self.favorited {
                        t!("status.favorited").to_string()
                    } else {
                        t!("status.unfavorited").to_string()
                    };
                    self.status_error = false;
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::Copy => match result {
                Ok(_) => {
                    self.status = t!("status.copied").to_string();
                    self.status_error = false;
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::Speak => match result {
                Ok(_) => {
                    self.status = t!("status.speaking").to_string();
                    self.status_error = false;
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::Settings => match result {
                Ok(value) => {
                    let source_lang = text_field(&value, "source_lang");
                    let target_lang = text_field(&value, "target_lang");
                    if !source_lang.is_empty() {
                        self.source_lang = source_lang;
                    }
                    if !target_lang.is_empty() {
                        self.target_lang = target_lang;
                    }
                    if let Some(value) = value.get("auto_speak").and_then(Value::as_bool) {
                        self.auto_speak = value;
                    }
                    if let Some(value) = value.get("auto_selection").and_then(Value::as_bool) {
                        self.auto_selection = value;
                    }
                    if let Some(value) = value.get("auto_input_selection").and_then(Value::as_bool) {
                        self.auto_input_selection = value;
                    }
                    if let Some(value) = value.get("provider_vision").and_then(Value::as_bool) {
                        self.provider_vision = value;
                    }
                    let provider_summary = text_field(&value, "provider_summary");
                    if !provider_summary.is_empty() {
                        self.provider = provider_summary;
                    }
                    if let Some(name) = value.get("active_provider").and_then(Value::as_str) {
                        self.active_provider = Some(name.to_string());
                    }
                    self.apply_theme_fields(&value);
                    let launch_mode = text_field(&value, "launch_mode");
                    if !launch_mode.is_empty() {
                        self.launch_mode = launch_mode;
                    }
                    let ui_language = text_field(&value, "ui_language_setting");
                    if !ui_language.is_empty() && i18n::is_setting(&ui_language) {
                        self.ui_language = ui_language.clone();
                        let resolved = text_field(&value, "ui_language");
                        if resolved.is_empty() {
                            i18n::init(&ui_language);
                        } else {
                            i18n::set(&resolved);
                        }
                        self.textarea.set_placeholder_text(placeholder());
                        self.status = t!("status.ready").to_string();
                        self.status_error = false;
                        // 快捷键摘要等由常驻进程按新语言生成。
                        self.request("state", json!({}), PendingKind::State);
                    }
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::OpenConfig => match result {
                Ok(_) => {
                    self.status = t!("status.config_opened").to_string();
                    self.status_error = false;
                }
                Err(err) => {
                    self.status = err;
                    self.status_error = true;
                }
            },

            PendingKind::InitialSelection => {
                if let Ok(value) = result {
                    let text = text_field(&value, "text");
                    if !text.trim().is_empty() {
                        self.set_text(&text);
                        self.submit();
                    }
                }
            }
        }
    }

    fn text(&self) -> String {
        self.textarea.lines().join("\n")
    }

    fn set_text(&mut self, text: &str) {
        let mut textarea = TextArea::default();
        textarea.set_placeholder_text(placeholder());
        textarea.set_style(Style::default().fg(c(self.palette.foreground)));
        textarea.set_cursor_line_style(Style::default());
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                textarea.insert_newline();
            }
            textarea.insert_str(line);
        }
        self.textarea = textarea;
    }

    fn insert_text(&mut self, text: &str) {
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                self.textarea.insert_newline();
            }
            self.textarea.insert_str(line);
        }
    }

    /// Ctrl+F：清空当前要翻译的内容。
    fn clear_input(&mut self) {
        self.set_text("");
        self.status = t!("status.input_cleared").to_string();
        self.status_error = false;
    }

    /// 从 IPC 响应里同步主题色；只有格式合法时才覆盖本地值。
    fn apply_theme_fields(&mut self, value: &Value) {
        if let Some(accent) = config::normalize_hex_color(&text_field(value, "theme_accent")) {
            self.theme_accent = accent;
        }
        if let Some(background) =
            config::normalize_hex_color(&text_field(value, "theme_background"))
        {
            self.theme_background = background;
        }
        self.update_palette();
    }

    fn update_palette(&mut self) {
        let theme = config::Theme {
            accent: self.theme_accent.clone(),
            background: self.theme_background.clone(),
        };
        self.palette = config::Palette::from_theme(&theme);
        self.textarea
            .set_style(Style::default().fg(c(self.palette.foreground)));
    }

    fn begin_theme_edit(&mut self, index: usize) {
        self.edit_index = Some(index);
        self.edit_buffer.clear();
    }

    fn commit_theme_edit(&mut self) {
        let Some(index) = self.edit_index.take() else {
            return;
        };
        let raw = self.edit_buffer.trim().to_string();
        self.edit_buffer.clear();
        if raw.is_empty() {
            return;
        }
        let Some(color) = config::normalize_hex_color(&raw) else {
            self.status = t!("status.theme_invalid").to_string();
            self.status_error = true;
            return;
        };
        let payload = if index == 9 {
            self.theme_accent = color.clone();
            json!({ "accent": color })
        } else {
            self.theme_background = color.clone();
            json!({ "background": color })
        };
        self.update_palette();
        self.status = t!("status.theme_saved").to_string();
        self.status_error = false;
        self.request("set_theme", payload, PendingKind::Settings);
    }

    fn submit(&mut self) {
        if self.busy {
            return;
        }
        let text = self.text();
        if text.trim().is_empty() {
            self.status = t!("status.input_empty").to_string();
            self.status_error = true;
            return;
        }
        self.busy = true;
        self.result.clear();
        self.result_scroll = 0;
        self.status = t!("status.translating").to_string();
        self.status_error = false;
        self.last_source = text.clone();
        if !self.request(
            "translate",
            json!({
                "text": text,
                "source_lang": self.source_lang,
                "target_lang": self.target_lang,
            }),
            PendingKind::Translate,
        ) {
            self.busy = false;
        }
    }

    fn swap(&mut self) {
        let text = self.text();
        self.request(
            "swap_langs",
            json!({ "source_text": text }),
            PendingKind::Swap,
        );
    }

    fn copy_result(&mut self) {
        if self.result.is_empty() {
            self.status = t!("status.no_result_copy").to_string();
            self.status_error = true;
            return;
        }
        let text = self.result.clone();
        self.request("copy", json!({ "text": text }), PendingKind::Copy);
    }

    fn speak_result(&mut self) {
        if self.result.is_empty() {
            self.status = t!("status.no_result_speak").to_string();
            self.status_error = true;
            return;
        }
        let text = self.result.clone();
        let lang = self.target_lang.clone();
        self.request(
            "speak",
            json!({ "text": text, "lang": lang }),
            PendingKind::Speak,
        );
        self.status = t!("status.speaking").to_string();
        self.status_error = false;
    }

    fn favorite_result(&mut self) {
        if self.result.is_empty() {
            self.status = t!("status.no_result_favorite").to_string();
            self.status_error = true;
            return;
        }
        let source = if self.last_source.is_empty() {
            self.text()
        } else {
            self.last_source.clone()
        };
        let target = self.result.clone();
        let source_lang = self.source_lang.clone();
        let target_lang = self.target_lang.clone();
        self.request(
            "favorite",
            json!({
                "source": source,
                "target": target,
                "source_lang": source_lang,
                "target_lang": target_lang,
            }),
            PendingKind::Favorite,
        );
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('c')) {
            return true;
        }

        if key.code == KeyCode::F(2) {
            self.view = if self.view == View::Settings {
                View::Translate
            } else {
                View::Settings
            };
            return false;
        }

        if self.view == View::Settings {
            self.handle_settings_key(key);
            return false;
        }

        if ctrl {
            match key.code {
                KeyCode::Char('s') => self.swap(),
                KeyCode::Char('r') => self.speak_result(),
                KeyCode::Char('y') => self.copy_result(),
                KeyCode::Char('d') => self.favorite_result(),
                KeyCode::Char('f') => self.clear_input(),
                KeyCode::Char('j') => self.textarea.insert_newline(),
                _ => {}
            }
            return false;
        }

        match key.code {
            KeyCode::Enter
                if key.modifiers.contains(KeyModifiers::SHIFT)
                    || key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.textarea.insert_newline();
            }
            KeyCode::Enter => self.submit(),
            KeyCode::PageUp => {
                self.result_scroll = self.result_scroll.saturating_sub(5);
            }
            KeyCode::PageDown => {
                self.result_scroll = self.result_scroll.saturating_add(5);
            }
            // 翻译界面下 Esc 直接退出；设置页的 Esc 仍由 handle_settings_key 处理（返回）。
            KeyCode::Esc => return true,
            _ => {
                self.textarea.input(Input::from(key));
            }
        }
        false
    }

    fn handle_settings_key(&mut self, key: KeyEvent) {
        if self.edit_index.is_some() {
            match key.code {
                KeyCode::Esc => {
                    self.edit_index = None;
                    self.edit_buffer.clear();
                }
                KeyCode::Enter => self.commit_theme_edit(),
                KeyCode::Backspace => {
                    self.edit_buffer.pop();
                }
                KeyCode::Char(ch)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && (ch.is_ascii_hexdigit() || ch == '#') =>
                {
                    if self.edit_buffer.len() < 7 {
                        self.edit_buffer.push(ch);
                    }
                }
                _ => {}
            }
            return;
        }

        let items = self.settings_len();
        match key.code {
            KeyCode::Esc => self.view = View::Translate,
            KeyCode::Up | KeyCode::Char('k') => {
                self.settings_index = (self.settings_index + items - 1) % items;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.settings_index = (self.settings_index + 1) % items;
            }
            KeyCode::Left => self.adjust_setting(-1),
            KeyCode::Right => self.adjust_setting(1),
            KeyCode::Enter | KeyCode::Char(' ') => self.activate_setting(),
            KeyCode::Char('r') => {
                self.request("state", json!({}), PendingKind::State);
            }
            _ => {}
        }
    }

    fn settings_len(&self) -> usize {
        13
    }

    fn adjust_setting(&mut self, dir: i32) {
        match self.settings_index {
            0 => self.toggle_launch_mode(),
            1 => self.cycle_ui_language(dir),
            2 => self.toggle_auto_input_selection(),
            3 => self.toggle_auto_selection(),
            4 => self.toggle_auto_speak(),
            5 => self.cycle_language(true, dir),
            6 => self.cycle_language(false, dir),
            7 => self.cycle_provider(dir),
            8 => self.toggle_provider_vision(),
            _ => {}
        }
    }

    fn activate_setting(&mut self) {
        match self.settings_index {
            0 => self.toggle_launch_mode(),
            1 => self.cycle_ui_language(1),
            2 => self.toggle_auto_input_selection(),
            3 => self.toggle_auto_selection(),
            4 => self.toggle_auto_speak(),
            5 => self.cycle_language(true, 1),
            6 => self.cycle_language(false, 1),
            7 => self.cycle_provider(1),
            8 => self.toggle_provider_vision(),
            9 | 10 => self.begin_theme_edit(self.settings_index),
            11 => {
                self.request("open_config", json!({}), PendingKind::OpenConfig);
            }
            12 => {
                self.view = View::Translate;
                // 用户可能刚改过配置文件，回到主界面时刷新一次翻译服务摘要。
                self.request("state", json!({}), PendingKind::State);
            }
            _ => {}
        }
    }

    fn toggle_auto_input_selection(&mut self) {
        self.auto_input_selection = !self.auto_input_selection;
        let value = self.auto_input_selection;
        self.request(
            "set_behavior",
            json!({ "auto_input_selection": value }),
            PendingKind::Settings,
        );
    }

    fn toggle_auto_selection(&mut self) {
        self.auto_selection = !self.auto_selection;
        let value = self.auto_selection;
        self.request(
            "set_behavior",
            json!({ "auto_selection": value }),
            PendingKind::Settings,
        );
    }

    fn toggle_auto_speak(&mut self) {
        self.auto_speak = !self.auto_speak;
        let value = self.auto_speak;
        self.request(
            "set_behavior",
            json!({ "auto_speak": value }),
            PendingKind::Settings,
        );
    }

    fn toggle_provider_vision(&mut self) {
        self.provider_vision = !self.provider_vision;
        let value = self.provider_vision;
        self.request(
            "set_provider_vision",
            json!({ "enabled": value }),
            PendingKind::Settings,
        );
    }

    /// 在配置文件的翻译服务列表里循环切换当前使用的服务。
    fn cycle_provider(&mut self, dir: i32) {
        if self.providers.is_empty() {
            return;
        }
        let len = self.providers.len() as i32;
        let current = self
            .active_provider
            .as_deref()
            .and_then(|name| self.providers.iter().position(|p| p.name == name));
        let next = match current {
            Some(index) => (index as i32 + dir).rem_euclid(len) as usize,
            None if dir >= 0 => 0,
            None => (len - 1) as usize,
        };
        let name = self.providers[next].name.clone();
        self.active_provider = Some(name.clone());
        self.request(
            "set_provider",
            json!({ "name": name }),
            PendingKind::Settings,
        );
    }

    fn toggle_launch_mode(&mut self) {
        let mode = if self.launch_mode == "resident" {
            "window"
        } else {
            "resident"
        };
        self.launch_mode = mode.to_string();
        self.request(
            "set_launch_mode",
            json!({ "mode": mode }),
            PendingKind::Settings,
        );
    }

    fn cycle_language(&mut self, source: bool, dir: i32) {
        if source {
            let value = lang::cycle_source(&self.source_lang, dir).to_string();
            self.source_lang = value.clone();
            self.request(
                "set_langs",
                json!({ "source_lang": value }),
                PendingKind::Settings,
            );
        } else {
            let value = lang::cycle_target(&self.target_lang, dir).to_string();
            self.target_lang = value.clone();
            self.request(
                "set_langs",
                json!({ "target_lang": value }),
                PendingKind::Settings,
            );
        }
    }

    fn cycle_ui_language(&mut self, dir: i32) {
        let next = i18n::cycle(&self.ui_language, dir).to_string();
        self.ui_language = next.clone();
        // 先本地生效，界面立即重绘；随后由常驻进程持久化并同步弹窗。
        i18n::init(&next);
        self.textarea.set_placeholder_text(placeholder());
        self.status = t!("status.ready").to_string();
        self.status_error = false;
        self.dirty = true;
        self.request(
            "set_ui_language",
            json!({ "language": next }),
            PendingKind::Settings,
        );
    }

    fn draw(&mut self, frame: &mut ratatui::Frame) {
        let area = frame.area();
        // 先铺满主题背景；后续文本只设置前景色，会保留这里的背景。
        frame.render_widget(
            Block::default().style(Style::default().bg(c(self.palette.background))),
            area,
        );
        let chunks = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(area);

        self.draw_header(frame, chunks[0]);
        self.draw_language_bar(frame, chunks[1]);

        if self.view == View::Settings {
            self.draw_settings(frame, chunks[2]);
        } else {
            self.draw_translate(frame, chunks[2]);
        }

        self.draw_footer(frame, chunks[3]);
    }

    fn draw_header(&self, frame: &mut ratatui::Frame, area: Rect) {
        let columns = Layout::horizontal([Constraint::Min(10), Constraint::Length(34)]).split(area);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    " TranslateApp ",
                    Style::default()
                        .fg(c(self.palette.accent))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if self.view == View::Settings {
                        format!("· {}", t!("tui.mode.settings"))
                    } else {
                        format!("· {}", t!("tui.mode.translate"))
                    },
                    Style::default().fg(c(self.palette.muted)),
                ),
            ])),
            columns[0],
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("{} ", self.provider),
                Style::default().fg(c(self.palette.muted)),
            )))
            .alignment(ratatui::layout::Alignment::Right),
            columns[1],
        );
    }

    fn draw_language_bar(&self, frame: &mut ratatui::Frame, area: Rect) {
        let columns =
            Layout::horizontal([Constraint::Min(20), Constraint::Length(26)]).split(area);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {} ", lang::label(&self.source_lang)),
                    Style::default().fg(c(self.palette.foreground)),
                ),
                Span::styled("⇄  ", Style::default().fg(c(self.palette.accent))),
                Span::styled(
                    lang::label(&self.target_lang),
                    Style::default().fg(c(self.palette.foreground)),
                ),
            ])),
            columns[0],
        );
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("{} ", t!("tui.swap_hint")),
                Style::default().fg(c(self.palette.muted)),
            )))
            .alignment(ratatui::layout::Alignment::Right),
            columns[1],
        );
    }

    fn draw_translate(&mut self, frame: &mut ratatui::Frame, area: Rect) {
        // 输入与译文上下排列：长文本在窄终端里也能保持可读宽度。
        let chunks =
            Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)]).split(area);

        let input_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(c(self.palette.border)))
            .padding(Padding::horizontal(1))
            .title(Span::styled(
                format!(" {} ", t!("tui.source")),
                Style::default().fg(c(self.palette.accent)),
            ));
        self.textarea
            .set_style(Style::default().fg(c(self.palette.foreground)));
        self.textarea.set_block(input_block);
        frame.render_widget(&self.textarea, chunks[0]);

        let title = if self.busy {
            format!(" {} ", t!("tui.result_busy"))
        } else {
            format!(" {} ", t!("tui.result"))
        };
        let result_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(c(self.palette.border)))
            .padding(Padding::horizontal(1))
            .title(Span::styled(
                title,
                Style::default().fg(c(self.palette.accent)),
            ));

        let result_text = if self.busy {
            t!("tui.translating").to_string()
        } else if self.result.is_empty() {
            t!("tui.result_placeholder").to_string()
        } else {
            self.result.clone()
        };
        let style = if !self.busy && self.result.is_empty() {
            Style::default().fg(c(self.palette.muted))
        } else {
            Style::default().fg(c(self.palette.foreground))
        };
        let paragraph = Paragraph::new(result_text)
            .block(result_block)
            .style(style)
            .wrap(Wrap { trim: false })
            .scroll((self.result_scroll, 0));
        frame.render_widget(paragraph, chunks[1]);
    }

    fn draw_settings(&self, frame: &mut ratatui::Frame, area: Rect) {
        let chunks =
            Layout::vertical([Constraint::Min(9), Constraint::Length(4)]).split(area);

        let items = [
            (
                t!("settings.launch_mode").to_string(),
                if self.launch_mode == "resident" {
                    t!("settings.launch_resident")
                } else {
                    t!("settings.launch_window")
                }
                .to_string(),
            ),
            (t!("ui.language").to_string(), i18n::label(&self.ui_language)),
            (
                t!("settings.auto_input").to_string(),
                on_off(self.auto_input_selection),
            ),
            (
                t!("settings.auto_selection").to_string(),
                on_off(self.auto_selection),
            ),
            (
                t!("settings.auto_speak").to_string(),
                on_off(self.auto_speak),
            ),
            (
                t!("settings.source_lang").to_string(),
                lang::label(&self.source_lang),
            ),
            (
                t!("settings.target_lang").to_string(),
                lang::label(&self.target_lang),
            ),
            (t!("settings.provider").to_string(), self.provider.clone()),
            (
                t!("settings.provider_vision").to_string(),
                on_off(self.provider_vision),
            ),
            (
                t!("settings.theme_accent").to_string(),
                self.theme_accent.clone(),
            ),
            (
                t!("settings.theme_background").to_string(),
                self.theme_background.clone(),
            ),
            (
                t!("settings.open_config").to_string(),
                t!("common.enter").to_string(),
            ),
            (
                t!("settings.back").to_string(),
                "F2 / Esc".to_string(),
            ),
        ];

        let mut lines: Vec<Line> = Vec::new();
        for (index, (label, value)) in items.iter().enumerate() {
            let selected = index == self.settings_index;
            let marker = if selected { "› " } else { "  " };
            let label_style = if selected {
                Style::default()
                    .fg(c(self.palette.accent))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(c(self.palette.foreground))
            };
            let value_style = if selected {
                Style::default()
                    .fg(c(self.palette.foreground))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(c(self.palette.muted))
            };
            lines.push(Line::from(vec![
                Span::styled(format!("{marker}{label}"), label_style),
                Span::raw("    "),
                Span::styled(value.clone(), value_style),
            ]));
            if index == 6 {
                lines.push(Line::from(""));
            }
        }

        let list_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(c(self.palette.border)))
            .padding(Padding::horizontal(1))
            .title(Span::styled(
                format!(" {} ", t!("tui.settings_title")),
                Style::default().fg(c(self.palette.accent)),
            ));
        frame.render_widget(Paragraph::new(lines).block(list_block), chunks[0]);

        let hotkey_text = if self.hotkey_summary.is_empty() {
            t!("tui.hotkeys_unavailable").to_string()
        } else {
            self.hotkey_summary.clone()
        };
        let hotkey_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(c(self.palette.border)))
            .padding(Padding::horizontal(1))
            .title(Span::styled(
                format!(" {} ", t!("tui.hotkeys_title")),
                Style::default().fg(c(self.palette.muted)),
            ));
        frame.render_widget(
            Paragraph::new(hotkey_text)
                .block(hotkey_block)
                .style(Style::default().fg(c(self.palette.muted)))
                .wrap(Wrap { trim: true }),
            chunks[1],
        );
    }

    fn draw_footer(&self, frame: &mut ratatui::Frame, area: Rect) {
        let status_style = if self.busy {
            Style::default().fg(c(self.palette.accent))
        } else if self.status_error {
            Style::default().fg(Color::Rgb(255, 154, 154))
        } else {
            Style::default().fg(c(self.palette.muted))
        };
        if let Some(index) = self.edit_index {
            let label = if index == 9 {
                t!("settings.theme_accent")
            } else {
                t!("settings.theme_background")
            };
            let text = vec![
                Line::from(Span::styled(
                    format!(" {label}: {}_", self.edit_buffer),
                    Style::default().fg(c(self.palette.accent)),
                )),
                Line::from(Span::styled(
                    format!(" {}", t!("tui.help.theme_edit")),
                    Style::default().fg(c(self.palette.muted)),
                )),
            ];
            frame.render_widget(Paragraph::new(text), area);
            return;
        }

        let help = if self.view == View::Settings {
            t!("tui.help.settings").to_string()
        } else {
            t!("tui.help.translate").to_string()
        };
        let text = vec![
            Line::from(Span::styled(format!(" {}", self.status), status_style)),
            Line::from(Span::styled(
                format!(" {help}"),
                Style::default().fg(c(self.palette.muted)),
            )),
        ];
        frame.render_widget(Paragraph::new(text), area);
    }
}

fn on_off(value: bool) -> String {
    if value {
        t!("common.on").to_string()
    } else {
        t!("common.off").to_string()
    }
}

fn text_field(value: &Value, name: &str) -> String {
    value
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// 确保常驻进程存在；TUI 被直接运行时也能自动拉起后台。
fn daemon_binary() -> Result<std::path::PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let sibling = exe.with_file_name("translateapp");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    Ok(std::path::PathBuf::from("translateapp"))
}

fn ensure_daemon() -> Result<()> {
    if socket::is_running() {
        return Ok(());
    }
    println!("{}", t!("status.backend_starting"));
    let exe = daemon_binary()?;

    // setsid 让常驻进程脱离当前终端会话：关闭这个终端不会把后台一起带走。
    let with_setsid = Command::new("setsid")
        .arg(&exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if with_setsid.is_err() {
        let _ = Command::new(&exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    for _ in 0..40 {
        if socket::is_running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let socket = socket::socket_path().display().to_string();
    anyhow::bail!(
        "{}",
        t!("error.backend_start_failed", socket = socket.as_str())
    )
}

fn spawn_ipc() -> (Sender<IpcCall>, Receiver<IpcResult>) {
    let (call_tx, call_rx) = mpsc::channel::<IpcCall>();
    let (result_tx, result_rx) = mpsc::channel::<IpcResult>();

    let _ = std::thread::Builder::new()
        .name("tui-ipc".into())
        .spawn(move || {
            use std::io::{BufRead, BufReader};
            use std::os::unix::net::UnixStream;

            let mut stream: Option<UnixStream> = None;
            let mut reader: Option<BufReader<UnixStream>> = None;

            for call in call_rx {
                if stream.is_none() {
                    match UnixStream::connect(socket::socket_path()) {
                        Ok(connected) => {
                            let _ =
                                connected.set_read_timeout(Some(Duration::from_secs(90)));
                            let _ =
                                connected.set_write_timeout(Some(Duration::from_secs(10)));
                            match connected.try_clone() {
                                Ok(cloned) => {
                                    reader = Some(BufReader::new(cloned));
                                    stream = Some(connected);
                                }
                                Err(err) => {
                                    let error = err.to_string();
                                    let message = t!(
                                        "error.connect_failed",
                                        error = error.as_str()
                                    )
                                    .to_string();
                                    let _ = result_tx.send(IpcResult {
                                        id: call.id,
                                        result: Err(message),
                                    });
                                    continue;
                                }
                            }
                        }
                        Err(err) => {
                            let error = err.to_string();
                            let message =
                                t!("error.connect_failed", error = error.as_str()).to_string();
                            let _ = result_tx.send(IpcResult {
                                id: call.id,
                                result: Err(message),
                            });
                            continue;
                        }
                    }
                }

                let request = json!({
                    "id": call.id,
                    "cmd": call.cmd,
                    "payload": call.payload,
                });
                let written = stream.as_mut().map(|socket| {
                    let mut bytes = request.to_string();
                    bytes.push('\n');
                    socket
                        .write_all(bytes.as_bytes())
                        .and_then(|_| socket.flush())
                });

                if !matches!(written, Some(Ok(()))) {
                    stream = None;
                    reader = None;
                    let _ = result_tx.send(IpcResult {
                        id: call.id,
                        result: Err(t!("error.daemon_down").to_string()),
                    });
                    continue;
                }

                let mut line = String::new();
                let read = reader.as_mut().map(|reader| reader.read_line(&mut line));
                match read {
                    Some(Ok(count)) if count > 0 => match serde_json::from_str::<Value>(line.trim())
                    {
                        Ok(value) => {
                            let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let result = if ok {
                                Ok(value.get("data").cloned().unwrap_or(Value::Null))
                            } else {
                                Err(value
                                    .get("error")
                                    .and_then(Value::as_str)
                                    .map(str::to_string)
                                    .unwrap_or_else(|| t!("error.unknown").to_string()))
                            };
                            let _ = result_tx.send(IpcResult { id: call.id, result });
                        }
                        Err(err) => {
                            let error = err.to_string();
                            let message = t!(
                                "error.response_parse_failed",
                                error = error.as_str()
                            )
                            .to_string();
                            let _ = result_tx.send(IpcResult {
                                id: call.id,
                                result: Err(message),
                            });
                        }
                    },
                    _ => {
                        stream = None;
                        reader = None;
                        let _ = result_tx.send(IpcResult {
                            id: call.id,
                            result: Err(t!("error.no_response").to_string()),
                        });
                    }
                }
            }
        });

    (call_tx, result_rx)
}

fn mark_resident() {
    if std::env::var_os("TRANSLATEAPP_TUI_RESIDENT").is_some() {
        let _ = std::fs::write(
            socket::tui_pid_path(),
            std::process::id().to_string(),
        );
    }
}

fn unmark_resident() {
    if std::env::var_os("TRANSLATEAPP_TUI_RESIDENT").is_none() {
        return;
    }
    let path = socket::tui_pid_path();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if text.trim() == std::process::id().to_string() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    // OSC 0：让终端把窗口标题显示为 TranslateApp TUI；
    // 由常驻进程拉起时还会通过终端参数设置标题，双保险。
    let _ = stdout.write_all(b"\x1b]0;TranslateApp TUI\x07");
    let _ = stdout.flush();

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;
    Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableBracketedPaste
    )?;
    terminal.show_cursor()?;
    Ok(())
}

pub fn run(settings: bool, with_selection: bool) -> Result<()> {
    ensure_daemon()?;
    let (tx, rx) = spawn_ipc();
    let mut app = App::new(tx, rx, settings, with_selection);

    let mut terminal = setup_terminal()?;
    mark_resident();
    let result = app.run_loop(&mut terminal);
    let restored = restore_terminal(&mut terminal);
    unmark_resident();

    result.and(restored)
}
