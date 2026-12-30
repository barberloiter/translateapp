//! 探测系统默认终端，并按设置以两种方式拉起 TUI：
//! - window：每次快捷键都新开一个终端窗口；
//! - resident：只开一个专用窗口，之后快捷键只把它提到最前。
//!
//! 不写死具体终端：优先 `$TERMINAL`，其次系统默认的 `x-terminal-emulator`
//! （Debian/Ubuntu 的 update-alternatives，如 kitty），再其次 `xdg-terminal-exec`，
//! 最后按常见终端回退。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchMode {
    Window,
    Resident,
}

#[derive(Debug, Clone, Copy)]
enum Family {
    Konsole,
    Gnome,
    Xfce,
    Wezterm,
    XdgExec,
    Generic,
}

#[derive(Debug, Clone, Copy)]
enum TitleStyle {
    KonsoleProfile,
    LongFlag,
    ShortT,
    None,
}

const TUI_TITLE: &str = "TranslateApp TUI";

struct Terminal {
    program: String,
    prefix: Vec<String>,
    family: Family,
}

fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// 跟着符号链接一路解析到真实可执行文件；`x-terminal-emulator` 就是指向
/// 系统默认终端的链接，解析后才能按真实程序的参数风格启动。
fn resolve_executable(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    for _ in 0..10 {
        let Ok(target) = std::fs::read_link(&current) else {
            break;
        };
        current = if target.is_absolute() {
            target
        } else {
            current
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(target)
        };
    }
    current
}

fn classify(program: &str) -> Family {
    match Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
    {
        "konsole" => Family::Konsole,
        "gnome-terminal" | "kgx" => Family::Gnome,
        "xfce4-terminal" => Family::Xfce,
        "wezterm" => Family::Wezterm,
        "xdg-terminal-exec" => Family::XdgExec,
        _ => Family::Generic,
    }
}

fn title_style(program: &str) -> TitleStyle {
    match Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program)
    {
        "konsole" => TitleStyle::KonsoleProfile,
        "gnome-terminal" | "kgx" | "xfce4-terminal" | "kitty" | "foot" | "alacritty" => {
            TitleStyle::LongFlag
        }
        "xterm" => TitleStyle::ShortT,
        _ => TitleStyle::None,
    }
}

fn detect() -> Option<Terminal> {
    if let Ok(value) = std::env::var("TERMINAL") {
        let mut parts = value.split_whitespace();
        if let Some(program) = parts.next() {
            if which(program).is_some() {
                return Some(Terminal {
                    program: program.to_string(),
                    prefix: parts.map(str::to_string).collect(),
                    family: classify(program),
                });
            }
        }
    }

    // 系统默认终端（update-alternatives 管理，本机如 kitty）。
    if let Some(link) = which("x-terminal-emulator") {
        let real = resolve_executable(&link);
        if let Some(name) = real.file_name().and_then(|value| value.to_str()) {
            return Some(Terminal {
                program: real.to_string_lossy().into_owned(),
                prefix: Vec::new(),
                family: classify(name),
            });
        }
    }

    if which("xdg-terminal-exec").is_some() {
        return Some(Terminal {
            program: "xdg-terminal-exec".into(),
            prefix: Vec::new(),
            family: Family::XdgExec,
        });
    }

    const CANDIDATES: &[&str] = &[
        "konsole",
        "kgx",
        "gnome-terminal",
        "xfce4-terminal",
        "kitty",
        "foot",
        "alacritty",
        "wezterm",
        "xterm",
    ];
    for candidate in CANDIDATES {
        if which(candidate).is_some() {
            return Some(Terminal {
                program: (*candidate).to_string(),
                prefix: Vec::new(),
                family: classify(candidate),
            });
        }
    }
    None
}

/// kitty 专属：`-o font_size=N` 只对本次新开的窗口生效，其他终端窗口完全
/// 不受影响（天然满足“不影响正常终端”）。严格校验：kitty 收到非法
/// font_size（如 0、负数、非数字）会拒绝启动，用户看到的就是终端闪退，
/// 所以非正有限数值一律当作未配置。其他终端语法差异大，暂不支持。
fn kitty_font_arg(program: &str, font_size: Option<f64>) -> Option<String> {
    let name = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())?;
    if name != "kitty" {
        return None;
    }
    let size = font_size?;
    if !size.is_finite() || size <= 0.0 {
        return None;
    }
    // kitty 支持小数（11.5）；Display 对整数值输出 "13" 而非 "13.0"。
    Some(format!("{size}"))
}

impl Terminal {
    fn build(&self, app: &Path, args: &[String], font_size: Option<f64>) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.prefix);
        if let Some(size) = kitty_font_arg(&self.program, font_size) {
            command.arg("-o").arg(format!("font_size={size}"));
        }
        match title_style(&self.program) {
            TitleStyle::KonsoleProfile => {
                command.arg("-p").arg(format!("tabtitle={TUI_TITLE}"));
            }
            TitleStyle::LongFlag => {
                command.arg("--title").arg(TUI_TITLE);
            }
            TitleStyle::ShortT => {
                command.arg("-T").arg(TUI_TITLE);
            }
            TitleStyle::None => {}
        }
        match self.family {
            Family::Konsole => {
                // --separate 保证每次都是独立窗口，而不是在已有窗口开标签页。
                command.arg("--separate").arg("-e");
            }
            Family::Gnome => {
                command.arg("--window").arg("--");
            }
            Family::Xfce => {
                command.arg("-x");
            }
            Family::Wezterm => {
                command.arg("start").arg("--");
            }
            Family::XdgExec => {}
            Family::Generic => {
                command.arg("-e");
            }
        }
        command.arg(app).args(args);
        command
    }
}

