# TranslateApp

Linux Wayland 翻译工具：划词弹窗、终端界面和截图 OCR。  
A translation tool for Linux Wayland with a selection popup, terminal UI and screenshot OCR.

[简体中文](#简体中文) · [English](#english)

---

## 简体中文

### 项目简介

TranslateApp 由三个可执行文件组成：

- `translateapp`：常驻后端，负责快捷键、选区监听、配置、OCR、TTS 和翻译。
- `translateapp-tui`：终端界面（ratatui）。
- `translateapp-popup`：划词弹窗（Slint），按需启动；关闭后保留 45 秒再退出。

当前版本 `0.5.0`，仅在 **Debian 13 + KDE Plasma 6 Wayland** 上实测。**X11 未支持。**

项目地址：<https://github.com/barberloiter/translateapp>

### 功能

- 划词翻译：读取 Wayland PRIMARY 选区，在弹窗中显示译文。
- 弹窗操作：右侧竖排图标提供复制、替换选区、朗读、收藏、关闭；词典结果首行显示词头与音标；点击其他窗口自动关闭。
- 输入翻译：在 TUI 中输入文本翻译；打开 TUI 时会自动启动后端。可在设置中开启/关闭“自动填入选区”。
- 截图翻译：KDE 下用 Spectacle 框选，其他 Wayland 桌面走 portal；模型开启图片翻译时优先交给模型，否则用 Tesseract OCR。
- 翻译服务：OpenAI 兼容接口（OpenAI、Ollama、vLLM 等）、DeepL、LibreTranslate。
- 本地词典：在配置文件里声明词典文件及语种方向；查询词语时优先使用词典，未命中再调用翻译 API。
- 界面配色：终端界面（TUI）完全跟随系统默认终端的配色，不使用自定义皮肤；划词弹窗仍可通过 `[theme]` 自定义主题色和背景色（`1f1f1f`、`#119916` 等 6 位十六进制颜色）。
- 自动划词：监听选区变化自动弹出（默认关闭），带防抖和去重。
- 收藏、朗读、10 种界面语言。

### 依赖

#### 运行时

| 依赖 | 用途 | Debian/Ubuntu 包名 |
| --- | --- | --- |
| `wl-copy` | 写入剪贴板（复制、替换） | `wl-clipboard` |
| `curl` >= 7.87 | 调用翻译 HTTP API | `curl` |
| `wtype` | 替换选区 | `wtype` |
| Tesseract | 截图 OCR | `tesseract-ocr` + `tesseract-ocr-chi-sim`、`tesseract-ocr-eng` |
| Spectacle | KDE 框选截图 | `spectacle` |
| xdg-desktop-portal | 全局快捷键 / 非 KDE 截图 | `xdg-desktop-portal`、`xdg-desktop-portal-kde` |
| speech-dispatcher / espeak-ng | 朗读 | `speech-dispatcher`、`espeak-ng` |
| 终端模拟器 | TUI | 系统默认终端（`x-terminal-emulator`，如 kitty、konsole） |

Debian / Ubuntu 安装：

```bash
sudo apt install wl-clipboard curl wtype tesseract-ocr tesseract-ocr-chi-sim \
  tesseract-ocr-eng spectacle xdg-desktop-portal xdg-desktop-portal-kde \
  speech-dispatcher espeak-ng konsole
```

Fedora、Arch 等发行版的包名可能不同（例如 Tesseract 语言包分别为 `tesseract-langpack-*`、`tesseract-data-*`），请以发行版仓库为准。除 Debian 13 外未实机验证。

#### 构建

- Rust **1.85+**（`Cargo.toml` 中 `rust-version = "1.85"`）。
- C 链接器、`pkg-config`。
- Slint/winit 相关开发头文件：fontconfig、freetype、Wayland、xkbcommon、EGL、GL。

Debian / Ubuntu：

```bash
sudo apt install build-essential pkg-config libfontconfig1-dev libfreetype6-dev \
  libwayland-dev libxkbcommon-dev libegl1-mesa-dev libgl1-mesa-dev
```

Fedora / Arch 请安装对应的 `-devel` / 开发包。

### 安装

发布包不提交到仓库，从 GitHub Releases 下载对应文件。当前版本为 `0.5.0`。

#### Debian / Ubuntu（.deb）

```bash
sudo apt install ./translateapp_0.5.0_amd64.deb
```

安装内容：

- `/usr/bin/translateapp`、`translateapp-tui`、`translateapp-popup`
- `/usr/share/applications/translateapp.desktop`
- `/etc/xdg/autostart/translateapp.desktop`
- `/usr/share/icons/hicolor/scalable/apps/translateapp.svg`

#### Fedora / RHEL（.rpm）

```bash
sudo dnf install ./translateapp-0.5.0-1.x86_64.rpm
```

rpm 在 Debian 上构建，未在 Fedora/RHEL 实机安装验证。如果依赖包名不一致，需要先按发行版仓库安装对应依赖。

#### AppImage

```bash
chmod +x translateapp-0.5.0-x86_64.AppImage
./translateapp-0.5.0-x86_64.AppImage
```

AppImage 不安装文件，也不安装开机自启动。它仍需要系统提供 `curl`、`wl-clipboard`、`wtype`、`tesseract`、`spectacle` 等运行时依赖。系统没有 FUSE 时可以使用：

```bash
APPIMAGE_EXTRACT_AND_RUN=1 ./translateapp-0.5.0-x86_64.AppImage
```

#### Arch Linux（PKGBUILD）

把 `translateapp-0.5.0.tar.gz` 和 `PKGBUILD` 放在同一目录，把 `sha256sums` 中的 `SKIP` 换成 tarball 的真实 SHA256，然后：

```bash
makepkg -si
```

PKGBUILD 未在 Arch 环境中构建验证。

#### 从源码 / 手动安装

```bash
tar -xzf translateapp-0.5.0.tar.gz
cd translateapp-0.5.0
cargo build --release

sudo install -m755 target/release/translateapp       /usr/local/bin/
sudo install -m755 target/release/translateapp-tui   /usr/local/bin/
sudo install -m755 target/release/translateapp-popup /usr/local/bin/

mkdir -p ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
mkdir -p ~/.config/autostart
install -m644 data/translateapp.desktop ~/.local/share/applications/
install -m644 data/translateapp.svg ~/.local/share/icons/hicolor/scalable/apps/
install -m644 data/translateapp-autostart.desktop ~/.config/autostart/translateapp.desktop
```

确保 `/usr/local/bin` 在 `PATH` 中。

### 如何启动

#### 1. 启动常驻后端

```bash
translateapp
```

- 这是前台进程；开机自启动执行的也是这个命令。
- 后端已在运行时不会重复启动。
- 需要后台运行时可以用：

```bash
setsid translateapp >/dev/null 2>&1 &
```

- 停止后端：

```bash
translateapp quit
```

- 调试日志：

```bash
RUST_LOG=debug translateapp
```

#### 2. 打开 TUI 主界面

```bash
translateapp tui
```

- 如果后端未运行，TUI 会自动启动它。
- 直接打开设置页：

```bash
translateapp tui --settings
```

- 桌面菜单里的 `TranslateApp` 入口执行的是 `translateapp tui`，需要终端窗口。
- TUI 在系统默认终端中启动：优先 `$TERMINAL` 环境变量，其次 `x-terminal-emulator`（Debian/Ubuntu 通过 update-alternatives 设置的默认终端，如 kitty），再回退到常见终端。

#### 3. 使用快捷键

后端运行后：

- `Ctrl+Alt+E`：翻译当前选区
- `Ctrl+Alt+I`：输入翻译（打开 TUI）
- `Ctrl+Alt+O`：截图翻译

这些是**首选键位**。如果 KDE 中已经存在同 ID 的绑定，会沿用 KDE 的设置。实际生效的键位可以在 TUI 主界面的“快捷键”区块查看，也可以在 KDE“系统设置 → 快捷键”中修改。

#### 4. 命令行

```bash
translateapp translate:hello   # 通过后端翻译一段文本
translateapp quit              # 停止后端
translateapp --version
translateapp --help
```

### 开机自启动

自启动由 XDG autostart 文件控制。应用内没有自启动开关，TUI 设置页也不控制它。

#### deb / rpm / Arch 安装包

安装包会写入系统级文件：

```text
/etc/xdg/autostart/translateapp.desktop
```

内容中的 `Exec=translateapp` 只启动常驻后端，不打开 TUI。

**开启：** 安装后默认开启，下次登录生效。想立即启动可以手动运行 `translateapp`。

**关闭（当前用户）：** 二选一。

1. 打开 KDE“系统设置 → 开机和关机 → 自动启动”，取消勾选 `TranslateApp`。
2. 如果列表中没有该项，创建用户级覆盖文件 `~/.config/autostart/translateapp.desktop`：

```ini
[Desktop Entry]
Type=Application
Name=TranslateApp
Exec=translateapp
Hidden=true
```

用户级同名文件会覆盖系统级文件，`Hidden=true` 表示不启动。创建后重新登录即可。

**重新开启：** 删除 `~/.config/autostart/translateapp.desktop`，或在 KDE 自动启动设置中重新勾选。

**对所有用户关闭：**

```bash
sudo rm /etc/xdg/autostart/translateapp.desktop
```

卸载 deb/rpm 时也会删除这个文件。

#### 手动安装

手动安装时已经把 `data/translateapp-autostart.desktop` 复制到：

```text
~/.config/autostart/translateapp.desktop
```

- 开启：保留该文件。
- 关闭：删除该文件，或把其中的 `Hidden` 改为 `true`。

#### AppImage

AppImage 不安装自启动文件。需要开机自启动时，建议使用 deb/rpm 或手动安装的 `translateapp` 二进制；也可以自行创建 `~/.config/autostart` 条目，指向已安装的 `translateapp`。

### 配置

配置文件：

```text
~/.config/translateapp/config.toml
```

收藏文件：

```text
~/.config/translateapp/favorites.jsonl
```

示例（把 `YOUR_API_KEY` 换成自己的密钥）：

```toml
target_lang = "zh-CN"
source_lang = "auto"
ocr_langs = "chi_sim+eng"

[[providers]]
name = "OpenAI"
kind = "openai"
endpoint = "https://api.openai.com/v1"
api_key = "YOUR_API_KEY"
model = "gpt-4o-mini"
enabled = true
vision = false

[behavior]
auto_speak = false
auto_selection = false
auto_input_selection = false

[ui]
language = "auto"

[theme]
accent = "#5b6cff"
background = "#1d2025"

[tui]
launch_mode = "window"
```

字段说明：

- `target_lang`：目标语言，例如 `zh-CN`、`en`、`ja`。
- `source_lang`：源语言；`auto` 表示自动判断。
- `ocr_langs`：Tesseract 语言串，例如 `chi_sim+eng`；需要安装对应语言包。
- `providers`：翻译服务列表，可以添加多个。当前使用的服务由顶层 `active_provider` 指定，也可以在 TUI 设置页（F2）里用 ←/→ 切换；`active_provider` 留空时使用第一个 `enabled = true` 的服务。没有失败自动降级。
- `active_provider`：可选。当前选用的翻译服务名称（`providers` 里的 `name`），在设置界面切换后自动写入。
- `dictionaries`：可选。本地词典列表，可配置多个，详见下方“本地词典”。
- `vision`：该服务是否支持图片输入。开启后截图翻译会优先把截图交给模型识别并翻译，失败再回退 Tesseract OCR；仅 OpenAI 兼容服务可用。
- `send_lang_fields`：可选。本地 OpenAI 兼容 endpoint 默认会在请求体顶层附带 `source_lang`/`target_lang`，适用于会忽略 system prompt 的本地翻译服务；如果服务拒绝这两个字段，设为 `false`；远程兼容服务需要时设为 `true`。
- `behavior.auto_speak`：翻译完成后自动朗读。
- `behavior.auto_selection`：选区变化自动弹出翻译（默认关闭）。
- `behavior.auto_input_selection`：用“输入翻译”打开 TUI 时自动填入最近一次选区（默认关闭）。
- `ui.language`：`auto`、`zh-CN`、`zh-TW`、`en`、`ja`、`ko`、`de`、`fr`、`es`、`ru`、`pt`。
- `theme.accent` / `theme.background`：划词弹窗的主题色和背景色，6 位十六进制颜色，可带 `#`，例如 `1f1f1f`、`#119916`。终端界面（TUI）不使用这些颜色，完全跟随终端自身配色。
- `tui.launch_mode`：`window` 每次新开终端；`resident` 复用常驻 TUI 窗口。

其他服务示例：

```toml
# 本地 Ollama（OpenAI 兼容接口）
[[providers]]
name = "Ollama"
kind = "openai"
endpoint = "http://127.0.0.1:11434/v1"
api_key = "ollama"
model = "qwen2.5:7b"
enabled = true
```

> OpenAI 兼容服务的 `endpoint` 只写到 `host:port` 时（例如 `http://127.0.0.1:8080`），
> 会自动补全 `/v1` 前缀；粘贴完整接口地址也不会重复拼接。
> 本地服务（`localhost` / `127.0.0.1` 等）通常不校验密钥，`api_key` 可以留空；
> 远程服务仍必须填写。`model` 留空时会尝试从服务的 `/models` 接口自动检测。

```toml
# DeepL：免费版密钥通常以 :fx 结尾
[[providers]]
name = "DeepL Free"
kind = "deepl"
api_key = "YOUR_DEEPL_KEY:fx"
enabled = true
```

```toml
# 自建 LibreTranslate
[[providers]]
name = "LibreTranslate"
kind = "libre"
endpoint = "http://127.0.0.1:5000"
api_key = ""
enabled = true
```

#### 本地词典

在配置文件里声明词典文件及语种方向后，查询词语（单词或短语）时会优先使用词典，词典中没有再调用翻译 API：

```toml
[[dictionaries]]
name = "英汉词典"
path = "~/dictionaries/en-zh.txt"
source_lang = "en"
target_lang = "zh-CN"
```

- `name`：可选。词典显示名称，命中时作为译文来源展示；留空时使用文件名。
- `path`：词典文件路径，支持 `~` 展开。
- `source_lang` / `target_lang`：词典的语种方向，代码与翻译语言一致（如 `en`、`zh-CN`）。当前翻译方向与词典方向一致或相反时都会使用词典（例如词典为英→汉，汉→英时通过逆向索引查询）。源语言为 `auto` 时按文本探测结果匹配。

词典文件为纯文本，每行一条，支持以下分隔方式（按优先级）：

```text
# 以 # 开头的行是注释，空行会被跳过
hello	你好
hello: 你好
hello：你好
hello=你好
hello 你好
apple pie	苹果派；苹果饼
```

同一词条的多条释义会合并显示；词条不区分大小写，查询时会自动去掉末尾标点。词典文件修改后下次查询自动重新加载。

反向查询（如词典为英→汉、当前为汉→英）按单个义项匹配：释义开头的音标、词性标记（如 `n.`、`vt.`）和方括号标签（如 `[医]`、`【圣经】`）会被自动去掉，多个义项（以 `；`、`，`、`、` 或 `, ` 分隔）可分别检索。因此 ECDICT 这类带音标和词性的词典无需额外处理即可双向使用。

推荐词典：[ECDICT](https://github.com/skywind3000/ECDICT)（MIT 协议，约 77 万英汉词条，含音标）。它提供的是 `ecdict.csv` 格式，用仓库自带脚本转换后即可按上面的方式配置：

```bash
python3 scripts/ecdict-convert.py ecdict.csv ~/dictionaries/ecdict-en-zh.txt
```

API Key 以明文保存在 `config.toml` 中，建议限制权限：

```bash
chmod 600 ~/.config/translateapp/config.toml
```

修改 provider 或语言后，下一次翻译会重新读取配置。快捷键在启动时注册，修改相关设置后建议重启 `translateapp`。

### 快捷键

#### 全局快捷键

| 功能 | 首选键位 |
| --- | --- |
| 划词翻译 | `Ctrl+Alt+E` |
| 输入翻译 | `Ctrl+Alt+I` |
| 截图翻译 | `Ctrl+Alt+O` |

实际键位由 KDE 的快捷键设置决定；如果首选键已被占用，KDE 可能使用其他组合。以 TUI 主界面的“快捷键”区块或 KDE“系统设置 → 快捷键”为准。

#### TUI

| 按键 | 功能 |
| --- | --- |
| `Enter` | 翻译 |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | 换行 |
| `Ctrl+S` | 互换源/目标语言 |
| `Ctrl+R` | 朗读译文 |
| `Ctrl+Y` | 复制译文 |
| `Ctrl+D` | 收藏/取消收藏 |
| `Ctrl+F` | 清空当前要翻译的内容 |
| `F2` | 打开/关闭设置页 |
| `Esc` / `Ctrl+Q` / `Ctrl+C` | 退出 |
| `PageUp` / `PageDown` | 滚动译文 |

设置页：`↑`/`↓` 或 `k`/`j` 选择，`←`/`→` 调整，`Enter`/`Space` 确认，`r` 刷新，`Esc` 返回。

#### 弹窗

弹窗右侧竖排图标提供关闭、复制、替换选区、朗读和收藏；词典命中时首行显示“词头 音标”，下方依次显示义项。点击其他窗口会自动关闭。

### 已知限制

- 只在 Debian 13 + KDE Plasma 6 Wayland 上实测；X11 未实现。
- rpm、AppImage、PKGBUILD 已构建或整理，但未在对应发行版实机验证；deb 做过解包和 `--version` 冒烟测试，未在干净系统中完整安装验证。
- 可以配置多个翻译服务并在设置界面切换，但某个服务失败时不会自动降级到其他服务。
- API Key 以明文保存在 `config.toml` 中。
- “替换选区”依赖 `wtype` 和目标应用接受 `Ctrl+V`。
- 划词依赖 Wayland 选区和合成器支持；部分应用不会设置 PRIMARY 选区。
- 弹窗使用 Slint/femtovg 渲染，峰值内存取决于图形驱动，通常高于常驻后端。
- 自动划词默认关闭。
- 应用内没有自启动开关，自启动通过 XDG autostart 文件管理。

### 构建与打包

```bash
cargo build --release
cargo test --release
```

生成三个可执行文件：

```text
target/release/translateapp
target/release/translateapp-tui
target/release/translateapp-popup
```

打包脚本在 `packaging/`：

```bash
./packaging/build-deb.sh
./packaging/build-rpm.sh
./packaging/build-appimage.sh
./packaging/build-source.sh
./packaging/build-all.sh
```

`build-all.sh` 会在 `dist/` 生成 deb、rpm、AppImage、源码 tarball、PKGBUILD 和 `SHA256SUMS`。`dist/` 不纳入仓库。

### 项目结构

```text
.
├── Cargo.toml / Cargo.lock / build.rs
├── src/
│   ├── main.rs                   常驻后端入口
│   ├── bin/translateapp-tui.rs   TUI 入口
│   ├── bin/translateapp-popup.rs 弹窗入口
│   ├── engine.rs / ipc.rs        动作分发与 IPC
│   ├── hotkeys.rs / selection*.rs 快捷键与选区监听
│   ├── screenshot.rs / ocr.rs    截图与 OCR
│   ├── translate.rs / tts.rs     翻译与朗读
│   ├── dictionary.rs             本地词典查询
│   ├── config.rs / favorites.rs  配置与收藏
│   ├── popup.rs / popup_host.rs  弹窗进程与生命周期
│   ├── tui.rs / terminal.rs      终端界面
│   └── i18n.rs / lang.rs         界面语言与语种判断
├── ui/app.slint                  划词弹窗 UI
├── locales/                      界面语言文案
├── data/                         桌面入口、自启动、图标
├── packaging/                    deb/rpm/AppImage/PKGBUILD 脚本
├── LICENSE
└── README.md
```

### 许可证

MIT License，版权声明为 “translateapp contributors”。完整文本见 [LICENSE](LICENSE)。

---

## English

### Overview

TranslateApp consists of three executables:

- `translateapp` — resident backend for hotkeys, selection watching, configuration, OCR, TTS and translation.
- `translateapp-tui` — terminal UI built with ratatui.
- `translateapp-popup` — Slint selection popup, started on demand and kept alive for 45 seconds after closing.

Version `0.5.0` has only been tested on **Debian 13 + KDE Plasma 6 Wayland**. **X11 is not supported.**

Project: <https://github.com/barberloiter/translateapp>

### Features

- Selection translation from the Wayland PRIMARY selection.
- Popup actions: the vertical icon rail on the right provides copy, replace selection, speak, favorite and close; dictionary results show the headword and phonetic on the first line; clicking another window closes the popup.
- Input translation in the TUI; the TUI starts the backend if needed. Auto-filling the selection can be toggled in settings.
- Screenshot translation with Spectacle on KDE or the portal on other Wayland desktops; when the model supports image input it translates the image directly, otherwise Tesseract OCR is used.
- Providers: OpenAI-compatible APIs (OpenAI, Ollama, vLLM, …), DeepL and LibreTranslate.
- Local dictionaries: declare dictionary files and their language directions in the config; word lookups use the dictionary first and fall back to the translation API when the word is missing.
- UI colors: the terminal UI fully follows your system default terminal's colors (no custom skin); the selection popup still supports customizable accent/background colors via `[theme]` (6-digit hex such as `1f1f1f` or `#119916`).
- Automatic selection translation (off by default) with debounce and duplicate suppression.
- Favorites, text-to-speech and 10 UI languages.

### Requirements

#### Runtime

| Dependency | Purpose | Debian/Ubuntu package |
| --- | --- | --- |
| `wl-copy` | Clipboard writes | `wl-clipboard` |
| `curl` >= 7.87 | Translation HTTP requests | `curl` |
| `wtype` | Replace selection | `wtype` |
| Tesseract | Screenshot OCR | `tesseract-ocr` + `tesseract-ocr-chi-sim`, `tesseract-ocr-eng` |
| Spectacle | KDE region capture | `spectacle` |
| xdg-desktop-portal | Global hotkeys / portal screenshot | `xdg-desktop-portal`, `xdg-desktop-portal-kde` |
| speech-dispatcher / espeak-ng | Text-to-speech | `speech-dispatcher`, `espeak-ng` |
| Terminal emulator | TUI | System default terminal (`x-terminal-emulator`, e.g. kitty, konsole) |

Debian / Ubuntu:

```bash
sudo apt install wl-clipboard curl wtype tesseract-ocr tesseract-ocr-chi-sim \
  tesseract-ocr-eng spectacle xdg-desktop-portal xdg-desktop-portal-kde \
  speech-dispatcher espeak-ng konsole
```

Package names differ on Fedora and Arch (for example Tesseract language packs are `tesseract-langpack-*` and `tesseract-data-*`). Only Debian 13 has been tested.

#### Build

- Rust **1.85+** (`rust-version = "1.85"`).
- C linker and `pkg-config`.
- Development headers for Slint/winit: fontconfig, freetype, Wayland, xkbcommon, EGL and GL.

Debian / Ubuntu:

```bash
sudo apt install build-essential pkg-config libfontconfig1-dev libfreetype6-dev \
  libwayland-dev libxkbcommon-dev libegl1-mesa-dev libgl1-mesa-dev
```

On Fedora and Arch, install the corresponding `-devel` packages.

### Installation

Packages are not committed to the repository; download them from GitHub Releases. The current version is `0.5.0`.

#### Debian / Ubuntu (.deb)

```bash
sudo apt install ./translateapp_0.5.0_amd64.deb
```

The package installs:

- `/usr/bin/translateapp`, `translateapp-tui`, `translateapp-popup`
- `/usr/share/applications/translateapp.desktop`
- `/etc/xdg/autostart/translateapp.desktop`
- `/usr/share/icons/hicolor/scalable/apps/translateapp.svg`

#### Fedora / RHEL (.rpm)

```bash
sudo dnf install ./translateapp-0.5.0-1.x86_64.rpm
```

The rpm was built on Debian and has not been installed on Fedora/RHEL. Install any missing dependencies from the distribution repositories first.

#### AppImage

```bash
chmod +x translateapp-0.5.0-x86_64.AppImage
./translateapp-0.5.0-x86_64.AppImage
```

The AppImage does not install files or an autostart entry. It still needs system-provided `curl`, `wl-clipboard`, `wtype`, `tesseract`, `spectacle`, etc. Without FUSE:

```bash
APPIMAGE_EXTRACT_AND_RUN=1 ./translateapp-0.5.0-x86_64.AppImage
```

#### Arch Linux (PKGBUILD)

Put `translateapp-0.5.0.tar.gz` and `PKGBUILD` in the same directory, replace `SKIP` in `sha256sums` with the real SHA256, then:

```bash
makepkg -si
```

The PKGBUILD has not been built in an Arch environment.

#### From source / manual installation

```bash
tar -xzf translateapp-0.5.0.tar.gz
cd translateapp-0.5.0
cargo build --release

sudo install -m755 target/release/translateapp       /usr/local/bin/
sudo install -m755 target/release/translateapp-tui   /usr/local/bin/
sudo install -m755 target/release/translateapp-popup /usr/local/bin/

mkdir -p ~/.local/share/applications ~/.local/share/icons/hicolor/scalable/apps
mkdir -p ~/.config/autostart
install -m644 data/translateapp.desktop ~/.local/share/applications/
install -m644 data/translateapp.svg ~/.local/share/icons/hicolor/scalable/apps/
install -m644 data/translateapp-autostart.desktop ~/.config/autostart/translateapp.desktop
```

Make sure `/usr/local/bin` is in `PATH`.

### How to start

#### 1. Start the backend

```bash
translateapp
```

- This runs in the foreground; the autostart entry runs the same command.
- A second instance exits if the backend is already running.
- To run it in the background:

```bash
setsid translateapp >/dev/null 2>&1 &
```

- Stop it with:

```bash
translateapp quit
```

- Enable debug logs with:

```bash
RUST_LOG=debug translateapp
```

#### 2. Open the TUI

```bash
translateapp tui
```

- The TUI starts the backend if it is not running.
- Open the settings page directly:

```bash
translateapp tui --settings
```

- The desktop entry `TranslateApp` runs `translateapp tui` and needs a terminal.
- The TUI launches in the system default terminal: the `$TERMINAL` environment variable first, then `x-terminal-emulator` (the update-alternatives default on Debian/Ubuntu, e.g. kitty), then common terminals as a fallback.

#### 3. Use the hotkeys

With the backend running:

- `Ctrl+Alt+E`: translate the current selection
- `Ctrl+Alt+I`: input translation (opens the TUI)
- `Ctrl+Alt+O`: screenshot translation

These are **preferred** triggers. If KDE already has a binding for the same shortcut ID, KDE’s binding is used. The effective keys are shown in the TUI “Hotkeys” panel and can be changed in KDE System Settings → Shortcuts.

#### 4. Command line

```bash
translateapp translate:hello
translateapp quit
translateapp --version
translateapp --help
```

### Autostart

Autostart is controlled by XDG autostart files. There is no in-app switch, and the TUI settings page does not control it.

#### deb / rpm / Arch packages

The packages install a system-wide file:

```text
/etc/xdg/autostart/translateapp.desktop
```

Its `Exec=translateapp` starts only the backend, not the TUI.

**Enable:** enabled by default after installation; it takes effect at the next login. Run `translateapp` manually to start it immediately.

**Disable for the current user:** choose one.

1. Open KDE System Settings → Startup and Shutdown → Autostart and uncheck `TranslateApp`.
2. If it is not listed, create the user override `~/.config/autostart/translateapp.desktop`:

```ini
[Desktop Entry]
Type=Application
Name=TranslateApp
Exec=translateapp
Hidden=true
```

A user-level file with the same name overrides the system-wide file; `Hidden=true` prevents it from starting. Log out and back in for the change to take effect.

**Re-enable:** delete `~/.config/autostart/translateapp.desktop`, or check it again in KDE’s autostart settings.

**Disable for all users:**

```bash
sudo rm /etc/xdg/autostart/translateapp.desktop
```

Removing the deb/rpm also removes this file.

#### Manual installation

The manual instructions copy `data/translateapp-autostart.desktop` to:

```text
~/.config/autostart/translateapp.desktop
```

- Enable: keep the file.
- Disable: delete it, or set `Hidden=true`.

#### AppImage

The AppImage does not install an autostart entry. For autostart, use the deb/rpm package or a manually installed `translateapp` binary, or create a `~/.config/autostart` entry pointing to the installed binary.

### Configuration

Config file:

```text
~/.config/translateapp/config.toml
```

Favorites:

```text
~/.config/translateapp/favorites.jsonl
```

Example (replace `YOUR_API_KEY`):

```toml
target_lang = "zh-CN"
source_lang = "auto"
ocr_langs = "chi_sim+eng"

[[providers]]
name = "OpenAI"
kind = "openai"
endpoint = "https://api.openai.com/v1"
api_key = "YOUR_API_KEY"
model = "gpt-4o-mini"
enabled = true
vision = false

[behavior]
auto_speak = false
auto_selection = false
auto_input_selection = false

[ui]
language = "auto"

[theme]
accent = "#5b6cff"
background = "#1d2025"

[tui]
launch_mode = "window"
```

Fields:

- `target_lang`: target language, e.g. `zh-CN`, `en`, `ja`.
- `source_lang`: source language; `auto` for detection.
- `ocr_langs`: Tesseract language string, e.g. `chi_sim+eng`; install matching language packs.
- `providers`: translation services; you can add several. The active one is chosen by the top-level `active_provider`, or switched in the TUI settings (F2) with `←`/`→`; when `active_provider` is empty, the first entry with `enabled = true` is used. There is no automatic failover.
- `active_provider`: optional. Name (`name` field) of the currently selected service; written automatically when you switch in the settings UI.
- `dictionaries`: optional. Local dictionary list; see “Local dictionaries” below.
- `vision`: whether the service accepts image input. When enabled, screenshot translation sends the image to the model first and falls back to Tesseract OCR on failure; OpenAI-compatible services only.
- `send_lang_fields`: optional. Local OpenAI-compatible endpoints automatically send top-level `source_lang`/`target_lang`, which helps translation servers that ignore system prompts. Set `false` if the server rejects these fields; set `true` for a remote server that needs them.
- `behavior.auto_speak`: speak the translation automatically.
- `behavior.auto_selection`: translate selection changes automatically (default off).
- `behavior.auto_input_selection`: fill the latest selection when opening the input TUI (default off).
- `ui.language`: `auto`, `zh-CN`, `zh-TW`, `en`, `ja`, `ko`, `de`, `fr`, `es`, `ru`, `pt`.
- `theme.accent` / `theme.background`: accent and background colors of the selection popup, as 6-digit hex with or without `#`, e.g. `1f1f1f`, `#119916`. The terminal UI ignores these and follows the terminal's own colors.
- `tui.launch_mode`: `window` opens a new terminal each time; `resident` reuses one TUI window.

Provider examples:

```toml
# Local Ollama (OpenAI-compatible)
[[providers]]
name = "Ollama"
kind = "openai"
endpoint = "http://127.0.0.1:11434/v1"
api_key = "ollama"
model = "qwen2.5:7b"
enabled = true
```

> For OpenAI-compatible services, an `endpoint` that only specifies `host:port`
> (e.g. `http://127.0.0.1:8080`) gets the `/v1` prefix appended automatically;
> pasting a full endpoint URL will not duplicate the path. Local services
> (`localhost` / `127.0.0.1` etc.) usually do not check credentials, so
> `api_key` may be left empty; remote services still require one. If `model` is
> empty, the first model id from the service's `/models` endpoint is used.

```toml
# DeepL: free-tier keys usually end with :fx
[[providers]]
name = "DeepL Free"
kind = "deepl"
api_key = "YOUR_DEEPL_KEY:fx"
enabled = true
```

```toml
# Self-hosted LibreTranslate
[[providers]]
name = "LibreTranslate"
kind = "libre"
endpoint = "http://127.0.0.1:5000"
api_key = ""
enabled = true
```

#### Local dictionaries

Declare dictionary files and their language directions in the config; word lookups (single words or short phrases) then use the dictionary first and fall back to the translation API when the word is missing:

```toml
[[dictionaries]]
name = "English-Chinese"
path = "~/dictionaries/en-zh.txt"
source_lang = "en"
target_lang = "zh-CN"
```

- `name`: optional. Display name of the dictionary, shown as the result source; the file name is used when empty.
- `path`: path to the dictionary file; `~` is expanded.
- `source_lang` / `target_lang`: language direction of the dictionary, using the same codes as the translation languages (e.g. `en`, `zh-CN`). The dictionary is used when the current translation direction matches it or is the reverse (e.g. a dictionary for en→zh also serves zh→en through a reverse index). With source language `auto`, the detected language of the text is matched.

Dictionary files are plain text, one entry per line, with the following separators (in priority order):

```text
# Lines starting with # are comments; blank lines are skipped
hello	你好
hello: 你好
hello=你好
hello 你好
apple pie	苹果派；苹果饼
```

Multiple definitions of the same entry are merged; entries are case-insensitive and trailing punctuation is stripped from lookups. Modified dictionary files are reloaded automatically on the next lookup.

Reverse lookups (e.g. dictionary is en→zh while translating zh→en) match individual senses: leading phonetics, part-of-speech markers (`n.`, `vt.`) and bracketed tags (`[医]`, `【圣经】`) are stripped, and multiple senses separated by `；`, `，`, `、` or `, ` are indexed separately. Dictionaries like ECDICT that include phonetics and POS markers therefore work in both directions without extra processing.

Recommended dictionary: [ECDICT](https://github.com/skywind3000/ECDICT) (MIT license, ~770k English–Chinese entries with phonetics). It ships as `ecdict.csv`; convert it with the bundled script and configure it as shown above:

```bash
python3 scripts/ecdict-convert.py ecdict.csv ~/dictionaries/ecdict-en-zh.txt
```

API keys are stored in plaintext in `config.toml`. Restrict permissions:

```bash
chmod 600 ~/.config/translateapp/config.toml
```

Provider and language changes are reloaded on the next request. Hotkeys are registered at startup, so restart `translateapp` after changing hotkey-related settings.

### Hotkeys

#### Global

| Action | Preferred key |
| --- | --- |
| Translate selection | `Ctrl+Alt+E` |
| Translate input | `Ctrl+Alt+I` |
| Translate screenshot | `Ctrl+Alt+O` |

The effective keys are determined by KDE. If a preferred key is already taken, KDE may use another combination; check the TUI “Hotkeys” panel or KDE System Settings → Shortcuts.

#### TUI

| Key | Action |
| --- | --- |
| `Enter` | Translate |
| `Shift+Enter` / `Alt+Enter` / `Ctrl+J` | New line |
| `Ctrl+S` | Swap source/target languages |
| `Ctrl+R` | Speak the result |
| `Ctrl+Y` | Copy the result |
| `Ctrl+D` | Add/remove favorite |
| `Ctrl+F` | Clear the input |
| `F2` | Toggle settings |
| `Esc` / `Ctrl+Q` / `Ctrl+C` | Quit |
| `PageUp` / `PageDown` | Scroll the result |

Settings: `↑`/`↓` or `k`/`j` to select, `←`/`→` to adjust, `Enter`/`Space` to confirm, `r` to refresh, `Esc` to go back.

#### Popup

The vertical icon rail on the right provides close, copy, replace selection, speak and favorite. Dictionary results show the headword and phonetic on the first line, followed by the senses. Clicking another window closes the popup.

### Known limitations

- Tested only on Debian 13 + KDE Plasma 6 Wayland; X11 is not implemented.
- The rpm, AppImage and PKGBUILD are built or prepared but have not been tested on their target distributions. The deb was extracted and `--version` smoke-tested, not installed in a clean system.
- Multiple providers can be configured and switched in the settings UI, but there is no automatic failover when one fails.
- API keys are stored in plaintext in `config.toml`.
- “Replace selection” depends on `wtype` and on the target application accepting `Ctrl+V`.
- Selection translation depends on Wayland selection support; some applications do not set PRIMARY.
- The popup uses Slint/femtovg; its peak memory depends on the graphics driver and is higher than the backend.
- Automatic selection translation is off by default.
- There is no in-app autostart switch; autostart is managed through XDG autostart files.

### Build and packaging

```bash
cargo build --release
cargo test --release
```

Outputs:

```text
target/release/translateapp
target/release/translateapp-tui
target/release/translateapp-popup
```

Packaging scripts are in `packaging/`:

```bash
./packaging/build-deb.sh
./packaging/build-rpm.sh
./packaging/build-appimage.sh
./packaging/build-source.sh
./packaging/build-all.sh
```

`build-all.sh` writes the deb, rpm, AppImage, source tarball, PKGBUILD and `SHA256SUMS` to `dist/`. `dist/` is not part of the repository.

### Project layout

```text
.
├── Cargo.toml / Cargo.lock / build.rs
├── src/
│   ├── main.rs                   resident backend entry point
│   ├── bin/translateapp-tui.rs   TUI entry point
│   ├── bin/translateapp-popup.rs popup entry point
│   ├── engine.rs / ipc.rs        action dispatch and IPC
│   ├── hotkeys.rs / selection*.rs hotkeys and selection watching
│   ├── screenshot.rs / ocr.rs    screenshot capture and OCR
│   ├── translate.rs / tts.rs     translation and speech
│   ├── dictionary.rs             local dictionary lookup
│   ├── config.rs / favorites.rs  configuration and favorites
│   ├── popup.rs / popup_host.rs  popup process and lifecycle
│   ├── tui.rs / terminal.rs      terminal UI
│   └── i18n.rs / lang.rs         UI languages and language detection
├── ui/app.slint                  selection popup UI
├── locales/                      UI locale files
├── data/                         desktop entries, autostart, icon
├── packaging/                    deb/rpm/AppImage/PKGBUILD scripts
├── LICENSE
└── README.md
```

### License

MIT License. Copyright (c) 2026 translateapp contributors. See [LICENSE](LICENSE).
