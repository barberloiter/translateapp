rust_i18n::i18n!("locales", fallback = "en");

mod action;
mod config;
mod dictionary;
mod engine;
mod favorites;
mod hotkeys;
mod i18n;
mod ipc;
mod kwin;
mod lang;
mod ocr;
mod popup_host;
mod screenshot;
mod selection;
mod selection_watch;
mod socket;
mod terminal;
mod translate;
mod tts;

use std::sync::Arc;

use anyhow::Result;
use rust_i18n::t;
use tokio::sync::mpsc::unbounded_channel;

use action::Action;
use ipc::Job;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(log_level())
        .init();

    let config = config::load().unwrap_or_default();
    i18n::init(&config.ui.language);

    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print_help();
        return Ok(());
    }
    if args.iter().any(|arg| arg == "-V" || arg == "--version") {
        println!("translateapp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    // TUI 是独立的可执行文件：连常驻进程的 socket，不占用 Slint，也不进常驻进程。
    if args.first().map(String::as_str) == Some("tui") {
        use std::os::unix::process::CommandExt;

        let exe = std::env::current_exe()
            .ok()
            .map(|exe| exe.with_file_name("translateapp-tui"))
            .filter(|candidate| candidate.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from("translateapp-tui"));
        // exec 直接替换当前进程，避免多留一个 translateapp 进程占用内存。
        let err = std::process::Command::new(&exe)
            .args(&args[1..])
            .exec();
        return Err(anyhow::anyhow!("启动 TUI 失败（{}）: {err}", exe.display()));
    }

    let initial = args.first().and_then(|arg| Action::from_cli(arg));

    // 已有实例在运行：把命令发过去后直接退出（单实例）。
    if let Some(command) = args.first() {
        if initial.is_some() && ipc::try_send(command) {
            println!("{}", t!("cli.sent", command = command.as_str()));
            return Ok(());
        }
        if initial.is_none() {
            print_help();
            anyhow::bail!(
                "{}",
                t!("cli.unknown_command", command = command.as_str())
            );
        }
    }

    if ipc::is_running() {
        println!("{}", t!("cli.already_running"));
        return Ok(());
    }

    // KDE 的 GlobalShortcuts portal 用进程所在的 systemd app scope 识别应用。
    // 从终端/IDE 直接启动时 app_id 会变成终端或 IDE，导致 KDE 中改过的快捷键失效。
    // 这里用 app-translateapp@... 的 transient unit 重新启动自己，显式固定 app_id。
    ensure_kde_app_id()?;

    tracing::info!(path = %config::config_path().display(), "配置文件");

    // 常驻进程只做后端：不初始化 Slint，划词弹窗按需由子进程渲染。
    let (tx, rx) = unbounded_channel::<Job>();
    let shared = Arc::new(engine::Shared::new(&config));
    let popup_host = Arc::new(popup_host::Host::new());

    if let Some(action) = initial {
        let _ = tx.send(Job::Action(action));
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    runtime.block_on(engine::run(rx, popup_host, tx, shared));
    Ok(())
}

fn log_level() -> tracing::Level {
    match std::env::var("RUST_LOG")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "trace" => tracing::Level::TRACE,
        "debug" => tracing::Level::DEBUG,
        "warn" => tracing::Level::WARN,
        "error" => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    }
}

fn ensure_kde_app_id() -> Result<()> {
    if std::env::var_os("TRANSLATEAPP_APPID_REEXEC").is_some() {
        return Ok(());
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("XDG_SESSION_DESKTOP"))
        .unwrap_or_default()
        .to_ascii_lowercase();
    // 某些 IDE/终端不会设置 XDG_CURRENT_DESKTOP，但会保留 KDE 会话变量。
    let kde_session = std::env::var("KDE_FULL_SESSION").is_ok()
        || std::env::var_os("KDE_SESSION_VERSION").is_some();
    if !desktop.contains("kde") && !kde_session {
        return Ok(());
    }

    // KDE 的 portal 按进程所在的 systemd app scope 识别应用。
    // 已经在 app-translateapp@... 下时不要重复启动。
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    if cgroup.contains("app-translateapp@") {
        return Ok(());
    }

    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            tracing::warn!(%err, "无法获取当前可执行文件，跳过 app_id 固定");
            return Ok(());
        }
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    // 实例名只能是字母数字；带连字符会让 KDE 把 app_id 解析成 translateapp@xxx。
    let unit = format!("app-translateapp@{:x}{:x}.service", std::process::id(), nonce);

    let mut command = std::process::Command::new("systemd-run");
    command
        .args([
            "--user",
            "--quiet",
            "--collect",
            "--unit",
            unit.as_str(),
            "--description",
            "TranslateApp",
            "--setenv",
            "TRANSLATEAPP_APPID_REEXEC=1",
            "--",
        ])
        .arg(&exe)
        .args(std::env::args().skip(1));

    match command.status() {
        Ok(status) if status.success() => {
            tracing::info!(unit = unit.as_str(), "已通过 systemd 固定 portal app_id=translateapp");
            std::process::exit(0);
        }
        Ok(status) => {
            tracing::warn!(%status, "systemd-run 启动失败，继续使用当前 app_id");
        }
        Err(err) => {
            tracing::warn!(%err, "systemd-run 不可用，继续使用当前 app_id");
        }
    }
    Ok(())
}

fn print_help() {    let path = config::config_path().display().to_string();
    println!("translateapp {}\n", env!("CARGO_PKG_VERSION"));
    println!("{}", t!("cli.usage"));
    println!("  translateapp                  {}", t!("cli.daemon"));
    println!("  translateapp tui [--settings] {}", t!("cli.tui"));
    println!("  translateapp input            {}", t!("cli.input"));
    println!("  translateapp selection        {}", t!("cli.selection"));
    println!("  translateapp ocr              {}", t!("cli.ocr"));
    println!("  translateapp speak            {}", t!("cli.speak"));
    println!("  translateapp settings         {}", t!("cli.settings"));
    println!(
        "  translateapp translate:<text> {}",
        t!("cli.translate")
    );
    println!("  translateapp quit             {}", t!("cli.quit"));
    println!();
    println!("{}", t!("cli.hotkeys_header"));
    println!("{}", t!("cli.hotkeys_body"));
    println!();
    println!("{}", t!("cli.tui_keys_header"));
    println!("{}", t!("cli.tui_keys_body"));
    println!();
    println!("{}", t!("cli.config_path", path = path.as_str()));
}
