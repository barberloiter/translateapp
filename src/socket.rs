use std::path::PathBuf;

/// 常驻进程的 Unix socket 路径；TUI、弹窗进程和 CLI 都通过它通信。
pub fn socket_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("translateapp.sock")
}

/// 已有常驻进程是否在监听。
pub fn is_running() -> bool {
    std::os::unix::net::UnixStream::connect(socket_path()).is_ok()
}

/// TUI 常驻模式写下的 PID 文件，用于判断专用终端窗口是否还活着。
pub fn tui_pid_path() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("translateapp-tui.pid")
}
