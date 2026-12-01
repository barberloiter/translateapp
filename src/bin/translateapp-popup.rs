//! 划词弹窗专用可执行文件。
//!
//! 与常驻进程分开编译，这样常驻进程不会链接 Slint / OpenGL，
//! 后台待机内存和二进制体积都更小。

slint::include_modules!();

#[path = "../popup.rs"]
mod popup;
#[path = "../socket.rs"]
mod socket;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(log_level())
        .init();

    popup::run()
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
