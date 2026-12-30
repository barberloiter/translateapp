//! TUI 翻译界面专用可执行文件。
//!
//! 与常驻进程分开编译：不链接网络、快捷键、Slint 等后端代码，
//! 主界面运行时只占一个终端客户端应有的内存。

rust_i18n::i18n!("locales", fallback = "en");

#[path = "../config.rs"]
mod config;
#[path = "../i18n.rs"]
mod i18n;
#[path = "../niri_window.rs"]
mod niri_window;
#[path = "../lang.rs"]
mod lang;
#[path = "../socket.rs"]
mod socket;
#[path = "../tui.rs"]
mod tui;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let settings = args.iter().any(|arg| arg == "--settings");
    let with_selection = args.iter().any(|arg| arg == "--with-selection");
    tui::run(settings, with_selection)
}
