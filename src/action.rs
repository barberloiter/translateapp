#[derive(Clone, Debug)]
pub enum Action {
    /// 输入翻译：快捷键拉起 TUI（有选区时自动填入并翻译）
    Input,
    /// 划词翻译：读取当前选区并在弹窗中展示译文
    Selection,
    /// 划词自动触发：监听 PRIMARY selection 变化后直接翻译
    AutoSelection(String),
    /// 截图翻译：框选屏幕区域 -> OCR -> 翻译
    Ocr,
    /// 翻译指定文本（命令行）
    TranslateText(String),
    /// 朗读最近一次译文
    Speak,
    /// 打开 TUI 设置页
    OpenSettings,
    /// 仅更新状态栏
    Status(String),
    /// 设置页展示实际生效的快捷键（快捷键 id, 触发键）
    HotkeySummary(Vec<(String, String)>),
    Quit,
}

impl Action {
    pub fn from_cli(value: &str) -> Option<Action> {
        match value {
            "input" | "--input" => Some(Action::Input),
            "selection" | "--selection" => Some(Action::Selection),
            "ocr" | "--ocr" => Some(Action::Ocr),
            "speak" | "--speak" => Some(Action::Speak),
            "settings" | "--settings" => Some(Action::OpenSettings),
            "quit" | "--quit" => Some(Action::Quit),
            other => other
                .strip_prefix("translate:")
                .map(|text| Action::TranslateText(text.to_string())),
        }
    }
}