/// TUI 常驻模式写下的 PID 文件；用于在终端进程已经 fork 退出时判断窗口是否还活着。
pub fn pid_path() -> PathBuf {
    crate::socket::tui_pid_path()
}

/// 独立的 TUI 可执行文件；常驻进程和 TUI 分开编译。
pub fn tui_binary() -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name("translateapp-tui"))
        .filter(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from("translateapp-tui"))
}

fn tui_alive() -> bool {
    tui_pid().is_some()
}

fn tui_pid() -> Option<u32> {
    let text = std::fs::read_to_string(pid_path()).ok()?;
    let pid = text.trim().parse::<u32>().ok()?;
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let joined = cmdline
        .split(|byte| *byte == 0)
        .map(|part| String::from_utf8_lossy(part))
        .collect::<Vec<_>>()
        .join(" ");
    if joined.contains("translateapp") && joined.contains("tui") {
        Some(pid)
    } else {
        None
    }
}

/// TUI 所在终端窗口对应的进程 PID（即 TUI 进程的父进程）。
/// KWin 的窗口 PID 在 Konsole / gnome-terminal-server 等终端上就是它。
pub fn tui_window_pid() -> Option<u32> {
    let pid = tui_pid()?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    let mut fields = after_comm.split_whitespace();
    fields.next()?; // state
    fields.next()?.parse().ok()
}

fn spawn(
    terminal: &Terminal,
    app: &Path,
    args: &[String],
    resident: bool,
    font_size: Option<f64>,
) -> Result<Child> {
    let mut command = terminal.build(app, args, font_size);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if resident {
        command.env("TRANSLATEAPP_TUI_RESIDENT", "1");
    }
    command
        .spawn()
        .with_context(|| format!("启动终端 {} 失败", terminal.program))
}

pub fn launch(mode: LaunchMode, args: &[String], resident: &Mutex<Option<Child>>) -> Result<()> {
    let terminal = detect().context("未找到可用的终端模拟器（可设置 $TERMINAL）")?;
    let app = tui_binary();
    // 字体大小只对新开的终端窗口生效（kitty -o），来自 [window] 配置；
    // 未设置或非法时为 None，终端用自身默认字体。
    let font_size = crate::config::load()
        .ok()
        .and_then(|config| config.window.valid_font_size());

    match mode {
        LaunchMode::Window => {
            let mut child = spawn(&terminal, &app, args, false, font_size)?;
            // 常驻进程不等待窗口终端退出；起一个轻量线程回收子进程，避免僵尸进程堆积。
            let _ = std::thread::Builder::new()
                .name("tui-window-reaper".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        LaunchMode::Resident => {
            let mut guard = resident
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());

            if tui_alive() {
                let pid = tui_window_pid();
                tracing::debug!(?pid, "resident: TUI 已存在，尝试提到最前");
                drop(guard);
                crate::kwin::raise_tui_soon(pid);
                return Ok(());
            }

            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(None) => {
                        let pid = Some(child.id());
                        tracing::debug!(?pid, "resident: 终端进程存活，尝试提到最前");
                        drop(guard);
                        crate::kwin::raise_tui_soon(pid);
                        return Ok(());
                    }
                    _ => *guard = None,
                }
            }

            let child = spawn(&terminal, &app, args, true, font_size)?;
            let pid = Some(child.id());
            *guard = Some(child);
            drop(guard);
            crate::kwin::raise_tui_soon(pid);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_font_arg_only_for_kitty() {
        // 仅 kitty 支持 -o font_size；其他终端语法差异大，一律不下发。
        assert_eq!(kitty_font_arg("kitty", Some(13.0)).as_deref(), Some("13"));
        assert_eq!(
            kitty_font_arg("/usr/bin/kitty", Some(11.5)).as_deref(),
            Some("11.5")
        );
        assert_eq!(kitty_font_arg("konsole", Some(13.0)), None);
        assert_eq!(kitty_font_arg("gnome-terminal", Some(13.0)), None);
        assert_eq!(kitty_font_arg("wezterm", Some(13.0)), None);
    }

    #[test]
    fn kitty_font_arg_rejects_invalid_values() {
        // 非法值绝不下发：kitty 收到会拒绝启动（终端闪退）。
        assert_eq!(kitty_font_arg("kitty", None), None);
        assert_eq!(kitty_font_arg("kitty", Some(0.0)), None);
        assert_eq!(kitty_font_arg("kitty", Some(-3.0)), None);
        assert_eq!(kitty_font_arg("kitty", Some(f64::NAN)), None);
        assert_eq!(kitty_font_arg("kitty", Some(f64::INFINITY)), None);
    }
}
