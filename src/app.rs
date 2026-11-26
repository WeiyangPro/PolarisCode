//! ElyCode 的窗口：资源管理器、文档、编辑器标签页，以及
//! 将它们组织在一起的各个浮层。窗口外壳和编辑器界面来自
//! Ely GPUI Component；文件操作则仅使用 `std`。

use std::{
    collections::HashMap,
    ops::Range,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton, SegmentedControl},
    editor::{
        CodeEditor, CompletionItem, Diagnostic, EditorEvent, FileHits, FindOptions, FindWidget,
        HoverInfo, LineNumbers, Metrics, SearchPanel, SymbolKind, SymbolOutline, find_all,
    },
    forms::{
        ColorPicker, ColorSwatch, FontPicker, Highlight, Input, InputEvent, RadioCard, Slider,
        Switch, TextInput, code_highlights_with, json_highlights, syntax_of,
    },
    layout::{Scrollbar, SimpleGrid},
    motion,
    navigation::{Command, CommandPalette, EditorTab, EditorTabs, QuickOpen},
    primitives::{Backdrop, FocusScope, Icon, IconName, Severity, file_icon},
    settings::{SettingsRow, SettingsSection},
    shell::{
        ColumnShell, ResizeBorder, ShellColumn, StatusBar, StatusBarItem, WindowControls,
        drag_region,
    },
    theme::{
        ActiveTheme, ControlSize, Elevation, IconSize, Mode, Palette, Radius, TextSize, Theme,
    },
};
use gpui::{
    Animation, AnimationExt, AnyElement, AnyWindowHandle, App, AppContext as _, Axis, Bounds,
    Context, DispatchPhase, Entity, FocusHandle, Focusable, FontWeight, Hsla, KeyBinding,
    MouseButton, ObjectFit, Render, ScrollEvent, ScrollHandle, SharedString, Subscription,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowId,
    WindowOptions, actions, canvas, div, img, point, prelude::*, px, relative, size,
};
use serde_json::Value;

use crate::{
    files::{self, FileTree},
    lsp, search, settings,
    settings::{CODE_BASE_PX, EDITOR_FONT_SIZES, Settings, UI_BASE_PX, UI_FONT_SIZES},
    symbols, theme_presets,
};

/// 应用标识，由 macOS 应用包和 Linux 桌面入口共用。
pub const APP_ID: &str = "com.elycode.editor";

/// 窗口标题。
pub const TITLE: &str = "ElyCode";
/// 设置窗口的原生标题，也用来区分两个窗口的渲染分支。
const SETTINGS_TITLE: &str = "ElyCode 设置";

/// 哪个窗口 id 是独立的设置窗口；主窗口与设置窗口共用同一个 App 实体。
struct SettingsWindowMarker(WindowId);

impl gpui::Global for SettingsWindowMarker {}

/// 编辑器自身快捷键所处的按键上下文。
const CONTEXT: &str = "ElyCode";

/// 通知在状态栏中停留的时长。
const NOTICE: Duration = Duration::from_secs(5);
/// 与 ELYTerminal 相同的 90ms 光标滑动。
const CARET_GLIDE_MS: u64 = 90;

actions!(
    elycode,
    [
        SaveFile,
        SaveFileAs,
        NewFile,
        OpenFolder,
        CloseTab,
        ToggleSidebar,
        ToggleGlass,
        OpenSettings,
        QuickOpenPanel,
        CommandPalettePanel,
        FindInFile,
        ReplaceInFile,
        FindNext,
        FindPrevious,
        GoToLine,
        WorkspaceSearch,
        SymbolOutlinePanel,
        WorkspaceSymbols,
        GoToDefinition,
        Complete,
        HoverDocs,
        RestartLsp,
        QuitApp
    ]
);

/// 同一时间只能打开一个浮层。
#[derive(Default)]
enum Overlay {
    #[default]
    None,
    QuickOpen,
    Commands,
    Search,
    Outline,
    Symbols,
    Completion,
    Hover,
    Prompt(Prompt),
    CloseTab(usize),
}

/// 设置窗口左侧的栏目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsPage {
    /// 主题、玻璃、背景。
    #[default]
    Appearance,
    /// 字体、光标、滚动、语言服务。
    Editor,
}

impl SettingsPage {
    fn key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Editor => "editor",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "外观设置",
            Self::Editor => "编辑器设置",
        }
    }
}

/// 设置窗口左侧的栏目；以后加模块只需在这里加一项和对应的页面。
const SETTINGS_SECTIONS: [(SettingsPage, &str, &str, IconName); 2] = [
    (
        SettingsPage::Appearance,
        "appearance",
        "外观设置",
        IconName::Palette,
    ),
    (SettingsPage::Editor, "editor", "编辑器设置", IconName::Code),
];

/// 无需借用提示框即可读取的浮层形式。
#[derive(Clone, Copy)]
enum OverlayKind {
    QuickOpen,
    Commands,
    Search,
    Outline,
    Symbols,
    Completion,
    Hover,
    OpenFolder,
    SaveAs,
    GoToLine,
    BackgroundImage,
    CloseTab(usize),
}

/// 在窗口上方的小卡片中请求输入的路径。
struct Prompt {
    kind: PromptKind,
    input: Entity<TextInput>,
    _submit: Subscription,
}

/// 工作区搜索的状态与输入框。
struct SearchUi {
    query: Entity<TextInput>,
    open: bool,
    results: Vec<FileHits>,
    hits: usize,
    truncated: bool,
    searching: bool,
    /// 每次查询递增；后台结果回来时只接受最新代号。
    generation: u64,
    _query_changed: Subscription,
}

impl SearchUi {
    fn new(query: Entity<TextInput>, query_changed: Subscription) -> Self {
        Self {
            query,
            open: false,
            results: Vec::new(),
            hits: 0,
            truncated: false,
            searching: false,
            generation: 0,
            _query_changed: query_changed,
        }
    }
}

/// 设置页里的字体输入框。
struct AppearanceUi {
    ui_font: Entity<TextInput>,
    mono_font: Entity<TextInput>,
}

/// 当前自定义主题的名称输入框，随活动主题更换。
struct CustomThemeUi {
    id: String,
    name: Entity<TextInput>,
    _name_changed: Subscription,
}

/// 补全浮层的数据。
#[derive(Clone)]
struct LspCompletionUi {
    items: Vec<CompletionItem>,
    path: PathBuf,
    head: usize,
    word_start: usize,
}

/// 悬停文档浮层的数据。
#[derive(Clone)]
struct LspHoverUi {
    signature: SharedString,
    docs: Vec<SharedString>,
    problem: Option<(Severity, SharedString)>,
}

/// 等待打开的文件位置；行从 0 开始，列是 LSP 的 UTF-16 列。
struct LspOpen {
    path: PathBuf,
    line: u32,
    character: u32,
}

/// 已发出、等待响应的 LSP 请求。
enum LspRequest {
    Initialize,
    Completion {
        path: PathBuf,
        head: usize,
        word_start: usize,
    },
    Hover {
        path: PathBuf,
    },
    Definition {
        name: String,
    },
}

/// 光标拖尾的一个屏幕位置。
#[derive(Clone, Copy)]
struct TrailPoint {
    x: f32,
    y: f32,
    height: f32,
    /// 文档行，从 0 开始。
    line: usize,
}

/// 一次光标移动的拖尾动画。
struct CursorTrail {
    from: TrailPoint,
    to: TrailPoint,
    generation: u64,
    /// 是否跨越了不同的行。
    line_change: bool,
    /// 拖尾颜色，独立于主题当前可能被隐藏的焦点色。
    color: Hsla,
}

/// 原生光标隐藏期间，由应用绘制的平滑滑动光标。
struct CaretGlide {
    from: TrailPoint,
    to: TrailPoint,
    started: Instant,
    duration: Duration,
    generation: u64,
    color: Hsla,
}

/// 文件内查找/替换的状态与输入框。
struct FindUi {
    query: Entity<TextInput>,
    replacement: Entity<TextInput>,
    options: FindOptions,
    /// 当前匹配在 `matches` 中的位置。
    current: usize,
    /// 是否展开替换行。
    show_replace: bool,
    /// 上一次计算的匹配范围。
    matches: Vec<Range<usize>>,
    /// 正则无效时的提示。
    error: Option<SharedString>,
    /// 查找框是否打开。
    open: bool,
    _query_changed: Subscription,
}

impl FindUi {
    fn new(
        query: Entity<TextInput>,
        replacement: Entity<TextInput>,
        query_changed: Subscription,
    ) -> Self {
        Self {
            query,
            replacement,
            options: FindOptions::default(),
            current: 0,
            show_replace: false,
            matches: Vec::new(),
            error: None,
            open: false,
            _query_changed: query_changed,
        }
    }
}

/// 提示框所请求路径的用途。
#[derive(Clone, Copy)]
enum PromptKind {
    OpenFolder,
    SaveAs { doc: usize, close_after: bool },
    GoToLine,
    BackgroundImage,
}

/// 一个已打开的文档及其用于显示的编辑器。
struct Document {
    /// 文档打开期间保持稳定；标签页和文件树都使用它。
    id: SharedString,
    /// 标签页显示的名称。
    title: SharedString,
    /// 文档所在位置；未命名文档在保存前为空。
    path: Option<PathBuf>,
    /// 状态栏中显示的语言名称。
    language: SharedString,
    /// 文本编辑界面。
    editor: Entity<CodeEditor>,
    /// 上次读取或写入的文本，用于判断未保存标记。
    saved: String,
    /// 文本是否已偏离 `saved`。
    dirty: bool,
    /// 固定标签：不响应关闭按钮，直到被取消固定。
    pinned: bool,
    /// 预览标签：下一次预览会替换它，编辑或双击后转为正式标签。
    preview: bool,
    _changed: Subscription,
    _moved: Subscription,
}

/// 状态栏中的一条通知。
struct Notice {
    text: SharedString,
    error: bool,
}

/// 资源管理器的宽度状态，保存在窗口中，因此能在多次渲染间保留。
struct Width {
    collapsed: bool,
    generation: u64,
    changed: Instant,
}

/// 窗口所显示的内容及其包含的文件。
pub struct ElyCodeApp {
    focus: FocusHandle,
    settings: Settings,
    workspace: Option<PathBuf>,
    tree: Option<FileTree>,
    /// 工作区下所有文本文件的路径，均为相对路径并已排序，供快速打开使用。
    files: Vec<SharedString>,
    docs: Vec<Document>,
    active: Option<usize>,
    /// 活动文档的主光标位置，供状态栏使用。
    cursor: (usize, usize),
    untitled: usize,
    overlay: Overlay,
    find: Option<FindUi>,
    search: Option<SearchUi>,
    appearance: Option<AppearanceUi>,
    /// 工作区符号索引，按需建立；保存或切换工作区后失效。
    project_symbols: Option<Vec<symbols::ProjectSymbol>>,
    lsp: Option<lsp::Session>,
    lsp_generation: u64,
    lsp_pending: HashMap<u64, LspRequest>,
    lsp_initialized: bool,
    lsp_failed: bool,
    /// 每个已打开文件当前的诊断数量。
    lsp_problems: HashMap<PathBuf, usize>,
    completion: Option<LspCompletionUi>,
    hover: Option<LspHoverUi>,
    pending_lsp_open: Option<LspOpen>,
    /// 下一次渲染时把键盘焦点交给窗口根节点（例如悬停卡片出现时）。
    focus_root: bool,
    cursor_trail: Option<CursorTrail>,
    trail_last: Option<TrailPoint>,
    trail_generation: u64,
    /// ELYTerminal 风格的光标滑动；存在时原生光标暂时隐藏。
    caret_glide: Option<CaretGlide>,
    caret_glide_generation: u64,
    /// 平滑滚动的代号；新的滚轮事件会让旧动画停止。
    scroll_epoch: Arc<AtomicU64>,
    /// 当前设置栏目。
    settings_page: SettingsPage,
    /// 自定义主题里正在编辑的颜色槽。
    theme_slot: usize,
    /// 当前活动自定义主题的名称输入框。
    custom_theme_ui: Option<CustomThemeUi>,
    /// 主窗口句柄，设置窗口更改玻璃/背景时要同步。
    main_window: AnyWindowHandle,
    /// 设置窗口句柄；关闭后下一次打开会重建。
    settings_window: Option<AnyWindowHandle>,
    /// 设置窗口正在异步创建，避免连续点击打开两个。
    settings_opening: bool,
    /// 设置窗口自己的焦点根。
    settings_focus: FocusHandle,
    /// 当前浮层属于哪个窗口；`None` 表示主窗口。
    overlay_window: Option<AnyWindowHandle>,
    /// 系统当前的浅色/深色外观。
    system_mode: Mode,
    /// 下一次渲染是否应把焦点还给活动编辑器。
    pending_focus: bool,
    notice: Option<Notice>,
    notice_serial: u64,
    _appearance: Subscription,
}

impl ElyCodeApp {
    /// 窗口内容，可选择基于 `workspace`，并可选显示
    /// `initial_file`。
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        mut settings: Settings,
        workspace: Option<PathBuf>,
        initial_file: Option<PathBuf>,
    ) -> Self {
        if !theme_presets::valid(&settings.theme, &settings.custom_themes) {
            settings.theme = theme_presets::ELY_DARK.to_string();
        }
        let focus = cx.focus_handle();
        let settings_focus = cx.focus_handle();
        let main_window = window.window_handle();
        window.focus(&focus, cx);
        let system_mode: Mode = window.appearance().into();
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.system_mode = window.appearance().into();
            cx.notify();
        });
        apply_theme_settings(&settings, cx);
        if let Some(font) = settings.ui_font.clone() {
            Theme::update(cx, |theme| theme.font_family = font.into());
        }
        if let Some(font) = settings.mono_font.clone() {
            Theme::update(cx, |theme| theme.mono_family = font.into());
        }
        let mut app = Self {
            focus,
            settings,
            workspace: None,
            tree: None,
            files: Vec::new(),
            docs: Vec::new(),
            active: None,
            cursor: (1, 1),
            untitled: 0,
            overlay: Overlay::None,
            find: None,
            search: None,
            appearance: None,
            project_symbols: None,
            lsp: None,
            lsp_generation: 0,
            lsp_pending: HashMap::new(),
            lsp_initialized: false,
            lsp_failed: false,
            lsp_problems: HashMap::new(),
            completion: None,
            hover: None,
            pending_lsp_open: None,
            focus_root: false,
            cursor_trail: None,
            trail_last: None,
            trail_generation: 0,
            caret_glide: None,
            caret_glide_generation: 0,
            scroll_epoch: Arc::new(AtomicU64::new(0)),
            settings_page: SettingsPage::Appearance,
            theme_slot: 0,
            custom_theme_ui: None,
            main_window,
            settings_window: None,
            settings_opening: false,
            settings_focus,
            overlay_window: None,
            system_mode,
            pending_focus: false,
            notice: None,
            notice_serial: 0,
            _appearance: appearance,
        };
        if let Some(root) = workspace {
            app.load_workspace(root, true, cx);
        }
        if let Some(file) = initial_file {
            app.open_path(file, window, cx, true, false);
        }
        app
    }

    /// 绑定窗口的命令以及退出应用的命令。
    pub fn bind_keys(cx: &mut App) {
        #[cfg(target_os = "macos")]
        let bindings = vec![
            KeyBinding::new("cmd-s", SaveFile, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-s", SaveFileAs, Some(CONTEXT)),
            KeyBinding::new("cmd-n", NewFile, Some(CONTEXT)),
            KeyBinding::new("cmd-o", OpenFolder, Some(CONTEXT)),
            KeyBinding::new("cmd-w", CloseTab, Some(CONTEXT)),
            KeyBinding::new("cmd-b", ToggleSidebar, Some(CONTEXT)),
            KeyBinding::new("cmd-p", QuickOpenPanel, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-p", CommandPalettePanel, Some(CONTEXT)),
            KeyBinding::new("cmd-,", OpenSettings, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-g", ToggleGlass, Some(CONTEXT)),
            KeyBinding::new("cmd-f", FindInFile, Some(CONTEXT)),
            KeyBinding::new("cmd-alt-f", ReplaceInFile, Some(CONTEXT)),
            KeyBinding::new("cmd-g", GoToLine, Some(CONTEXT)),
            KeyBinding::new("f3", FindNext, Some(CONTEXT)),
            KeyBinding::new("shift-f3", FindPrevious, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-f", WorkspaceSearch, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-o", SymbolOutlinePanel, Some(CONTEXT)),
            KeyBinding::new("cmd-t", WorkspaceSymbols, Some(CONTEXT)),
            KeyBinding::new("f12", GoToDefinition, Some(CONTEXT)),
            KeyBinding::new("ctrl-space", Complete, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-h", HoverDocs, Some(CONTEXT)),
            KeyBinding::new("cmd-q", QuitApp, None),
        ];
        #[cfg(not(target_os = "macos"))]
        let bindings = vec![
            KeyBinding::new("ctrl-s", SaveFile, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-s", SaveFileAs, Some(CONTEXT)),
            KeyBinding::new("ctrl-n", NewFile, Some(CONTEXT)),
            KeyBinding::new("ctrl-o", OpenFolder, Some(CONTEXT)),
            KeyBinding::new("ctrl-w", CloseTab, Some(CONTEXT)),
            KeyBinding::new("ctrl-b", ToggleSidebar, Some(CONTEXT)),
            KeyBinding::new("ctrl-p", QuickOpenPanel, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-p", CommandPalettePanel, Some(CONTEXT)),
            KeyBinding::new("ctrl-,", OpenSettings, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-g", ToggleGlass, Some(CONTEXT)),
            KeyBinding::new("ctrl-f", FindInFile, Some(CONTEXT)),
            KeyBinding::new("ctrl-h", ReplaceInFile, Some(CONTEXT)),
            KeyBinding::new("ctrl-g", GoToLine, Some(CONTEXT)),
            KeyBinding::new("f3", FindNext, Some(CONTEXT)),
            KeyBinding::new("shift-f3", FindPrevious, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-f", WorkspaceSearch, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-o", SymbolOutlinePanel, Some(CONTEXT)),
            KeyBinding::new("ctrl-t", WorkspaceSymbols, Some(CONTEXT)),
            KeyBinding::new("f12", GoToDefinition, Some(CONTEXT)),
            KeyBinding::new("ctrl-space", Complete, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-h", HoverDocs, Some(CONTEXT)),
            KeyBinding::new("ctrl-q", QuitApp, None),
        ];
        cx.bind_keys(bindings);
        cx.on_action(|_: &QuitApp, cx| cx.quit());
    }

    // ---------------------------------------------------------------------
    // 文件与文档
    // ---------------------------------------------------------------------

    fn load_workspace(&mut self, root: PathBuf, quiet: bool, cx: &mut Context<Self>) {
        let root = std::path::absolute(&root).unwrap_or(root);
        if !root.is_dir() {
            log::error!("工作区：{} 不是文件夹", root.display());
            if !quiet {
                self.set_notice(format!("{} 不是文件夹", root.display()), true, cx);
            }
            return;
        }
        self.scroll_epoch.fetch_add(1, Ordering::Relaxed);
        self.files = files::scan_files(&root)
            .into_iter()
            .map(SharedString::from)
            .collect();
        self.tree = Some(FileTree::new(root.clone()));
        self.settings.last_folder = Some(root.to_string_lossy().to_string());
        let name = folder_name(&root);
        self.workspace = Some(root);
        self.project_symbols = None;
        self.lsp = None;
        self.lsp_initialized = false;
        self.lsp_failed = false;
        self.lsp_pending.clear();
        self.lsp_generation += 1;
        self.lsp_problems.clear();
        self.completion = None;
        self.hover = None;
        if let Some(search) = &mut self.search {
            search.generation += 1;
            search.results.clear();
            search.hits = 0;
            search.truncated = false;
            search.searching = false;
        }
        self.persist();
        if !quiet {
            self.set_notice(format!("已打开 {name}"), false, cx);
            cx.notify();
        }
    }

    fn open_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        quiet: bool,
        preview: bool,
    ) {
        let path = if path.is_absolute() {
            path
        } else if let Some(root) = &self.workspace {
            root.join(path)
        } else {
            match std::env::current_dir() {
                Ok(dir) => dir.join(path),
                Err(error) => {
                    log::error!("编辑器：没有当前文件夹：{error}");
                    if !quiet {
                        self.set_notice(format!("没有当前文件夹：{error}"), true, cx);
                    }
                    return;
                }
            }
        };
        let path = std::path::absolute(&path).unwrap_or(path);

        if let Some(ix) = self
            .docs
            .iter()
            .position(|doc| doc.path.as_deref() == Some(path.as_path()))
        {
            if !preview {
                self.docs[ix].preview = false;
            }
            self.activate(ix, window, cx);
            cx.notify();
            return;
        }

        if preview {
            self.close_previous_preview(cx);
        }

        let text = match files::read_text(&path) {
            Ok(text) => text,
            Err(error) => {
                log::error!("编辑器：{}：{error}", path.display());
                if !quiet {
                    self.set_notice(format!("{}：{error}", path.display()), true, cx);
                }
                return;
            }
        };
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".to_string())
            .into();
        let id: SharedString = self.doc_id_for(&path).into();
        let language: SharedString = language_label(&path).into();
        let path_text = path.to_string_lossy().to_string();
        let syntax = syntax_of(&path_text);
        let is_json = extension_is(&path, "json");
        let scale = self.editor_scale_for_px(cx);
        let initial = text.clone();
        let label = language.clone();
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(initial, window, cx)
                .language(label)
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .sticky_scroll()
                .rainbow_brackets();
            editor = if is_json {
                editor.highlighter(|line, cx| json_highlights(line, cx))
            } else if let Some(syntax) = syntax {
                editor.highlighter(move |line, cx| code_highlights_with(line, syntax, cx))
            } else {
                editor.highlighter(no_highlights)
            };
            editor.set_scale(scale, cx);
            editor
        });
        let (changed, moved) = self.watch_editor(&editor, cx);
        self.docs.push(Document {
            id,
            title: title.clone(),
            path: Some(path.clone()),
            language,
            editor,
            saved: text,
            dirty: false,
            pinned: false,
            preview,
            _changed: changed,
            _moved: moved,
        });
        let ix = self.docs.len() - 1;
        self.activate(ix, window, cx);
        self.remember_recent(&path);
        self.persist();
        if !quiet {
            let language = self.docs[ix].language.clone();
            let text = self.docs[ix].editor.read(cx).text().to_string();
            self.lsp_open_document(&path, language.as_ref(), &text, cx);
            self.set_notice(format!("已打开 {title}"), false, cx);
            cx.notify();
        }
    }

    fn watch_editor(
        &mut self,
        editor: &Entity<CodeEditor>,
        cx: &mut Context<Self>,
    ) -> (Subscription, Subscription) {
        let changed = cx.subscribe(editor, |this, editor, event: &EditorEvent, cx| {
            if *event == EditorEvent::Changed {
                this.document_changed(&editor, cx);
            }
        });
        let moved = cx.observe(editor, |this, editor, cx| {
            let id = editor.entity_id();
            if let Some(ix) = this
                .docs
                .iter()
                .position(|doc| doc.editor.entity_id() == id)
            {
                if this.active == Some(ix) {
                    let (position, metrics, top_line, single) = {
                        let editor = editor.read(cx);
                        (
                            editor.position(),
                            editor.metrics(),
                            editor.top_line(),
                            editor.selections().len() == 1,
                        )
                    };
                    let animate = this.cursor != position;
                    if animate {
                        this.cursor = position;
                    }
                    let had_trail = this.cursor_trail.is_some();
                    let had_glide = this.caret_glide.is_some();
                    this.capture_caret(position, metrics, top_line, animate, single, cx);
                    if animate
                        || (had_trail && this.cursor_trail.is_none())
                        || (had_glide && this.caret_glide.is_none())
                    {
                        cx.notify();
                    }
                }
            }
        });
        (changed, moved)
    }

    /// 记录光标位置；邻近移动时生成 ELYTerminal 风格的滑动光标和拖尾。
    fn capture_caret(
        &mut self,
        position: (usize, usize),
        metrics: Metrics,
        top_line: Option<usize>,
        animate: bool,
        single: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(point) = caret_point(position, metrics, top_line) else {
            return;
        };
        let previous = self.trail_last;
        self.trail_last = Some(point);
        if !animate {
            return;
        }
        let Some(previous) = previous else {
            self.cursor_trail = None;
            self.caret_glide = None;
            return;
        };
        let moved_line = previous.line != point.line;
        let moved = (previous.x - point.x).abs() + (previous.y - point.y).abs() > 0.5;
        let near = point.line.abs_diff(previous.line) <= 8 && (previous.x - point.x).abs() <= 480.0;
        if !moved || !near {
            self.cursor_trail = None;
            self.caret_glide = None;
            return;
        }
        let reduced = cx.theme().reduced_motion;
        let now = Instant::now();
        let from = if self.settings.cursor_glide {
            self.glide_at(now).unwrap_or(previous)
        } else {
            previous
        };
        let color = cx.theme().palette().focus;
        if self.settings.cursor_glide && single && !reduced {
            let duration = motion::duration(Duration::from_millis(CARET_GLIDE_MS), cx);
            if !duration.is_zero() {
                self.caret_glide_generation += 1;
                let generation = self.caret_glide_generation;
                log::debug!(
                    "光标滑动：({:.1}, {:.1}) -> ({:.1}, {:.1})",
                    from.x,
                    from.y,
                    point.x,
                    point.y
                );
                self.caret_glide = Some(CaretGlide {
                    from,
                    to: point,
                    started: now,
                    duration,
                    generation,
                    color,
                });
                let clear_after = duration + Duration::from_millis(20);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(clear_after).await;
                    let _ = this.update(cx, |this, cx| {
                        if this
                            .caret_glide
                            .as_ref()
                            .is_some_and(|glide| glide.generation == generation)
                        {
                            this.caret_glide = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        } else {
            self.caret_glide = None;
        }
        if self.settings.cursor_trail && !reduced {
            self.trail_generation += 1;
            let generation = self.trail_generation;
            log::debug!(
                "光标拖尾：({:.1}, {:.1}) -> ({:.1}, {:.1})，换行={moved_line}",
                from.x,
                from.y,
                point.x,
                point.y
            );
            self.cursor_trail = Some(CursorTrail {
                from,
                to: point,
                generation,
                line_change: moved_line,
                color,
            });
            let duration = motion::duration(
                Duration::from_millis(if moved_line { 240 } else { 150 }),
                cx,
            );
            let clear_after = duration + Duration::from_millis(120);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(clear_after).await;
                let _ = this.update(cx, |this, cx| {
                    if this
                        .cursor_trail
                        .as_ref()
                        .is_some_and(|trail| trail.generation == generation)
                    {
                        this.cursor_trail = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.cursor_trail = None;
        }
    }

    /// 当前胶滑光标画到哪了；没有滑动时返回 `None`。
    fn glide_at(&self, now: Instant) -> Option<TrailPoint> {
        let glide = self.caret_glide.as_ref()?;
        let span = glide.duration.as_secs_f32();
        if span <= 0.0 {
            return Some(glide.to);
        }
        let t = (now.saturating_duration_since(glide.started).as_secs_f32() / span).clamp(0.0, 1.0);
        let e = t * t * (3.0 - 2.0 * t);
        Some(TrailPoint {
            x: glide.from.x + (glide.to.x - glide.from.x) * e,
            y: glide.from.y + (glide.to.y - glide.from.y) * e,
            height: glide.from.height + (glide.to.height - glide.from.height) * e,
            line: glide.to.line,
        })
    }

    /// 原生光标隐藏时，由应用绘制的滑动光标。
    fn caret_glide_element(&self, cx: &App) -> Option<AnyElement> {
        if !self.settings.cursor_glide || cx.theme().reduced_motion {
            return None;
        }
        let glide = self.caret_glide.as_ref()?;
        let (from, to, generation, color, duration) = (
            glide.from,
            glide.to,
            glide.generation,
            glide.color,
            glide.duration,
        );
        Some(
            div()
                .absolute()
                .left(px(from.x))
                .top(px(from.y))
                .w(px(2.5))
                .h(px(from.height))
                .rounded_full()
                .bg(color)
                .with_animation(
                    ("caret-glide", generation),
                    Animation::new(duration).with_easing(|t| t * t * (3.0 - 2.0 * t)),
                    move |bar, t| {
                        bar.left(px(from.x + (to.x - from.x) * t))
                            .top(px(from.y + (to.y - from.y) * t))
                            .h(px(from.height + (to.height - from.height) * t))
                    },
                )
                .into_any_element(),
        )
    }

    /// 光标拖尾：旧位置淡出，慢速光晕追尾，快速光晕滑入，目标位置闪一下。
    fn cursor_trail_element(&self, cx: &App) -> Option<AnyElement> {
        if !self.settings.cursor_trail || cx.theme().reduced_motion {
            return None;
        }
        let trail = self.cursor_trail.as_ref()?;
        let (from, to, generation, line_change, color) = (
            trail.from,
            trail.to,
            trail.generation,
            trail.line_change,
            trail.color,
        );
        let duration = motion::duration(
            Duration::from_millis(if line_change { 240 } else { 150 }),
            cx,
        );
        let fade_duration = duration + Duration::from_millis(80);
        let x_at = move |t: f32| from.x + (to.x - from.x) * t;
        let old = div()
            .absolute()
            .left(px(from.x))
            .top(px(from.y))
            .w(px(5.0))
            .h(px(from.height))
            .rounded_full()
            .bg(color.opacity(0.3))
            .with_animation(
                ("cursor-old", generation),
                Animation::new(fade_duration).with_easing(motion::ease_out_cubic),
                move |bar, t| bar.opacity(0.3 * (1.0 - t)),
            );
        let tail_linear = div()
            .absolute()
            .left(px(from.x))
            .top(px(from.y))
            .w(px(4.0))
            .h(px(from.height))
            .rounded_full()
            .bg(color.opacity(0.35))
            .with_animation(
                ("cursor-trail-linear", generation),
                Animation::new(duration).with_easing(|t| t),
                move |bar, t| {
                    bar.left(px(x_at(t)))
                        .top(px(from.y + (to.y - from.y) * t))
                        .opacity(0.35 * (1.0 - t))
                },
            );
        let tail_slow = div()
            .absolute()
            .left(px(from.x))
            .top(px(from.y))
            .w(px(5.0))
            .h(px(from.height))
            .rounded_full()
            .bg(color.opacity(0.25))
            .with_animation(
                ("cursor-trail-slow", generation),
                Animation::new(duration).with_easing(move |t| t * t),
                move |bar, t| {
                    bar.left(px(x_at(t)))
                        .top(px(from.y + (to.y - from.y) * t))
                        .opacity(0.22 * (1.0 - t))
                },
            );
        let tail_late = div()
            .absolute()
            .left(px(from.x))
            .top(px(from.y))
            .w(px(6.0))
            .h(px(from.height))
            .rounded_full()
            .bg(color.opacity(0.18))
            .with_animation(
                ("cursor-trail-late", generation),
                Animation::new(duration).with_easing(move |t| t * t * t),
                move |bar, t| {
                    bar.left(px(x_at(t)))
                        .top(px(from.y + (to.y - from.y) * t))
                        .opacity(0.14 * (1.0 - t))
                },
            );
        let fast = div()
            .absolute()
            .left(px(from.x))
            .top(px(from.y))
            .w(px(4.0))
            .h(px(from.height))
            .rounded_full()
            .bg(color.opacity(0.9))
            .with_animation(
                ("cursor-trail", generation),
                Animation::new(duration).with_easing(motion::ease_out_cubic),
                move |bar, t| {
                    bar.left(px(x_at(t)))
                        .top(px(from.y + (to.y - from.y) * t))
                        .opacity(0.9 * (1.0 - t * t))
                },
            );
        let landing = div()
            .absolute()
            .left(px(to.x))
            .top(px(to.y))
            .w(px(6.0))
            .h(px(to.height))
            .rounded_full()
            .bg(color.opacity(0.4))
            .with_animation(
                ("cursor-landing", generation),
                Animation::new(fade_duration).with_easing(motion::ease_out_cubic),
                move |bar, t| bar.opacity(0.3 * (1.0 - t)),
            );
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .children([
                    old.into_any_element(),
                    tail_linear.into_any_element(),
                    tail_slow.into_any_element(),
                    tail_late.into_any_element(),
                    fast.into_any_element(),
                    landing.into_any_element(),
                ])
                .into_any_element(),
        )
    }

    fn document_changed(&mut self, editor: &Entity<CodeEditor>, cx: &mut Context<Self>) {
        let id = editor.entity_id();
        let Some(ix) = self
            .docs
            .iter()
            .position(|doc| doc.editor.entity_id() == id)
        else {
            return;
        };
        let dirty = editor.read(cx).text() != self.docs[ix].saved;
        if self.docs[ix].dirty != dirty {
            self.docs[ix].dirty = dirty;
        }
        // 预览标签一旦被编辑，就转为正式标签，避免下一次预览把它替换掉。
        if dirty && self.docs[ix].preview {
            self.docs[ix].preview = false;
        }
        let path = self.docs[ix].path.clone();
        let language = self.docs[ix].language.clone();
        let text = editor.read(cx).text().to_string();
        if let Some(path) = path {
            self.lsp_change_document(&path, language.as_ref(), &text, cx);
        }
        cx.notify();
    }

    /// 关掉上一个未修改的预览标签；已修改的预览标签转为正式标签。
    fn close_previous_preview(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.docs.iter().position(|doc| doc.preview) else {
            return;
        };
        if self.docs[ix].dirty {
            self.docs[ix].preview = false;
            return;
        }
        if let Some(path) = self.docs[ix].path.clone() {
            self.lsp_close_document(&path);
        }
        self.docs.remove(ix);
        self.active = match self.active {
            Some(active) if active > ix => Some(active - 1),
            Some(active) if active == ix => None,
            other => other,
        };
        cx.notify();
    }

    /// 把指定标签转为正式标签。
    fn promote_doc(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|doc| doc.id == *id) {
            if self.docs[ix].preview {
                self.docs[ix].preview = false;
                cx.notify();
            }
        }
    }

    /// 取消固定指定标签。
    fn unpin_doc(&mut self, id: &SharedString, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|doc| doc.id == *id) {
            if self.docs[ix].pinned {
                self.docs[ix].pinned = false;
                cx.notify();
            }
        }
    }

    /// 固定或取消固定当前标签。固定会同时取消预览状态。
    fn toggle_active_pin(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_notice("没有打开的标签页", false, cx);
            return;
        };
        let pinned = !self.docs[ix].pinned;
        self.docs[ix].pinned = pinned;
        if pinned {
            self.docs[ix].preview = false;
        }
        let word = if pinned {
            "已固定当前标签"
        } else {
            "已取消固定当前标签"
        };
        self.set_notice(word, false, cx);
        cx.notify();
    }

    /// 把当前标签转为预览标签；下一次预览打开时会替换它。
    fn preview_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_notice("没有打开的标签页", false, cx);
            return;
        };
        if self.docs[ix].dirty {
            self.set_notice("有未保存修改的标签不能转为预览", true, cx);
            return;
        }
        self.docs[ix].preview = true;
        self.docs[ix].pinned = false;
        self.set_notice("当前标签已转为预览", false, cx);
        cx.notify();
    }

    /// 拖拽重排标签，保持当前活动文档不变。
    fn reorder_doc(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.docs.len() || to >= self.docs.len() || from == to {
            return;
        }
        let active_id = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.id.clone());
        let doc = self.docs.remove(from);
        let to = to.min(self.docs.len());
        self.docs.insert(to, doc);
        self.active = active_id.and_then(|id| self.docs.iter().position(|doc| doc.id == id));
        cx.notify();
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        let n = self.untitled;
        let title: SharedString = format!("未命名-{n}").into();
        let id: SharedString = format!("untitled-{n}").into();
        let scale = self.editor_scale_for_px(cx);
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(String::new(), window, cx)
                .language("Plain Text")
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .sticky_scroll()
                .rainbow_brackets()
                .highlighter(no_highlights);
            editor.set_scale(scale, cx);
            editor
        });
        let (changed, moved) = self.watch_editor(&editor, cx);
        self.docs.push(Document {
            id,
            title,
            path: None,
            language: "Plain Text".into(),
            editor,
            saved: String::new(),
            dirty: false,
            pinned: false,
            preview: false,
            _changed: changed,
            _moved: moved,
        });
        let ix = self.docs.len() - 1;
        self.overlay = Overlay::None;
        self.activate(ix, window, cx);
        cx.notify();
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        self.active = Some(ix);
        self.scroll_epoch.fetch_add(1, Ordering::Relaxed);
        self.cursor = self.docs[ix].editor.read(cx).position();
        // 切标签/首次布局时度量还不可靠；先不留下拖尾起点，等真正移动光标再记录。
        self.cursor_trail = None;
        self.trail_last = None;
        self.caret_glide = None;
        self.caret_glide_generation += 1;
        let focus = self.docs[ix].editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn select_doc(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|doc| doc.id == *id) {
            self.activate(ix, window, cx);
            cx.notify();
        }
    }

    fn close_doc_id(&mut self, id: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|doc| doc.id == *id) {
            self.request_close(ix, window, cx);
        }
    }

    fn request_close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        if self.docs[ix].pinned {
            self.set_notice("固定的标签页不能关闭，请先取消固定", false, cx);
            return;
        }
        if self.docs[ix].dirty {
            self.overlay = Overlay::CloseTab(ix);
            window.focus(&self.focus, cx);
            cx.notify();
        } else {
            self.close_now(ix, Some(window), cx);
        }
    }

    fn close_now(&mut self, ix: usize, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.scroll_epoch.fetch_add(1, Ordering::Relaxed);
        if ix >= self.docs.len() {
            return;
        }
        if let Some(path) = self.docs[ix].path.clone() {
            self.lsp_close_document(&path);
        }
        self.docs.remove(ix);
        self.active = match self.active {
            Some(active) if active > ix => Some(active - 1),
            Some(active) if active == ix => {
                if self.docs.is_empty() {
                    None
                } else {
                    Some(ix.min(self.docs.len() - 1))
                }
            }
            other => other,
        };
        match self.active {
            Some(at) => {
                self.cursor = self.docs[at].editor.read(cx).position();
                if let Some(window) = window {
                    let focus = self.docs[at].editor.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                    self.pending_focus = false;
                } else {
                    self.pending_focus = true;
                }
            }
            None => {
                self.cursor = (1, 1);
                self.cursor_trail = None;
                self.trail_last = None;
                self.caret_glide = None;
                self.pending_focus = true;
            }
        }
        self.overlay = Overlay::None;
        cx.notify();
    }

    fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active {
            Some(ix) if self.docs[ix].path.is_some() => {
                self.save_doc(ix, cx);
            }
            Some(ix) => self.save_as_prompt(ix, false, window, cx),
            None => self.set_notice("没有打开的文件", false, cx),
        }
    }

    fn save_as_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active {
            Some(ix) => self.save_as_prompt(ix, false, window, cx),
            None => self.set_notice("没有打开的文件", false, cx),
        }
    }

    fn save_doc(&mut self, ix: usize, cx: &mut Context<Self>) -> bool {
        let Some(path) = self.docs.get(ix).and_then(|doc| doc.path.clone()) else {
            return false;
        };
        let text = self.docs[ix].editor.read(cx).text().to_string();
        match std::fs::write(&path, &text) {
            Ok(()) => {
                let title = {
                    let doc = &mut self.docs[ix];
                    doc.saved = text;
                    doc.dirty = false;
                    doc.title.clone()
                };
                self.remember_recent(&path);
                self.persist();
                self.project_symbols = None;
                if let Some(session) = &mut self.lsp {
                    let _ = session.did_save(&path);
                }
                self.set_notice(format!("已保存 {title}"), false, cx);
                cx.notify();
                true
            }
            Err(error) => {
                self.set_notice(format!("无法保存 {}：{error}", path.display()), true, cx);
                false
            }
        }
    }

    fn save_as_prompt(
        &mut self,
        ix: usize,
        close_after: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = self
            .docs
            .get(ix)
            .and_then(|doc| doc.path.as_ref())
            .map(|path| path.to_string_lossy().to_string())
            .or_else(|| {
                self.workspace
                    .as_ref()
                    .map(|root| root.join("untitled.txt").to_string_lossy().to_string())
                    .or_else(|| {
                        std::env::current_dir()
                            .ok()
                            .map(|dir| dir.join("untitled.txt").to_string_lossy().to_string())
                    })
            })
            .unwrap_or_default();
        self.open_prompt(
            PromptKind::SaveAs {
                doc: ix,
                close_after,
            },
            initial,
            "文件路径",
            window,
            cx,
        );
    }

    fn save_then_close(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            self.overlay = Overlay::None;
            cx.notify();
            return;
        }
        if self.docs[ix].path.is_some() {
            if self.save_doc(ix, cx) {
                self.close_now(ix, Some(window), cx);
            }
        } else {
            self.save_as_prompt(ix, true, window, cx);
        }
    }

    fn write_doc_as(
        &mut self,
        ix: usize,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if ix >= self.docs.len() {
            return Err("标签页已关闭，无法保存".to_string());
        }
        let text = self.docs[ix].editor.read(cx).text().to_string();
        let old_path = self.docs[ix].path.clone();
        let lsp_text = text.clone();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("无法创建 {}：{error}", parent.display()))?;
        }
        std::fs::write(&path, &text)
            .map_err(|error| format!("无法写入 {}：{error}", path.display()))?;
        let path = std::path::absolute(&path).unwrap_or(path);
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".to_string())
            .into();
        let id: SharedString = self.doc_id_for(&path).into();
        let language: SharedString = language_label(&path).into();
        {
            let doc = &mut self.docs[ix];
            doc.id = id;
            doc.title = title.clone();
            doc.path = Some(path.clone());
            doc.language = language.clone();
            doc.saved = text;
            doc.dirty = false;
        }
        if old_path.as_deref().is_some_and(|old| old != path.as_path()) {
            if let Some(old) = old_path {
                self.lsp_close_document(&old);
            }
        }
        self.lsp_open_document(&path, language.as_ref(), &lsp_text, cx);
        self.refresh_index();
        self.remember_recent(&path);
        self.persist();
        self.project_symbols = None;
        self.set_notice(format!("已保存 {title}"), false, cx);
        Ok(())
    }

    fn open_prompt(
        &mut self,
        kind: PromptKind,
        initial: String,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder(placeholder);
            input.set_text(initial, cx);
            input
        });
        let submit = cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if *event == InputEvent::Submit {
                let text = input.read(cx).text().to_string();
                this.submit_prompt(text, cx);
            }
        });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        self.overlay_window = Some(window.window_handle());
        self.overlay = Overlay::Prompt(Prompt {
            kind,
            input,
            _submit: submit,
        });
        cx.notify();
    }

    fn open_folder_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = self
            .workspace
            .as_ref()
            .map(|root| root.to_string_lossy().to_string())
            .or_else(|| self.settings.last_folder.clone())
            .unwrap_or_default();
        self.open_prompt(PromptKind::OpenFolder, initial, "文件夹路径", window, cx);
    }

    fn submit_prompt(&mut self, text: String, cx: &mut Context<Self>) {
        let overlay = std::mem::take(&mut self.overlay);
        let prompt = match overlay {
            Overlay::Prompt(prompt) => prompt,
            other => {
                self.overlay = other;
                return;
            }
        };
        let kind = prompt.kind;
        match kind {
            PromptKind::OpenFolder => {
                self.overlay = Overlay::None;
                match files::resolve(self.workspace.as_deref(), &text) {
                    Ok(path) if path.is_dir() => self.load_workspace(path, false, cx),
                    Ok(path) => self.set_notice(format!("{} 不是文件夹", path.display()), true, cx),
                    Err(error) => self.set_notice(error, true, cx),
                }
            }
            PromptKind::SaveAs { doc, close_after } => {
                self.overlay = Overlay::None;
                match files::resolve(self.workspace.as_deref(), &text) {
                    Ok(path) => match self.write_doc_as(doc, path, cx) {
                        Ok(()) => {
                            if close_after {
                                self.close_now(doc, None, cx);
                            }
                        }
                        Err(error) => self.set_notice(error, true, cx),
                    },
                    Err(error) => self.set_notice(error, true, cx),
                }
            }
            PromptKind::GoToLine => {
                self.overlay = Overlay::None;
                self.jump_to_line(&text, cx);
            }
            PromptKind::BackgroundImage => {
                self.overlay = Overlay::None;
                match files::resolve(self.workspace.as_deref(), &text) {
                    Ok(path) if path.is_file() => {
                        self.set_wallpaper_path(Some(path), cx);
                        self.set_notice("已设置背景图片", false, cx);
                    }
                    Ok(path) => {
                        self.set_notice(format!("{} 不是图片文件", path.display()), true, cx)
                    }
                    Err(error) => self.set_notice(error, true, cx),
                }
            }
        }
        let belongs_to_main =
            self.overlay_window.is_none() || self.overlay_window == Some(self.main_window);
        self.overlay_window = None;
        self.pending_focus = belongs_to_main;
        cx.notify();
    }

    fn open_relative(&mut self, path: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let path = PathBuf::from(path.to_string());
        if path.is_absolute() {
            self.open_path(path, window, cx, false, true);
        } else if let Some(root) = &self.workspace {
            self.open_path(root.join(path), window, cx, false, true);
        } else {
            self.set_notice("请先打开一个文件夹", false, cx);
        }
    }

    fn tree_click(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_dir {
            if let Some(tree) = &mut self.tree {
                tree.toggle(&path);
            }
            cx.notify();
        } else {
            self.open_path(path, window, cx, false, true);
        }
    }

    fn doc_id_for(&self, path: &Path) -> String {
        match &self.workspace {
            Some(root) if path.starts_with(root) => files::relative_path(root, path),
            _ => path.to_string_lossy().replace('\\', "/"),
        }
    }

    fn refresh_index(&mut self) {
        if let Some(root) = &self.workspace {
            self.files = files::scan_files(root)
                .into_iter()
                .map(SharedString::from)
                .collect();
        }
        if let Some(tree) = &mut self.tree {
            tree.refresh();
        }
        self.project_symbols = None;
    }

    fn remember_recent(&mut self, path: &Path) {
        let text = path.to_string_lossy().to_string();
        self.settings.recent_files.retain(|recent| recent != &text);
        self.settings.recent_files.insert(0, text);
        self.settings.recent_files.truncate(20);
    }

    fn quick_paths(&self) -> Vec<SharedString> {
        let mut paths = self.files.clone();
        if let Some(root) = &self.workspace {
            for recent in &self.settings.recent_files {
                let path = Path::new(recent);
                if path.starts_with(root) {
                    let relative = SharedString::from(files::relative_path(root, path));
                    if !paths.contains(&relative) {
                        paths.insert(0, relative);
                    }
                }
            }
        }
        paths
    }

    fn recent_paths(&self) -> Vec<SharedString> {
        let Some(root) = &self.workspace else {
            return Vec::new();
        };
        self.settings
            .recent_files
            .iter()
            .filter_map(|recent| {
                let path = Path::new(recent);
                path.starts_with(root)
                    .then(|| SharedString::from(files::relative_path(root, path)))
            })
            .collect()
    }

    // ---------------------------------------------------------------------
    // 外观与命令
    // ---------------------------------------------------------------------

    /// 是否有可用的背景图片。
    fn has_wallpaper(&self) -> bool {
        self.settings
            .background_image
            .as_deref()
            .is_some_and(|path| Path::new(path).is_file())
    }

    /// 窗口是否使用透明/玻璃外观：开启玻璃或有背景图片。
    fn translucent(&self) -> bool {
        self.settings.glass || self.has_wallpaper()
    }

    fn background(&self) -> WindowBackgroundAppearance {
        if self.settings.glass {
            WindowBackgroundAppearance::Blurred
        } else if self.has_wallpaper() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }

    /// 让编辑区、标签页和状态栏也参与玻璃效果。
    ///
    /// Ely 组件直接读取主题里的 `surface` / `sunken` / `bg`，所以这里改的是
    /// 当前显示的颜色本身；不做乘法，每次渲染都用固定透明度覆盖，避免越叠越淡。
    fn apply_glass_tokens(&self, cx: &mut Context<Self>) {
        let alpha = if self.translucent() {
            (0.52 + 0.34 * self.settings.background_opacity).clamp(0.55, 0.88)
        } else {
            1.0
        };
        let overlay_alpha = alpha.max(0.94);
        let colors = &mut cx.global_mut::<Theme>().colors;
        colors.bg.a = alpha;
        colors.surface.a = alpha;
        colors.sunken.a = alpha;
        colors.hover.a = alpha;
        colors.active.a = alpha;
        colors.overlay.a = overlay_alpha;
    }

    /// 滑动光标期间临时把原生光标颜色透明；滑动结束后恢复。
    fn apply_caret_visibility(&self, cx: &mut Context<Self>) {
        let focus = cx.theme().palette().focus;
        let hidden = self.settings.cursor_glide && self.caret_glide.is_some();
        let colors = &mut cx.global_mut::<Theme>().colors;
        colors.focus.a = if hidden { 0.0 } else { focus.a };
    }

    /// 主窗口和设置窗口都应用同一个背景模式。
    ///
    /// 当前窗口立即更新；其他窗口放到 effect cycle 末尾，避免在设置窗口自己的
    /// 事件回调里再次更新同一个窗口。
    fn apply_window_backgrounds(&self, current: Option<&mut Window>, cx: &mut Context<Self>) {
        let appearance = self.background();
        if let Some(window) = current {
            window.set_background_appearance(appearance);
        }
        let main = self.main_window;
        let settings = self.settings_window;
        let app = cx.entity();
        cx.defer(move |cx| {
            let _ = app.update(cx, |app, cx| {
                let appearance = app.background();
                let _ = main.update(cx, |_, window, _| {
                    window.set_background_appearance(appearance);
                });
                if let Some(settings) = settings {
                    let _ = settings.update(cx, |_, window, _| {
                        window.set_background_appearance(appearance);
                    });
                }
            });
        });
    }

    fn set_glass(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.glass = on;
        self.apply_window_backgrounds(Some(window), cx);
        self.persist();
        cx.notify();
    }

    /// 设置或清除背景图片路径。
    fn set_wallpaper_path(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.settings.background_image = path.map(|path| path.to_string_lossy().to_string());
        self.apply_window_backgrounds(None, cx);
        self.persist();
        cx.notify();
    }

    /// 设置或清除背景图片，并同步窗口透明模式。
    fn set_background_image(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_wallpaper_path(path, cx);
        self.apply_window_backgrounds(Some(window), cx);
    }

    /// 背景图片层；没有设置或文件不存在时不画。
    fn wallpaper(&self) -> Option<AnyElement> {
        let path = self.settings.background_image.as_ref()?;
        let path = PathBuf::from(path);
        if !path.is_file() {
            return None;
        }
        Some(
            img(path)
                .id("elycode-wallpaper")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Cover)
                .opacity(self.settings.background_opacity)
                .into_any_element(),
        )
    }

    fn set_sidebar(&mut self, open: bool, cx: &mut Context<Self>) {
        self.settings.sidebar = open;
        self.persist();
        cx.notify();
    }

    /// 打开或关闭语言服务器；关闭时清掉诊断并结束进程。
    fn set_lsp_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.lsp_enabled = on;
        if !on {
            self.lsp = None;
            self.lsp_initialized = false;
            self.lsp_pending.clear();
            self.lsp_generation += 1;
            let paths: Vec<PathBuf> = self.lsp_problems.keys().cloned().collect();
            for path in &paths {
                if let Some(ix) = self
                    .docs
                    .iter()
                    .position(|doc| doc.path.as_deref() == Some(path.as_path()))
                {
                    let editor = self.docs[ix].editor.clone();
                    editor.update(cx, |editor, cx| editor.set_diagnostics(Vec::new(), cx));
                }
            }
            self.lsp_problems.clear();
            self.completion = None;
            self.hover = None;
            if self.overlay_is_lsp_panel() {
                self.overlay = Overlay::None;
            }
        }
        self.persist();
        cx.notify();
    }

    /// 当前生效的主题 id。
    fn active_theme_id(&self) -> String {
        self.settings.theme.clone()
    }

    /// 把实际生效的主题装进 Ely；模式由主题自己的明暗决定。
    fn apply_active_theme(&mut self, cx: &mut Context<Self>) {
        let id = self.active_theme_id();
        if let Some(theme) = theme_presets::find_any(&id, &self.settings.custom_themes) {
            let mode = theme_presets::mode_of(&theme);
            Theme::set_palette(mode, Some(theme.palette), cx);
            Theme::set_mode(mode, cx);
        }
    }

    /// 选择一套主题。
    fn select_theme(&mut self, id: &str, cx: &mut Context<Self>) {
        if !theme_presets::valid(id, &self.settings.custom_themes) {
            return;
        }
        self.settings.theme = id.to_string();
        self.custom_theme_ui = None;
        self.apply_active_theme(cx);
        self.persist();
        cx.notify();
    }

    /// 新建一个 Ely Dark 的副本并立即生效。
    fn add_custom_theme(&mut self, cx: &mut Context<Self>) {
        let taken = self.settings.custom_themes.clone();
        let mut made = theme_presets::CustomTheme::from_ely_dark(&taken, String::new());
        let number = made
            .id
            .trim_start_matches(theme_presets::CUSTOM_PREFIX)
            .to_string();
        made.name = format!("自定义主题 {number}");
        let id = made.id.clone();
        self.settings.custom_themes.push(made);
        self.settings.theme = id;
        self.custom_theme_ui = None;
        self.apply_active_theme(cx);
        self.persist();
        cx.notify();
    }

    /// 删除自定义主题；使用它的主题回到 Ely Dark。
    fn delete_custom_theme(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings.custom_themes.retain(|theme| theme.id != id);
        if self.settings.theme == id {
            self.settings.theme = theme_presets::ELY_DARK.to_string();
        }
        self.custom_theme_ui = None;
        self.apply_active_theme(cx);
        self.persist();
        cx.notify();
    }

    /// 活动主题是自定义主题时，维护名称输入框。
    fn ensure_custom_theme_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_theme_id();
        let custom = self
            .settings
            .custom_themes
            .iter()
            .find(|theme| theme.id == active);
        let wanted = custom.map(|theme| theme.id.clone());
        if self.custom_theme_ui.as_ref().map(|ui| ui.id.clone()) == wanted {
            return;
        }
        let Some(custom) = custom.cloned() else {
            self.custom_theme_ui = None;
            return;
        };
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder("主题名称");
            input.set_text(custom.name.clone(), cx);
            input
        });
        let id = custom.id.clone();
        let named = cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
            if *event != InputEvent::Changed {
                return;
            }
            let name = input.read(cx).text().trim().to_string();
            if name.is_empty() {
                return;
            }
            if let Some(theme) = this
                .settings
                .custom_themes
                .iter_mut()
                .find(|theme| theme.id == id)
            {
                theme.name = name;
                this.persist();
                cx.notify();
            }
        });
        self.custom_theme_ui = Some(CustomThemeUi {
            id: custom.id,
            name: input,
            _name_changed: named,
        });
        self.theme_slot = 0;
    }

    /// 修改当前活动自定义主题的某个槽位。
    fn set_custom_theme_color(&mut self, slot: usize, color: gpui::Hsla, cx: &mut Context<Self>) {
        let id = self.active_theme_id();
        if let Some(theme) = self
            .settings
            .custom_themes
            .iter_mut()
            .find(|theme| theme.id == id)
        {
            theme.set(slot, color);
        }
        self.apply_active_theme(cx);
        self.persist();
        cx.notify();
    }

    /// 打开文件内查找；`show_replace` 为真时同时展开替换行。
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>, show_replace: bool) {
        if self.active.is_none() {
            self.set_notice("没有打开的文档", false, cx);
            return;
        }
        if self.find.is_none() {
            let query = cx.new(|cx| TextInput::new(window, cx).placeholder("查找").label("查找"));
            let replacement = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder("替换为")
                    .label("替换为")
            });
            let query_changed = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                if *event == InputEvent::Changed {
                    if let Some(find) = &mut this.find {
                        find.current = 0;
                    }
                    cx.notify();
                }
            });
            self.find = Some(FindUi::new(query, replacement, query_changed));
        }
        if let Some(find) = &mut self.find {
            find.open = true;
            find.show_replace = show_replace;
        }
        let focus = self
            .find
            .as_ref()
            .expect("查找框刚创建")
            .query
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        cx.notify();
    }

    /// 关闭查找框，并清掉编辑器里的匹配底色。
    fn close_find(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.open = false;
            find.matches.clear();
            find.error = None;
        }
        if let Some(editor) = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.editor.clone())
        {
            editor.update(cx, |editor, cx| editor.set_backgrounds(Vec::new(), cx));
        }
        self.pending_focus = true;
        cx.notify();
    }

    /// 在匹配之间前进或后退。
    fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else {
            return;
        };
        if !find.open || find.matches.is_empty() {
            return;
        }
        let total = find.matches.len();
        find.current = if forward {
            (find.current + 1) % total
        } else {
            (find.current + total - 1) % total
        };
        cx.notify();
    }

    /// 选项变化后从第一个匹配重新开始。
    fn find_options_changed(&mut self, options: FindOptions, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.options = options;
            find.current = 0;
            cx.notify();
        }
    }

    /// 替换当前匹配或全部匹配。
    fn find_replace(&mut self, all: bool, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_ref() else {
            return;
        };
        if !find.open {
            return;
        }
        let query = find.query.read(cx).text().to_string();
        let replacement = find.replacement.read(cx).text().to_string();
        let options = find.options;
        let current = find.current;
        let Some(ix) = self.active else {
            return;
        };
        let editor = self.docs[ix].editor.clone();
        let text = editor.read(cx).text().to_string();
        let Ok(ranges) = find_all(&text, &query, options) else {
            return;
        };
        if ranges.is_empty() {
            return;
        }
        let edits: Vec<(Range<usize>, String)> = if all {
            ranges
                .into_iter()
                .map(|range| (range, replacement.clone()))
                .collect()
        } else {
            let at = current.min(ranges.len() - 1);
            vec![(ranges[at].clone(), replacement)]
        };
        editor.update(cx, |editor, cx| editor.edit(edits, cx));
        if let Some(find) = &mut self.find {
            find.current = 0;
        }
        cx.notify();
    }

    /// 查找框与当前文档的匹配底色；没有打开查找时返回 `None`。
    fn find_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (query, replacement, options, show_replace) = {
            let find = self.find.as_ref()?;
            if !find.open {
                return None;
            }
            (
                find.query.clone(),
                find.replacement.clone(),
                find.options,
                find.show_replace,
            )
        };
        let editor = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.editor.clone())?;
        let text = editor.read(cx).text().to_string();
        let query_text = query.read(cx).text().to_string();
        let found = find_all(&text, &query_text, options);
        let colors = cx.theme().colors.clone();
        let (ranges, error) = match &found {
            Ok(ranges) => (ranges.clone(), None),
            Err(message) => (Vec::new(), Some(SharedString::from(message.clone()))),
        };
        let total = ranges.len();
        let current = {
            let find = self.find.as_mut()?;
            find.matches = ranges.clone();
            find.error = error.clone();
            if total == 0 {
                find.current = 0;
            } else {
                find.current = find.current.min(total - 1);
            }
            find.current
        };
        let chosen = (total > 0).then_some(current);
        let marks: Vec<(Range<usize>, gpui::Hsla)> = ranges
            .iter()
            .enumerate()
            .map(|(ix, range)| {
                let wash = if Some(ix) == chosen {
                    colors.warning.opacity(0.45)
                } else {
                    colors.warning.opacity(0.2)
                };
                (range.clone(), wash)
            })
            .collect();
        let selected = chosen.map(|ix| ranges[ix].clone());
        editor.update(cx, |editor, cx| {
            editor.set_backgrounds(marks, cx);
            if let Some(range) = selected {
                editor.select([range], cx);
            }
        });

        let this = cx.entity();
        let on_options = {
            let this = this.clone();
            move |next: FindOptions, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.find_options_changed(next, cx));
            }
        };
        let on_step = {
            let this = this.clone();
            move |forward: bool, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.find_step(forward, cx));
            }
        };
        let on_toggle_replace = {
            let this = this.clone();
            move |show: bool, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    if let Some(find) = &mut this.find {
                        find.show_replace = show;
                    }
                    cx.notify();
                });
            }
        };
        let on_replace = {
            let this = this.clone();
            move |all: bool, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.find_replace(all, cx));
            }
        };
        let on_close = {
            let this = this.clone();
            move |_: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.close_find(cx));
            }
        };
        let widget = FindWidget::new("find-widget", &query, chosen, total)
            .options(options)
            .on_options(on_options)
            .on_step(on_step)
            .on_toggle_replace(on_toggle_replace)
            .on_replace(on_replace)
            .on_close(on_close);
        let widget = if show_replace {
            widget.replace(&replacement)
        } else {
            widget
        };
        let widget = if let Some(error) = error {
            widget.error(error)
        } else {
            widget
        };
        Some(
            div()
                .absolute()
                .top_1()
                .right_4()
                .child(widget)
                .into_any_element(),
        )
    }

    /// 打开“跳转到行”提示框。
    fn open_goto_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_none() {
            self.set_notice("没有打开的文档", false, cx);
            return;
        }
        let initial = format!("{}:{}", self.cursor.0, self.cursor.1);
        self.open_prompt(PromptKind::GoToLine, initial, "行号，或行:列", window, cx);
    }

    /// 解析“行”或“行:列”，把光标移到对应位置。
    fn jump_to_line(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        let (line_text, column_text) = text
            .split_once(':')
            .or_else(|| text.split_once(','))
            .map_or((text, None), |(line, column)| (line, Some(column)));
        let Ok(line) = line_text.trim().parse::<usize>() else {
            self.set_notice("请输入有效的行号", true, cx);
            return;
        };
        if line == 0 {
            self.set_notice("行号从 1 开始", true, cx);
            return;
        }
        let column = match column_text {
            Some(column) => match column.trim().parse::<usize>() {
                Ok(column) if column > 0 => Some(column),
                _ => {
                    self.set_notice("请输入有效的列号", true, cx);
                    return;
                }
            },
            None => None,
        };
        let Some(ix) = self.active else {
            self.set_notice("没有打开的文档", false, cx);
            return;
        };
        let editor = self.docs[ix].editor.clone();
        let (line, column, offset) = {
            let editor = editor.read(cx);
            let buffer = editor.buffer();
            let lines = buffer.lines().max(1);
            let line = line.min(lines);
            let column = column.unwrap_or(1);
            let offset = buffer.offset(line - 1, column - 1);
            (line, column, offset)
        };
        editor.update(cx, |editor, cx| editor.select([offset..offset], cx));
        self.cursor = (line, column);
        self.pending_focus = true;
        self.set_notice(format!("已跳转到第 {line} 行"), false, cx);
        cx.notify();
    }

    /// 打开工作区搜索。
    fn open_workspace_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.is_none() {
            self.set_notice("请先打开一个文件夹", false, cx);
            return;
        }
        if self.search.is_none() {
            let query = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder("搜索工作区")
                    .label("搜索工作区")
            });
            let query_changed = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
                if *event == InputEvent::Changed {
                    this.start_workspace_search(cx);
                }
            });
            self.search = Some(SearchUi::new(query, query_changed));
        }
        if let Some(search) = &mut self.search {
            search.open = true;
        }
        self.overlay = Overlay::Search;
        self.pending_focus = false;
        let focus = self
            .search
            .as_ref()
            .expect("搜索框刚创建")
            .query
            .read(cx)
            .focus_handle(cx);
        window.focus(&focus, cx);
        self.start_workspace_search(cx);
        cx.notify();
    }

    /// 在后台按当前查询扫描工作区，丢弃过期结果。
    fn start_workspace_search(&mut self, cx: &mut Context<Self>) {
        let Some(search) = &mut self.search else {
            return;
        };
        search.generation += 1;
        let generation = search.generation;
        let query = search.query.read(cx).text().trim().to_string();
        if query.is_empty() {
            search.results.clear();
            search.hits = 0;
            search.truncated = false;
            search.searching = false;
            cx.notify();
            return;
        }
        let Some(root) = self.workspace.clone() else {
            return;
        };
        search.searching = true;
        let files: Vec<String> = self.files.iter().map(|path| path.to_string()).collect();
        let executor = cx.background_executor().clone();
        let timer = executor.clone();
        let task = executor.spawn(async move {
            timer.timer(Duration::from_millis(180)).await;
            search::search_workspace(&root, &files, &query, FindOptions::default(), 500, 4000)
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(search) = &mut this.search {
                    if search.generation == generation {
                        search.results = outcome.files;
                        search.hits = outcome.hits;
                        search.truncated = outcome.truncated;
                        search.searching = false;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 从搜索结果打开文件并落到对应行。
    fn open_search_result(
        &mut self,
        path: &SharedString,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.workspace.clone() else {
            return;
        };
        let path = PathBuf::from(path.to_string());
        let full = if path.is_absolute() {
            path
        } else {
            root.join(path)
        };
        self.overlay = Overlay::None;
        self.open_path(full, window, cx, false, false);
        self.jump_active_to_line(line, window, cx);
    }

    /// 打开当前文件的符号大纲。
    fn open_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active.is_none() {
            self.set_notice("没有打开的文档", false, cx);
            return;
        }
        self.overlay = Overlay::Outline;
        self.pending_focus = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 打开工作区符号面板；第一次打开时建立索引。
    fn open_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ensure_symbol_index(cx) {
            return;
        }
        self.overlay = Overlay::Symbols;
        self.pending_focus = false;
        let _ = window;
        cx.notify();
    }

    /// 按需建立工作区符号索引；返回是否可用。
    fn ensure_symbol_index(&mut self, cx: &mut Context<Self>) -> bool {
        if self.project_symbols.is_some() {
            return true;
        }
        let Some(root) = self.workspace.clone() else {
            self.set_notice("请先打开一个文件夹", false, cx);
            return false;
        };
        let files: Vec<String> = self.files.iter().map(|path| path.to_string()).collect();
        let index = symbols::index_workspace(&root, &files, 5000, 20_000);
        let count = index.len();
        self.project_symbols = Some(index);
        if count == 0 {
            self.set_notice("没有识别到符号", false, cx);
        } else {
            self.set_notice(format!("符号索引：{count} 项"), false, cx);
        }
        true
    }

    /// 打开索引中的第 `ix` 个符号。
    fn open_project_symbol(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(symbol) = self
            .project_symbols
            .as_ref()
            .and_then(|index| index.get(ix))
            .cloned()
        else {
            return;
        };
        let Some(root) = self.workspace.clone() else {
            return;
        };
        let path = root.join(symbol.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        self.overlay = Overlay::None;
        self.open_path(path, window, cx, false, false);
        self.jump_active_to_name(&symbol.name, symbol.line, window, cx);
    }

    /// 把当前编辑器光标移到某一行的行首。
    fn jump_active_to_line(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            return;
        };
        let editor = self.docs[ix].editor.clone();
        let (line, offset) = {
            let editor = editor.read(cx);
            let buffer = editor.buffer();
            let line = line.min(buffer.lines().saturating_sub(1));
            (line, buffer.offset(line, 0))
        };
        editor.update(cx, |editor, cx| editor.select([offset..offset], cx));
        self.cursor = (line + 1, 1);
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        cx.notify();
    }

    /// 把当前编辑器光标移到某个符号名上。
    fn jump_active_to_name(
        &mut self,
        name: &str,
        line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.active else {
            return;
        };
        let editor = self.docs[ix].editor.clone();
        let (line, range) = {
            let editor = editor.read(cx);
            let buffer = editor.buffer();
            let line = line.min(buffer.lines().saturating_sub(1));
            let line_text = buffer.line(line);
            let start = buffer.offset(line, 0);
            let local = symbols::name_in_line(line_text, name).unwrap_or(0..0);
            (line, start + local.start..start + local.end)
        };
        let column = range
            .start
            .saturating_sub(editor.read(cx).buffer().offset(line, 0))
            + 1;
        editor.update(cx, |editor, cx| editor.select([range], cx));
        self.cursor = (line + 1, column);
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        cx.notify();
    }

    /// 以光标所在单词查找工作区符号定义。
    /// 转到定义：优先使用 LSP，语言服务器不可用时退回工作区符号索引。
    fn go_to_definition(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_notice("没有打开的文档", false, cx);
            return;
        };
        let editor = self.docs[ix].editor.clone();
        let (path, language, text, head, name) = {
            let editor = editor.read(cx);
            let head = editor.primary().head;
            let word = editor.buffer().word_at(head);
            let text = editor.text().to_string();
            let name = text[word].to_string();
            (
                self.docs[ix].path.clone(),
                self.docs[ix].language.clone(),
                text,
                head,
                name,
            )
        };
        if name.trim().is_empty() {
            self.set_notice("光标不在一个名字上", false, cx);
            return;
        }
        if language.as_ref() == "Rust" {
            if self.lsp.is_none() {
                let _ = self.ensure_lsp(cx);
            }
            if self.lsp.is_some() && self.lsp_initialized {
                if let (Some(path), Some(lsp)) = (path.clone(), self.lsp.as_mut()) {
                    let (line, character) = lsp::position_of(&text, head);
                    let params = serde_json::json!({
                        "textDocument": { "uri": lsp::path_to_uri(&path) },
                        "position": { "line": line, "character": character }
                    });
                    match lsp.request("textDocument/definition", params) {
                        Ok(id) => {
                            self.lsp_pending
                                .insert(id, LspRequest::Definition { name: name.clone() });
                            return;
                        }
                        Err(error) => {
                            log::warn!("LSP: 定义请求发送失败：{error}");
                        }
                    }
                }
            }
        }
        if let Some(location) = self.heuristic_definition(&name, cx) {
            self.pending_lsp_open = Some(location);
            self.pending_focus = false;
            cx.notify();
        } else {
            self.set_notice(format!("未找到“{name}”的定义"), true, cx);
        }
    }

    /// 用工作区符号索引找定义。
    fn heuristic_definition(&mut self, name: &str, cx: &mut Context<Self>) -> Option<LspOpen> {
        if !self.ensure_symbol_index(cx) {
            return None;
        }
        let root = self.workspace.clone()?;
        let symbol = self
            .project_symbols
            .as_ref()?
            .iter()
            .find(|symbol| symbol.name == name)?
            .clone();
        Some(LspOpen {
            path: root.join(symbol.path.replace('/', std::path::MAIN_SEPARATOR_STR)),
            line: symbol.line as u32,
            character: 0,
        })
    }

    /// 在渲染阶段打开 LSP 返回的位置，因为此时才有 `Window`。
    fn open_lsp_location(
        &mut self,
        location: LspOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = location.path.clone();
        self.open_path(location.path, window, cx, false, false);
        let Some(ix) = self.active else {
            return;
        };
        if self.docs[ix].path.as_deref() != Some(path.as_path()) {
            return;
        }
        let editor = self.docs[ix].editor.clone();
        let offset = {
            let editor = editor.read(cx);
            lsp::offset_of(editor.text(), location.line, location.character)
        };
        editor.update(cx, |editor, cx| editor.select([offset..offset], cx));
        self.cursor = editor.read(cx).position();
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        cx.notify();
    }

    /// 启动语言服务器，并把已打开的 Rust 文档交给它。
    fn ensure_lsp(&mut self, cx: &mut Context<Self>) -> bool {
        if self.lsp.is_some() {
            return true;
        }
        if !self.settings.lsp_enabled || self.lsp_failed {
            return false;
        }
        let Some(root) = self.workspace.clone() else {
            return false;
        };
        let command = if self.settings.lsp_command.trim().is_empty() {
            "rust-analyzer".to_string()
        } else {
            self.settings.lsp_command.clone()
        };
        let mut session = match lsp::Session::start(&root, &command) {
            Ok(session) => session,
            Err(error) => {
                self.lsp_failed = true;
                self.set_notice(
                    format!(
                        "无法启动语言服务器“{command}”：{error}。Rust 可运行 rustup component add rust-analyzer。"
                    ),
                    true,
                    cx,
                );
                return false;
            }
        };
        let id = match session.initialize(&root) {
            Ok(id) => id,
            Err(error) => {
                self.lsp_failed = true;
                self.set_notice(format!("语言服务器初始化失败：{error}"), true, cx);
                return false;
            }
        };
        let opened: Vec<(PathBuf, String)> = self
            .docs
            .iter()
            .filter(|doc| doc.language.as_ref() == "Rust")
            .filter_map(|doc| {
                doc.path
                    .clone()
                    .map(|path| (path, doc.editor.read(cx).text().to_string()))
            })
            .collect();
        for (path, text) in &opened {
            if let Err(error) = session.did_open(path, "rust", text) {
                log::warn!("LSP: 打开文档失败：{error}");
            }
        }
        self.lsp = Some(session);
        self.lsp_initialized = false;
        self.lsp_pending.clear();
        self.lsp_pending.insert(id, LspRequest::Initialize);
        self.lsp_generation += 1;
        let generation = self.lsp_generation;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                match this.update(cx, |this, cx| this.drain_lsp(generation, cx)) {
                    Ok(true) => {}
                    _ => break,
                }
            }
        })
        .detach();
        log::info!("LSP: 已启动 {command}");
        true
    }

    /// 重启语言服务器。
    fn restart_lsp(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.lsp = None;
        self.lsp_initialized = false;
        self.lsp_failed = false;
        self.lsp_pending.clear();
        self.lsp_generation += 1;
        self.completion = None;
        self.hover = None;
        self.pending_lsp_open = None;
        if self.overlay_is_lsp_panel() {
            self.overlay = Overlay::None;
        }
        if self.ensure_lsp(cx) {
            self.set_notice("语言服务器已重启", false, cx);
        }
    }

    fn overlay_is_lsp_panel(&self) -> bool {
        matches!(self.overlay, Overlay::Completion | Overlay::Hover)
    }

    /// 把打开的文件告诉语言服务器。
    fn lsp_open_document(
        &mut self,
        path: &Path,
        language: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        if language != "Rust" {
            return;
        }
        if !self.ensure_lsp(cx) {
            return;
        }
        if let Some(session) = &mut self.lsp {
            if let Err(error) = session.did_open(path, "rust", text) {
                log::warn!("LSP: 打开文档失败：{error}");
            }
        }
    }

    /// 把编辑后的全文同步给语言服务器。
    fn lsp_change_document(
        &mut self,
        path: &Path,
        language: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        if language != "Rust" {
            return;
        }
        if self.lsp.is_none() && !self.ensure_lsp(cx) {
            return;
        }
        if let Some(session) = &mut self.lsp {
            if let Err(error) = session.did_change(path, text) {
                log::warn!("LSP: 同步文档失败：{error}");
            }
        }
    }

    /// 通知语言服务器某文件已关闭。
    fn lsp_close_document(&mut self, path: &Path) {
        if let Some(session) = &mut self.lsp {
            if let Err(error) = session.did_close(path) {
                log::warn!("LSP: 关闭文档失败：{error}");
            }
        }
        self.lsp_problems.remove(path);
    }

    /// 取走并处理语言服务器事件；返回会话是否仍然存在。
    fn drain_lsp(&mut self, generation: u64, cx: &mut Context<Self>) -> bool {
        if self.lsp_generation != generation || self.lsp.is_none() {
            return false;
        }
        let mut events = Vec::new();
        if let Some(session) = &self.lsp {
            while let Some(event) = session.try_event() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                lsp::Event::Message(message) => self.handle_lsp_message(message, cx),
                lsp::Event::Stderr(line) => {
                    if !line.trim().is_empty() {
                        log::warn!("语言服务器标准错误：{line}");
                    }
                }
                lsp::Event::Exited(reason) => {
                    log::error!("语言服务器退出：{reason}");
                    self.lsp_stopped(cx);
                    return false;
                }
            }
            if self.lsp.is_none() {
                return false;
            }
        }
        true
    }

    /// 语言服务器退出后清掉诊断与会话。
    fn lsp_stopped(&mut self, cx: &mut Context<Self>) {
        let was_initialized = self.lsp_initialized;
        self.lsp = None;
        self.lsp_initialized = false;
        self.lsp_pending.clear();
        // 没握手就退出的，多半是找不到 rust-analyzer；先不再自动重试，避免每次打开文件都弹提示。
        if !was_initialized {
            self.lsp_failed = true;
        }
        let paths: Vec<PathBuf> = self.lsp_problems.keys().cloned().collect();
        for path in &paths {
            if let Some(ix) = self
                .docs
                .iter()
                .position(|doc| doc.path.as_deref() == Some(path.as_path()))
            {
                let editor = self.docs[ix].editor.clone();
                editor.update(cx, |editor, cx| editor.set_diagnostics(Vec::new(), cx));
            }
        }
        self.lsp_problems.clear();
        self.completion = None;
        self.hover = None;
        if self.overlay_is_lsp_panel() {
            self.overlay = Overlay::None;
        }
        self.set_notice("语言服务器已退出，语法诊断已清除", true, cx);
    }

    /// 判断一条消息是响应、通知还是服务器请求。
    fn handle_lsp_message(&mut self, message: Value, cx: &mut Context<Self>) {
        let id = message.get("id").cloned();
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_string);
        match (id, method) {
            (Some(id), Some(method)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                self.answer_lsp_request(id, &method, params);
            }
            (Some(id), None) => {
                let Some(id) = id.as_u64() else {
                    return;
                };
                let Some(request) = self.lsp_pending.remove(&id) else {
                    return;
                };
                let result = message.get("result").cloned();
                let error = message.get("error").cloned();
                self.handle_lsp_response(request, result, error, cx);
            }
            (None, Some(method)) => {
                let params = message.get("params").cloned().unwrap_or(Value::Null);
                self.handle_lsp_notification(&method, params, cx);
            }
            _ => {}
        }
    }

    /// 回应语言服务器主动发来的请求；多数只需要空结果。
    fn answer_lsp_request(&mut self, id: Value, method: &str, params: Value) {
        let result = match method {
            "workspace/configuration" => {
                let count = params
                    .get("items")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                Value::Array(vec![Value::Null; count])
            }
            "workspace/workspaceFolders" => self
                .workspace
                .as_ref()
                .map(|root| {
                    serde_json::json!([{
                        "uri": lsp::path_to_uri(root),
                        "name": folder_name(root)
                    }])
                })
                .unwrap_or_else(|| Value::Array(Vec::new())),
            "workspace/applyEdit" => serde_json::json!({ "applied": false }),
            _ => Value::Null,
        };
        if let Some(session) = &mut self.lsp {
            if let Err(error) = session.respond(id, result) {
                log::warn!("LSP: 回应服务器请求失败：{error}");
            }
        }
    }

    /// 处理初始化、补全、悬停与定义响应。
    fn handle_lsp_response(
        &mut self,
        request: LspRequest,
        result: Option<Value>,
        error: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if let Some(error) = error {
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("未知错误");
            self.set_notice(format!("语言服务器错误：{message}"), true, cx);
            return;
        }
        match request {
            LspRequest::Initialize => {
                if let Some(session) = &mut self.lsp {
                    if let Err(error) = session.finish_initialize() {
                        self.set_notice(format!("语言服务器握手失败：{error}"), true, cx);
                    }
                }
                self.lsp_initialized = true;
                self.set_notice("语言服务器就绪", false, cx);
                cx.notify();
            }
            LspRequest::Completion {
                path,
                head,
                word_start,
            } => {
                let Some(result) = result else {
                    return;
                };
                let items = completion_items(&result);
                if items.is_empty() {
                    return;
                }
                if self.completion.is_none() {
                    return;
                }
                if self.active_path().as_deref() != Some(path.as_path()) {
                    return;
                }
                self.completion = Some(LspCompletionUi {
                    items,
                    path,
                    head,
                    word_start,
                });
                self.overlay = Overlay::Completion;
                self.pending_focus = false;
                cx.notify();
            }
            LspRequest::Hover { path } => {
                let Some(text) = result.as_ref().and_then(hover_text) else {
                    self.set_notice("这里没有悬停信息", false, cx);
                    return;
                };
                if self.active_path().as_deref() != Some(path.as_path()) {
                    return;
                }
                let (signature, docs) = split_hover(&text);
                self.hover = Some(LspHoverUi {
                    signature,
                    docs,
                    problem: None,
                });
                self.overlay = Overlay::Hover;
                self.pending_focus = false;
                self.focus_root = true;
                cx.notify();
            }
            LspRequest::Definition { name } => {
                if let Some(location) = result.as_ref().and_then(location_from) {
                    self.pending_lsp_open = Some(location);
                    self.pending_focus = false;
                    cx.notify();
                    return;
                }
                if let Some(location) = self.heuristic_definition(&name, cx) {
                    self.pending_lsp_open = Some(location);
                    self.pending_focus = false;
                    cx.notify();
                } else {
                    self.set_notice(format!("未找到“{name}”的定义"), true, cx);
                }
            }
        }
    }

    /// 处理服务器通知，主要是诊断。
    fn handle_lsp_notification(&mut self, method: &str, params: Value, cx: &mut Context<Self>) {
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                    return;
                };
                let Some(ix) = self.docs.iter().position(|doc| {
                    doc.path
                        .as_ref()
                        .is_some_and(|path| lsp::path_to_uri(path) == uri)
                }) else {
                    return;
                };
                let text = self.docs[ix].editor.read(cx).text().to_string();
                let path = self.docs[ix].path.clone().unwrap_or_default();
                let editor = self.docs[ix].editor.clone();
                let mut diagnostics = Vec::new();
                for raw in params
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(range) = raw.get("range") else {
                        continue;
                    };
                    let start = lsp_position(range.get("start"));
                    let end = lsp_position(range.get("end"));
                    let (Some((line, character)), Some((end_line, end_character))) = (start, end)
                    else {
                        continue;
                    };
                    let start = lsp::offset_of(&text, line, character);
                    let end = lsp::offset_of(&text, end_line, end_character);
                    if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                        continue;
                    }
                    let mut message = raw
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(source) = raw.get("source").and_then(Value::as_str) {
                        if !source.is_empty() {
                            message.push_str(&format!("（{source}）"));
                        }
                    }
                    diagnostics.push(Diagnostic {
                        range: start..end,
                        severity: diagnostic_severity(raw.get("severity")),
                        message: message.into(),
                    });
                }
                let count = diagnostics.len();
                editor.update(cx, |editor, cx| editor.set_diagnostics(diagnostics, cx));
                if count == 0 {
                    self.lsp_problems.remove(&path);
                } else {
                    self.lsp_problems.insert(path, count);
                }
                cx.notify();
            }
            "window/showMessage" => {
                if let Some(message) = params.get("message").and_then(Value::as_str) {
                    self.set_notice(message.to_string(), true, cx);
                }
            }
            "window/logMessage" => {
                if let Some(message) = params.get("message").and_then(Value::as_str) {
                    log::info!("语言服务器：{message}");
                }
            }
            _ => {}
        }
    }

    /// 请求补全：先展示本地单词，LSP 响应到达后替换。
    fn request_completion(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_notice("没有打开的文档", false, cx);
            return;
        };
        let (path, language, text, head, word_start, prefix) = {
            let editor = self.docs[ix].editor.read(cx);
            let head = editor.primary().head;
            let word_start = editor.buffer().word_start(head);
            let text = editor.text().to_string();
            let prefix = text.get(word_start..head).unwrap_or_default().to_string();
            (
                self.docs[ix].path.clone(),
                self.docs[ix].language.clone(),
                text,
                head,
                word_start,
                prefix,
            )
        };
        let Some(path) = path else {
            self.set_notice("未命名文档暂时没有补全", false, cx);
            return;
        };
        self.open_local_completion(path.clone(), head, word_start, &text, &prefix, cx);
        if language.as_ref() != "Rust" {
            return;
        }
        if !self.ensure_lsp(cx) || !self.lsp_initialized {
            return;
        }
        let (line, character) = lsp::position_of(&text, head);
        let params = serde_json::json!({
            "textDocument": { "uri": lsp::path_to_uri(&path) },
            "position": { "line": line, "character": character },
            "context": { "triggerKind": 1 }
        });
        if let Some(session) = &mut self.lsp {
            match session.request("textDocument/completion", params) {
                Ok(id) => {
                    self.lsp_pending.insert(
                        id,
                        LspRequest::Completion {
                            path,
                            head,
                            word_start,
                        },
                    );
                }
                Err(error) => log::warn!("LSP: 补全请求失败：{error}"),
            }
        }
    }

    /// 打开本地单词补全，保证没有语言服务器时也能补全。
    fn open_local_completion(
        &mut self,
        path: PathBuf,
        head: usize,
        word_start: usize,
        text: &str,
        prefix: &str,
        cx: &mut Context<Self>,
    ) {
        let mut words: Vec<String> = text
            .split(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
            .filter(|word| word.chars().count() >= 2)
            .filter(|word| !word.chars().next().is_some_and(char::is_numeric))
            .map(str::to_string)
            .collect();
        words.sort();
        words.dedup();
        if !prefix.is_empty() {
            let prefix = prefix.to_lowercase();
            words.retain(|word| word.to_lowercase().starts_with(&prefix));
        }
        let items: Vec<CompletionItem> = words
            .into_iter()
            .take(300)
            .map(|word| CompletionItem::new(word, SymbolKind::Variable))
            .collect();
        self.completion = Some(LspCompletionUi {
            items,
            path,
            head,
            word_start,
        });
        self.overlay = Overlay::Completion;
        self.pending_focus = false;
        cx.notify();
    }

    /// 补全浮层。
    fn completion_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let source = self.completion.as_ref()?;
        let data = LspCompletionUi {
            items: source.items.clone(),
            path: source.path.clone(),
            head: source.head,
            word_start: source.word_start,
        };
        let commands: Vec<Command> = data
            .items
            .iter()
            .take(500)
            .enumerate()
            .map(|(ix, item)| {
                let label = match &item.detail {
                    Some(detail) => format!("{}  ·  {}", item.label, detail),
                    None => item.label.to_string(),
                };
                Command::new(format!("completion:{ix}"), label).icon(item.kind.icon())
            })
            .collect();
        let close = cx.entity();
        let run = cx.entity();
        let run_data = data.clone();
        Some(
            CommandPalette::new("completion-palette", move |_window, cx| {
                let _ = close.update(cx, |this, cx| {
                    this.completion = None;
                    this.overlay = Overlay::None;
                    this.pending_focus = true;
                    cx.notify();
                });
            })
            .group("补全", commands)
            .on_run(move |value, window, cx| {
                let Some(ix) = value
                    .strip_prefix("completion:")
                    .and_then(|ix| ix.parse::<usize>().ok())
                else {
                    return;
                };
                let data = run_data.clone();
                let _ = run.update(cx, |this, cx| this.insert_completion(data, ix, window, cx));
            })
            .into_any_element(),
        )
    }

    /// 把选中的补全项写入编辑器。
    fn insert_completion(
        &mut self,
        data: LspCompletionUi,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = Overlay::None;
        self.completion = None;
        let Some(item) = data.items.get(ix).cloned() else {
            return;
        };
        let Some(active) = self.active else {
            return;
        };
        if self.docs[active].path.as_deref() != Some(data.path.as_path()) {
            self.set_notice("文档已切换，补全已取消", false, cx);
            return;
        }
        let editor = self.docs[active].editor.clone();
        let text = editor.read(cx).text().to_string();
        let start = data.word_start.min(text.len());
        let end = data.head.min(text.len());
        if start > end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            self.set_notice("补全位置已失效", false, cx);
            return;
        }
        let insert = item.label.to_string();
        editor.update(cx, |editor, cx| editor.edit([(start..end, insert)], cx));
        let focus = editor.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.pending_focus = false;
        cx.notify();
    }

    /// 请求悬停文档。
    fn request_hover(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_notice("没有打开的文档", false, cx);
            return;
        };
        let (path, language, text, head) = {
            let editor = self.docs[ix].editor.read(cx);
            (
                self.docs[ix].path.clone(),
                self.docs[ix].language.clone(),
                editor.text().to_string(),
                editor.primary().head,
            )
        };
        let Some(path) = path else {
            return;
        };
        if language.as_ref() != "Rust" {
            self.set_notice("当前文件没有接入语言服务器", false, cx);
            return;
        }
        if !self.ensure_lsp(cx) {
            return;
        }
        if !self.lsp_initialized {
            self.set_notice("语言服务器正在初始化，请稍后再试", false, cx);
            return;
        }
        let (line, character) = lsp::position_of(&text, head);
        let params = serde_json::json!({
            "textDocument": { "uri": lsp::path_to_uri(&path) },
            "position": { "line": line, "character": character }
        });
        if let Some(session) = &mut self.lsp {
            match session.request("textDocument/hover", params) {
                Ok(id) => {
                    self.lsp_pending.insert(id, LspRequest::Hover { path });
                }
                Err(error) => self.set_notice(format!("悬停请求失败：{error}"), true, cx),
            }
        }
    }

    /// 悬停文档浮层。
    fn hover_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let hover = self.hover.clone()?;
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let this = cx.entity();
        let close = {
            let this = this.clone();
            IconButton::new("hover-close", IconName::X)
                .size(ControlSize::Sm)
                .tooltip("关闭")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.hover = None;
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
        };
        let mut info = HoverInfo::new("lsp-hover", hover.signature.clone());
        if let Some((severity, message)) = hover.problem.clone() {
            info = info.problem(severity, message);
        }
        for paragraph in hover.docs.clone() {
            info = info.docs(paragraph);
        }
        let card = div()
            .w(px(560.0))
            .max_h(px(480.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_color(colors.fg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("悬停文档"),
                    )
                    .child(close),
            )
            .child(info);
        let dismiss = cx.entity();
        Some(
            Backdrop::new("hover-scrim")
                .on_dismiss(move |_window, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.hover = None;
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
                .child(card)
                .into_any_element(),
        )
    }

    /// 当前活动文档的绝对路径。
    fn active_path(&self) -> Option<PathBuf> {
        self.active
            .and_then(|ix| self.docs.get(ix))
            .and_then(|doc| doc.path.clone())
    }

    /// 工作区搜索浮层。
    fn search_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (query, results, hits, truncated, searching) = {
            let search = self.search.as_ref()?;
            if !search.open {
                return None;
            }
            (
                search.query.clone(),
                search.results.clone(),
                search.hits,
                search.truncated,
                search.searching,
            )
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let this = cx.entity();
        let close = {
            let this = this.clone();
            IconButton::new("search-close", IconName::X)
                .size(ControlSize::Sm)
                .tooltip("关闭")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
        };
        let status = if searching {
            "搜索中…".to_string()
        } else if hits == 0 {
            if query.read(cx).text().trim().is_empty() {
                "输入内容开始搜索".to_string()
            } else {
                "没有匹配".to_string()
            }
        } else {
            let mut text = format!("{} 个结果，{} 个文件", hits, results.len());
            if truncated {
                text.push_str("（已截断）");
            }
            text
        };
        let open = {
            let this = this.clone();
            move |path: &SharedString, line: usize, window: &mut Window, cx: &mut App| {
                let path = path.clone();
                let _ = this.update(cx, |this, cx| {
                    this.open_search_result(&path, line, window, cx);
                });
            }
        };
        let results_panel = if results.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child("没有结果")
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(SearchPanel::new("workspace-search-panel", results).on_open(open))
                .into_any_element()
        };
        let card = div()
            .w(px(760.0))
            .h(px(540.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_size(text_sm)
            .text_color(colors.fg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("在工作区中搜索"),
                    )
                    .child(close),
            )
            .child(query)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(status)
                    .child("Ctrl+Shift+F"),
            )
            .child(results_panel);
        let dismiss = cx.entity();
        Some(
            Backdrop::new("search-scrim")
                .on_dismiss(move |_window, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
                .child(card)
                .into_any_element(),
        )
    }

    /// 当前文件的符号大纲浮层。
    fn outline_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (symbols, line) = {
            let ix = self.active?;
            let doc = self.docs.get(ix)?;
            let text = doc.editor.read(cx).text().to_string();
            let path = doc
                .path
                .clone()
                .unwrap_or_else(|| PathBuf::from(doc.title.to_string()));
            let symbols = symbols::outline(&text, &path);
            (symbols, self.cursor.0.saturating_sub(1))
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let this = cx.entity();
        let close = {
            let this = this.clone();
            IconButton::new("outline-close", IconName::X)
                .size(ControlSize::Sm)
                .tooltip("关闭")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
        };
        let pick = {
            let this = this.clone();
            move |line: usize, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    this.overlay = Overlay::None;
                    this.jump_active_to_line(line, window, cx);
                });
            }
        };
        let body = if symbols.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(theme.text_size(TextSize::Sm))
                .text_color(colors.fg_subtle)
                .child("当前文件没有识别到符号")
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(
                    SymbolOutline::new("outline-tree", symbols)
                        .cursor(line)
                        .on_pick(pick),
                )
                .into_any_element()
        };
        let card = div()
            .w(px(380.0))
            .h(px(520.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_color(colors.fg)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Lg))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("符号大纲"),
                    )
                    .child(close),
            )
            .child(body);
        let dismiss = cx.entity();
        Some(
            Backdrop::new("outline-scrim")
                .on_dismiss(move |_window, cx| {
                    let _ = dismiss.update(cx, |this, cx| {
                        this.overlay = Overlay::None;
                        this.pending_focus = true;
                        cx.notify();
                    });
                })
                .child(card)
                .into_any_element(),
        )
    }

    /// 工作区符号面板。
    fn symbols_overlay(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let index = self.project_symbols.as_ref()?;
        let commands: Vec<Command> = index
            .iter()
            .take(5000)
            .enumerate()
            .map(|(ix, symbol)| {
                let label = match &symbol.detail {
                    Some(detail) => format!(
                        "{}  ·  {}  ·  {}:{}",
                        symbol.name,
                        detail,
                        symbol.path,
                        symbol.line + 1
                    ),
                    None => format!("{}  ·  {}:{}", symbol.name, symbol.path, symbol.line + 1),
                };
                Command::new(format!("symbol:{ix}"), label).icon(symbol.kind.icon())
            })
            .collect();
        let close = cx.entity();
        let run = cx.entity();
        Some(
            CommandPalette::new("workspace-symbols", move |_window, cx| {
                let _ = close.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .group("工作区符号", commands)
            .on_run(move |value, window, cx| {
                if let Some(ix) = value
                    .strip_prefix("symbol:")
                    .and_then(|ix| ix.parse::<usize>().ok())
                {
                    let _ = run.update(cx, |this, cx| this.open_project_symbol(ix, window, cx));
                }
            })
            .into_any_element(),
        )
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_page(SettingsPage::Appearance, window, cx);
    }

    /// 打开设置，并切到指定栏目。
    fn open_settings_page(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.appearance.is_none() {
            let ui_font = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder("界面字体")
                    .label("界面字体")
            });
            let mono_font = cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder("代码字体")
                    .label("代码字体")
            });
            self.appearance = Some(AppearanceUi { ui_font, mono_font });
        }
        self.settings_page = page;
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.pending_focus = false;
        self.open_settings_window(cx);
        cx.notify();
    }

    /// 打开设置窗口；已经打开时只把它带到前台。
    fn open_settings_window(&mut self, cx: &mut Context<Self>) {
        if self.settings_opening {
            return;
        }
        if let Some(handle) = self.settings_window {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                return;
            }
            self.settings_window = None;
        }
        self.settings_opening = true;
        let app = cx.entity();
        let background = self.background();
        cx.defer(move |cx| {
            let root = app.clone();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1000.0), px(700.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(820.0), px(560.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SETTINGS_TITLE.into()),
                    appears_transparent: true,
                    traffic_light_position: Some(cx.theme().traffic_light_origin()),
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: background,
                ..Default::default()
            };
            match cx.open_window(options, move |window, cx| {
                window.set_app_id(APP_ID);
                let id = window.window_handle().window_id();
                cx.set_global(SettingsWindowMarker(id));
                let focus = root.read(cx).settings_focus.clone();
                window.focus(&focus, cx);
                root.clone()
            }) {
                Ok(handle) => {
                    let any: AnyWindowHandle = handle.into();
                    let _ = app.update(cx, |app, _| {
                        app.settings_window = Some(any);
                        app.settings_opening = false;
                    });
                }
                Err(error) => {
                    let _ = app.update(cx, |app, _| app.settings_opening = false);
                    log::error!("设置：窗口未能打开：{error:#}");
                }
            }
        });
    }

    fn open_commands(&mut self, cx: &mut Context<Self>) {
        self.pending_focus = false;
        self.overlay = Overlay::Commands;
        cx.notify();
    }

    fn open_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.workspace.is_none() {
            self.set_notice("请先打开一个文件夹", false, cx);
            return;
        }
        self.pending_focus = false;
        self.overlay = Overlay::QuickOpen;
        cx.notify();
    }

    fn run_command(&mut self, value: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        match value.as_ref() {
            "file.new" => self.new_file(window, cx),
            "file.open_folder" => self.open_folder_prompt(window, cx),
            "file.save" => self.save_active(window, cx),
            "file.save_as" => self.save_as_active(window, cx),
            "file.close" => {
                if let Some(ix) = self.active {
                    self.request_close(ix, window, cx);
                }
            }
            "file.pin" => self.toggle_active_pin(cx),
            "file.preview" => self.preview_active(cx),
            "edit.find" => self.open_find(window, cx, false),
            "edit.replace" => self.open_find(window, cx, true),
            "edit.goto_line" => self.open_goto_prompt(window, cx),
            "edit.workspace_search" => self.open_workspace_search(window, cx),
            "edit.outline" => self.open_outline(window, cx),
            "edit.symbols" => self.open_symbols(window, cx),
            "edit.definition" => self.go_to_definition(window, cx),
            "edit.complete" => self.request_completion(window, cx),
            "edit.hover" => self.request_hover(window, cx),
            "edit.restart_lsp" => self.restart_lsp(window, cx),
            "view.quick_open" => self.open_quick_open(cx),
            "view.commands" => self.open_commands(cx),
            "view.sidebar" => self.set_sidebar(!self.settings.sidebar, cx),
            "view.glass" => self.set_glass(!self.settings.glass, window, cx),
            "view.settings" => self.open_settings(window, cx),
            "view.appearance" => self.open_settings_page(SettingsPage::Appearance, window, cx),
            "app.quit" => cx.quit(),
            other => log::warn!("命令：没有可执行 {other}"),
        }
    }

    fn overlay_kind(&self) -> Option<OverlayKind> {
        match &self.overlay {
            Overlay::None => None,
            Overlay::QuickOpen => Some(OverlayKind::QuickOpen),
            Overlay::Commands => Some(OverlayKind::Commands),
            Overlay::Search => Some(OverlayKind::Search),
            Overlay::Outline => Some(OverlayKind::Outline),
            Overlay::Symbols => Some(OverlayKind::Symbols),
            Overlay::Completion => Some(OverlayKind::Completion),
            Overlay::Hover => Some(OverlayKind::Hover),
            Overlay::Prompt(prompt) => Some(match prompt.kind {
                PromptKind::OpenFolder => OverlayKind::OpenFolder,
                PromptKind::SaveAs { .. } => OverlayKind::SaveAs,
                PromptKind::GoToLine => OverlayKind::GoToLine,
                PromptKind::BackgroundImage => OverlayKind::BackgroundImage,
            }),
            Overlay::CloseTab(ix) => Some(OverlayKind::CloseTab(*ix)),
        }
    }

    fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        let belongs_to_main =
            self.overlay_window.is_none() || self.overlay_window == Some(self.main_window);
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.pending_focus = belongs_to_main;
        cx.notify();
    }

    fn set_notice(&mut self, text: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.notice_serial += 1;
        let serial = self.notice_serial;
        self.notice = Some(Notice {
            text: text.into(),
            error,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE).await;
            let _ = this.update(cx, |this, cx| {
                if this.notice_serial == serial {
                    this.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn persist(&self) {
        settings::save(&self.settings);
    }

    // ---------------------------------------------------------------------
    // 渲染
    // ---------------------------------------------------------------------

    fn title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let titlebar_height = cx.theme().titlebar_height();
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let traffic_inset = cx.theme().traffic_light_inset();
        let translucent = self.translucent();
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "未打开文件夹".to_string());
        let doc_title = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.title.clone())
            .unwrap_or_default();
        let this = cx.entity();

        let button = |id: &'static str, icon: IconName, tip: &'static str| {
            IconButton::new(id, icon).size(ControlSize::Sm).tooltip(tip)
        };

        let toggle_sidebar = {
            let this = this.clone();
            button(
                "title-sidebar",
                IconName::PanelLeft,
                "显示或隐藏侧栏（Ctrl/Cmd+B）",
            )
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.set_sidebar(!this.settings.sidebar, cx));
            })
        };
        let quick_open = {
            let this = this.clone();
            button(
                "title-quick-open",
                IconName::Search,
                "快速打开（Ctrl/Cmd+P）",
            )
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.open_quick_open(cx));
            })
        };
        let commands = {
            let this = this.clone();
            button(
                "title-commands",
                IconName::Command,
                "命令面板（Ctrl/Cmd+Shift+P）",
            )
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.open_commands(cx));
            })
        };
        let settings = {
            let this = this.clone();
            button("title-settings", IconName::Settings, "设置").on_click(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.open_settings(window, cx));
            })
        };

        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(
                Icon::new(IconName::Code)
                    .size(IconSize::Sm)
                    .color(colors.fg),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("ElyCode"),
            )
            .child(
                div()
                    .max_w(px(220.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(workspace),
            );
        let leading = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(div().occlude().child(toggle_sidebar))
            .child(brand);
        let middle = div().flex_1().min_w_0().flex().justify_center().child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(text_sm)
                .text_color(colors.fg_muted)
                .child(doc_title),
        );
        let trailing = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .occlude()
            .child(quick_open)
            .child(commands)
            .child(settings)
            .children((!cfg!(target_os = "macos")).then(|| WindowControls::new("window-controls")));

        let background = if translucent { colors.glass } else { colors.bg };
        let bar = drag_region("titlebar", window, cx)
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(titlebar_height)
            .px_2()
            .bg(background)
            .border_b_1()
            .border_color(colors.border)
            .child(leading)
            .child(middle)
            .child(trailing);
        #[cfg(target_os = "macos")]
        let bar = bar.pl(traffic_inset);
        #[cfg(not(target_os = "macos"))]
        let _ = traffic_inset;
        bar.into_any_element()
    }

    fn sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let collapsed = !self.settings.sidebar;
        let state = window.use_keyed_state("explorer-width", cx, |_, _| Width {
            collapsed,
            generation: 0,
            changed: Instant::now(),
        });
        if state.read(cx).collapsed != collapsed {
            state.update(cx, |width, _| {
                width.collapsed = collapsed;
                width.generation += 1;
                width.changed = Instant::now();
            });
        }
        let (generation, changed) = {
            let width = state.read(cx);
            (width.generation, width.changed)
        };
        let colors = cx.theme().colors.clone();
        let wide = cx.theme().sidebar_width(false);
        let narrow = cx.theme().sidebar_width(true);
        let duration = motion::duration(motion::BASE, cx);
        let background = if self.translucent() {
            colors.glass
        } else {
            colors.bg
        };
        let body = if collapsed {
            self.explorer_rail(cx)
        } else {
            self.explorer(cx)
        };
        let column = div()
            .id("explorer")
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .border_r_1()
            .border_color(colors.border)
            .bg(background)
            .child(body);
        if generation == 0 || changed.elapsed() >= duration {
            return column
                .w(if collapsed { narrow } else { wide })
                .into_any_element();
        }
        column
            .with_animation(
                ("explorer-width", generation),
                Animation::new(duration).with_easing(motion::ease_in_out_cubic),
                move |column, t| {
                    let (from, to) = if collapsed {
                        (wide, narrow)
                    } else {
                        (narrow, wide)
                    };
                    column.w(from + (to - from) * t)
                },
            )
            .into_any_element()
    }

    fn explorer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let rows = self
            .tree
            .as_mut()
            .map(|tree| tree.rows())
            .unwrap_or_default();
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "未打开文件夹".to_string());
        let file_count = self.files.len();
        let this = cx.entity();

        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(theme.control_height(ControlSize::Lg))
            .px_2()
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Xs))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.fg_subtle)
                    .child("资源管理器"),
            )
            .child({
                let new_file = {
                    let this = this.clone();
                    IconButton::new("explorer-new", IconName::FilePlus)
                        .size(ControlSize::Sm)
                        .tooltip("新建文件")
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.new_file(window, cx));
                        })
                };
                let open_folder = {
                    let this = this.clone();
                    IconButton::new("explorer-open", IconName::FolderOpen)
                        .size(ControlSize::Sm)
                        .tooltip("打开文件夹")
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                        })
                };
                let refresh = {
                    let this = this.clone();
                    IconButton::new("explorer-refresh", IconName::RefreshCw)
                        .size(ControlSize::Sm)
                        .tooltip("刷新")
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.refresh_index();
                                cx.notify();
                            });
                        })
                };
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(new_file)
                    .child(open_folder)
                    .child(refresh)
            });

        let workspace_row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .text_size(theme.text_size(TextSize::Xs))
            .text_color(colors.fg_muted)
            .child(
                Icon::new(if self.workspace.is_some() {
                    IconName::FolderOpen
                } else {
                    IconName::Folder
                })
                .size(IconSize::Xs)
                .color(colors.fg_subtle),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(workspace),
            );

        let active_path = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .and_then(|doc| doc.path.clone());
        let tree_rows: Vec<AnyElement> = rows
            .into_iter()
            .map(|row| {
                let is_active = !row.is_dir
                    && active_path
                        .as_deref()
                        .is_some_and(|path| path == row.path.as_path());
                let indent = 8.0 + row.depth as f32 * 12.0;
                let chevron = if row.is_dir {
                    Icon::new(if row.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(IconSize::Xs)
                    .color(colors.fg_subtle)
                } else {
                    Icon::new(IconName::File)
                        .size(IconSize::Xs)
                        .color(gpui::transparent_black())
                };
                let file = if row.is_dir {
                    Icon::new(if row.expanded {
                        IconName::FolderOpen
                    } else {
                        IconName::Folder
                    })
                    .size(IconSize::Sm)
                    .color(colors.fg_muted)
                } else {
                    Icon::new(file_icon(&row.name, cx))
                        .size(IconSize::Sm)
                        .color(colors.fg_muted)
                };
                let path = row.path.clone();
                let is_dir = row.is_dir;
                let this = this.clone();
                div()
                    .id(SharedString::from(format!("tree:{}", row.path.display())))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.0))
                    .pl(px(indent))
                    .pr_2()
                    .rounded(theme.radius(Radius::Sm))
                    .cursor_pointer()
                    .when(is_active, |line| line.bg(colors.hover))
                    .hover(|style| style.bg(colors.hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |_, window, cx| {
                        let path = path.clone();
                        let _ =
                            this.update(cx, |this, cx| this.tree_click(path, is_dir, window, cx));
                    })
                    .child(chevron)
                    .child(file)
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(theme.text_size(TextSize::Sm))
                            .text_color(if is_dir { colors.fg_muted } else { colors.fg })
                            .child(row.name),
                    )
                    .into_any_element()
            })
            .collect();

        let body = if self.workspace.is_some() {
            div()
                .id("explorer-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_1()
                .py_0p5()
                .children(tree_rows)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .text_color(colors.fg_subtle)
                        .child("未打开文件夹"),
                )
                .child({
                    let this = this.clone();
                    Button::new("explorer-open-folder", "打开文件夹")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                        })
                })
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .h_full()
            .child(header)
            .child(workspace_row)
            .child(body)
            .child(
                div()
                    .flex_none()
                    .border_t_1()
                    .border_color(colors.border)
                    .px_2()
                    .py_1()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_subtle)
                    .child(format!("{file_count} files")),
            )
            .into_any_element()
    }

    fn explorer_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let this = cx.entity();
        let open = {
            let this = this.clone();
            IconButton::new("rail-open", IconName::FolderOpen)
                .size(ControlSize::Sm)
                .tooltip("打开文件夹")
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                })
        };
        let search = {
            let this = this.clone();
            IconButton::new("rail-search", IconName::Search)
                .size(ControlSize::Sm)
                .tooltip("快速打开")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_quick_open(cx));
                })
        };
        let settings = {
            let this = this.clone();
            IconButton::new("rail-settings", IconName::Settings)
                .size(ControlSize::Sm)
                .tooltip("设置")
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_settings(window, cx));
                })
        };
        div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .pt_2()
            .gap_1()
            .child(
                Icon::new(IconName::Code)
                    .size(IconSize::Sm)
                    .color(colors.accent),
            )
            .child(open)
            .child(search)
            .child(settings)
            .into_any_element()
    }

    fn editor_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.docs.is_empty() {
            return self.welcome(cx);
        }
        let this = cx.entity();
        let tabs: Vec<EditorTab> = self
            .docs
            .iter()
            .map(|doc| {
                let icon = doc
                    .path
                    .as_ref()
                    .map(|_| file_icon(&doc.title, cx))
                    .unwrap_or(IconName::FileText);
                EditorTab::new(doc.id.clone(), doc.title.clone())
                    .icon(icon)
                    .dirty(doc.dirty)
                    .pinned(doc.pinned)
                    .preview(doc.preview)
            })
            .collect();
        let selected = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.id.clone())
            .unwrap_or_default();
        let on_select = {
            let this = this.clone();
            move |id: &SharedString, window: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| this.select_doc(&id, window, cx));
            }
        };
        let on_close = {
            let this = this.clone();
            move |id: &SharedString, window: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| this.close_doc_id(&id, window, cx));
            }
        };
        let on_pin = {
            let this = this.clone();
            move |id: &SharedString, _: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| this.unpin_doc(&id, cx));
            }
        };
        let on_keep = {
            let this = this.clone();
            move |id: &SharedString, _: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| this.promote_doc(&id, cx));
            }
        };
        let on_reorder = {
            let this = this.clone();
            move |from: usize, to: usize, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.reorder_doc(from, to, cx));
            }
        };
        let on_empty = {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.new_file(window, cx));
            }
        };
        let tabs = EditorTabs::new("editor-tabs", tabs)
            .selected(selected)
            .on_select(on_select)
            .on_close(on_close)
            .on_pin(on_pin)
            .on_keep(on_keep)
            .on_reorder(on_reorder)
            .on_empty(on_empty);
        let editor = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.editor.clone());
        let scrollbar = editor.as_ref().map(|editor| {
            let handle = editor.read(cx).scroll_handle();
            Scrollbar::new("editor-scrollbar", &handle, Axis::Vertical).auto()
        });
        let wheel = editor.as_ref().map(|editor| {
            let app = cx.entity();
            let editor = editor.clone();
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _cx| {
                    let app = app.clone();
                    let editor = editor.clone();
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                            return;
                        }
                        if event.modifiers.shift
                            || event.modifiers.control
                            || event.modifiers.platform
                        {
                            return;
                        }
                        let delta = f32::from(event.delta.pixel_delta(window.line_height()).y);
                        if delta.abs() < 0.01 || app.read(cx).overlay_is_open() {
                            return;
                        }
                        if !app.read(cx).settings.smooth_scroll {
                            let _ = app.update(cx, |this, cx| {
                                this.cursor_trail = None;
                                this.caret_glide = None;
                                cx.notify();
                            });
                            return;
                        }
                        cx.stop_propagation();
                        let handle = editor.read(cx).scroll_handle();
                        let editor = editor.clone();
                        let _ = app
                            .update(cx, |this, cx| this.smooth_scroll(editor, handle, delta, cx));
                    });
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        });
        let find = self.find_overlay(cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(tabs)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .children(editor)
                    .children(wheel)
                    .children(scrollbar)
                    .children(find),
            )
            .into_any_element()
    }

    fn welcome(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "未打开文件夹".to_string());
        let this = cx.entity();
        let open = {
            let this = this.clone();
            Button::new("welcome-open", "打开文件夹")
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                })
        };
        let new_file = {
            let this = this.clone();
            Button::new("welcome-new", "新建文件")
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.new_file(window, cx));
                })
        };
        let commands = {
            let this = this.clone();
            Button::new("welcome-commands", "命令面板")
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_commands(cx));
                })
        };
        let recent = self.settings.last_folder.clone().and_then(|folder| {
            let path = PathBuf::from(&folder);
            path.is_dir().then_some((path, folder))
        });
        let recent = recent.map(|(path, _label)| {
            let this = this.clone();
            let folder = path.display().to_string();
            Button::new("welcome-recent", "重新打开上次文件夹")
                .variant(ButtonVariant::Link)
                .on_click(move |_, _, cx| {
                    let path = path.clone();
                    let folder = folder.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.load_workspace(path.clone(), false, cx);
                        log::info!("工作区：重新打开 {folder}");
                    });
                })
        });
        let hint_keys = if cfg!(target_os = "macos") {
            "Cmd+P 快速打开  ·  Cmd+Shift+P 命令面板  ·  Cmd+S 保存"
        } else {
            "Ctrl+P 快速打开  ·  Ctrl+Shift+P 命令面板  ·  Ctrl+S 保存"
        };
        let background = if self.translucent() {
            colors.bg.opacity(0.72)
        } else {
            colors.bg
        };
        let entrance = motion::duration(motion::BASE, cx);
        let column = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .max_w(px(560.0))
            .px_6()
            .child(
                Icon::new(IconName::Code)
                    .size(IconSize::Xl)
                    .color(colors.accent),
            )
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Xxl))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.fg)
                    .child("ElyCode"),
            )
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Sm))
                    .text_color(colors.fg_muted)
                    .child("安静、快速的代码与文本编辑器。"),
            )
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_subtle)
                    .child(workspace),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(open)
                    .child(new_file)
                    .child(commands),
            )
            .children(recent)
            .child(
                div()
                    .mt_3()
                    .font_family(theme.mono_family.clone())
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_subtle)
                    .child(hint_keys),
            );
        div()
            .flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .bg(background)
            .child(column.with_animation(
                ("welcome-in", 0u64),
                Animation::new(entrance).with_easing(motion::ease_out_cubic),
                |column, t| column.opacity(t).pt(motion::NUDGE * (1.0 - t)),
            ))
            .into_any_element()
    }

    fn status_bar(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = &theme.colors;
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "未打开文件夹".to_string());
        let active = self.active.and_then(|ix| self.docs.get(ix));
        let language = active
            .map(|doc| doc.language.clone())
            .unwrap_or_else(|| SharedString::from("—"));
        let dirty = active.map(|doc| doc.dirty).unwrap_or(false);
        let (line, column) = self.cursor;
        let mut bar = StatusBar::new()
            .left(
                StatusBarItem::new("status-workspace")
                    .icon(IconName::Folder)
                    .label(workspace)
                    .tooltip("工作区"),
            )
            .left(
                StatusBarItem::new("status-files")
                    .icon(IconName::FileText)
                    .label(format!("{} 个文件", self.files.len()))
                    .tooltip("工作区文件数"),
            )
            .right(
                StatusBarItem::new("status-language")
                    .icon(IconName::Code)
                    .label(language)
                    .tooltip("语言"),
            )
            .right(
                StatusBarItem::new("status-position")
                    .label(format!("第 {line} 行，第 {column} 列"))
                    .tooltip("光标位置"),
            )
            .right(
                StatusBarItem::new("status-encoding")
                    .label("UTF-8")
                    .tooltip("编码"),
            )
            .right(
                StatusBarItem::new("status-ending")
                    .label("LF")
                    .tooltip("行尾"),
            );
        if dirty {
            bar = bar.right(
                StatusBarItem::new("status-dirty")
                    .icon(IconName::Circle)
                    .label("未保存")
                    .tooltip("有未保存的修改"),
            );
        }
        let problems = self
            .active_path()
            .and_then(|path| self.lsp_problems.get(&path).copied())
            .unwrap_or(0);
        if problems > 0 {
            bar = bar.right(
                StatusBarItem::new("status-problems")
                    .icon(IconName::CircleAlert)
                    .label(format!("{problems} 个问题"))
                    .tooltip("语言服务器诊断"),
            );
        }
        if self.lsp.is_some() {
            bar = bar.right(
                StatusBarItem::new("status-lsp")
                    .icon(IconName::Code)
                    .label(if self.lsp_initialized {
                        "LSP 就绪"
                    } else {
                        "LSP 启动中"
                    })
                    .tooltip("语言服务器状态"),
            );
        }
        if let Some(notice) = &self.notice {
            let color = if notice.error {
                colors.danger
            } else {
                colors.success
            };
            bar = bar.left(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .text_color(color)
                    .child(
                        Icon::new(if notice.error {
                            IconName::CircleAlert
                        } else {
                            IconName::CircleCheck
                        })
                        .size(IconSize::Xs)
                        .color(color),
                    )
                    .child(notice.text.clone()),
            );
        }
        bar.into_any_element()
    }

    fn overlay_element(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let kind = self.overlay_kind()?;
        let overlay = match kind {
            OverlayKind::QuickOpen => self.quick_open_overlay(cx),
            OverlayKind::Commands => self.command_palette_overlay(cx),
            OverlayKind::Search => self
                .search_overlay(cx)
                .unwrap_or_else(|| div().into_any_element()),
            OverlayKind::Outline => self
                .outline_overlay(cx)
                .unwrap_or_else(|| div().into_any_element()),
            OverlayKind::Symbols => self
                .symbols_overlay(cx)
                .unwrap_or_else(|| div().into_any_element()),
            OverlayKind::Completion => self
                .completion_overlay(cx)
                .unwrap_or_else(|| div().into_any_element()),
            OverlayKind::Hover => self
                .hover_overlay(cx)
                .unwrap_or_else(|| div().into_any_element()),
            OverlayKind::OpenFolder
            | OverlayKind::SaveAs
            | OverlayKind::GoToLine
            | OverlayKind::BackgroundImage => self.prompt_overlay(cx),
            OverlayKind::CloseTab(ix) => self.close_tab_overlay(ix, cx),
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(overlay)
                .into_any_element(),
        )
    }

    fn quick_open_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let paths = self.quick_paths();
        let recent = self.recent_paths();
        let close = cx.entity();
        let open = cx.entity();
        QuickOpen::new("quick-open", paths, move |_window, cx| {
            let _ = close.update(cx, |this, cx| this.dismiss_overlay(cx));
        })
        .recent(recent)
        .on_open(move |path, window, cx| {
            let path = path.clone();
            let _ = open.update(cx, |this, cx| this.open_relative(&path, window, cx));
        })
        .into_any_element()
    }

    fn command_palette_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mac = cfg!(target_os = "macos");
        let pinned = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .is_some_and(|doc| doc.pinned);
        let key = |stroke: &str| -> SharedString {
            if mac {
                SharedString::from(format!("cmd-{stroke}"))
            } else {
                SharedString::from(format!("ctrl-{stroke}"))
            }
        };
        let close = cx.entity();
        let run = cx.entity();
        CommandPalette::new("command-palette", move |_window, cx| {
            let _ = close.update(cx, |this, cx| this.dismiss_overlay(cx));
        })
        .group(
            "文件",
            [
                Command::new("file.new", "新建文件")
                    .icon(IconName::FilePlus)
                    .keys(key("n")),
                Command::new("file.open_folder", "打开文件夹…")
                    .icon(IconName::FolderOpen)
                    .keys(key("o")),
                Command::new("file.save", "保存")
                    .icon(IconName::Save)
                    .keys(key("s")),
                Command::new("file.save_as", "另存为…")
                    .icon(IconName::Save)
                    .keys(if mac {
                        SharedString::from("cmd-shift-s")
                    } else {
                        SharedString::from("ctrl-shift-s")
                    }),
                Command::new("file.close", "关闭标签页")
                    .icon(IconName::X)
                    .keys(key("w")),
                Command::new(
                    "file.pin",
                    if pinned {
                        "取消固定当前标签"
                    } else {
                        "固定当前标签"
                    },
                )
                .icon(IconName::Pin),
                Command::new("file.preview", "转为预览标签").icon(IconName::Eye),
            ],
        )
        .group(
            "编辑",
            [
                Command::new("edit.find", "查找…")
                    .icon(IconName::Search)
                    .keys(key("f")),
                Command::new("edit.replace", "替换…")
                    .icon(IconName::SquarePen)
                    .keys(if mac {
                        SharedString::from("cmd-alt-f")
                    } else {
                        SharedString::from("ctrl-h")
                    }),
                Command::new("edit.goto_line", "跳转到行…")
                    .icon(IconName::ListOrdered)
                    .keys(key("g")),
                Command::new("edit.workspace_search", "在工作区中搜索…")
                    .icon(IconName::Search)
                    .keys(if mac {
                        SharedString::from("cmd-shift-f")
                    } else {
                        SharedString::from("ctrl-shift-f")
                    }),
                Command::new("edit.outline", "符号大纲…")
                    .icon(IconName::ListOrdered)
                    .keys(if mac {
                        SharedString::from("cmd-shift-o")
                    } else {
                        SharedString::from("ctrl-shift-o")
                    }),
                Command::new("edit.symbols", "工作区符号…")
                    .icon(IconName::Braces)
                    .keys(key("t")),
                Command::new("edit.definition", "转到定义")
                    .icon(IconName::CornerDownRight)
                    .keys("f12"),
                Command::new("edit.complete", "补全…")
                    .icon(IconName::Lightbulb)
                    .keys("ctrl-space"),
                Command::new("edit.hover", "悬停文档…")
                    .icon(IconName::CircleHelp)
                    .keys(if mac {
                        SharedString::from("cmd-shift-h")
                    } else {
                        SharedString::from("ctrl-shift-h")
                    }),
                Command::new("edit.restart_lsp", "重启语言服务器").icon(IconName::RefreshCw),
            ],
        )
        .group(
            "视图",
            [
                Command::new("view.quick_open", "快速打开…")
                    .icon(IconName::Search)
                    .keys(key("p")),
                Command::new("view.commands", "命令面板…")
                    .icon(IconName::Command)
                    .keys(if mac {
                        SharedString::from("cmd-shift-p")
                    } else {
                        SharedString::from("ctrl-shift-p")
                    }),
                Command::new("view.sidebar", "显示或隐藏侧栏")
                    .icon(IconName::PanelLeft)
                    .keys(key("b")),
                Command::new("view.glass", "切换毛玻璃")
                    .icon(IconName::Layers)
                    .keys(if mac {
                        SharedString::from("cmd-shift-g")
                    } else {
                        SharedString::from("ctrl-shift-g")
                    }),
                Command::new("view.settings", "设置")
                    .icon(IconName::Settings)
                    .keys(if mac {
                        SharedString::from("cmd-,")
                    } else {
                        SharedString::from("ctrl-,")
                    }),
                Command::new("view.appearance", "外观设置…").icon(IconName::Palette),
            ],
        )
        .group(
            "应用",
            [Command::new("app.quit", "退出 ElyCode")
                .icon(IconName::LogOut)
                .keys(if mac {
                    SharedString::from("cmd-q")
                } else {
                    SharedString::from("ctrl-q")
                })],
        )
        .on_run(move |value, window, cx| {
            let value = value.clone();
            let _ = run.update(cx, |this, cx| this.run_command(&value, window, cx));
        })
        .into_any_element()
    }

    /// 按当前系统外观恢复单套 Ely 主题。
    fn restore_ely_theme(&mut self, cx: &mut Context<Self>) {
        self.settings.theme = if self.system_mode == Mode::Dark {
            theme_presets::ELY_DARK.to_string()
        } else {
            theme_presets::ELY_LIGHT.to_string()
        };
        self.custom_theme_ui = None;
        self.apply_active_theme(cx);
        self.persist();
        self.set_notice(
            "已恢复 Ely 主题（按当前系统选择 Ely Light / Ely Dark）",
            false,
            cx,
        );
    }

    fn set_ui_font(&mut self, family: String, cx: &mut Context<Self>) {
        self.settings.ui_font = Some(family.clone());
        Theme::update(cx, |theme| theme.font_family = family.into());
        self.persist();
        cx.notify();
    }

    fn reset_ui_font(&mut self, cx: &mut Context<Self>) {
        self.settings.ui_font = None;
        Theme::update(cx, |theme| theme.font_family = "Inter".into());
        self.persist();
        cx.notify();
    }

    fn set_mono_font(&mut self, family: String, cx: &mut Context<Self>) {
        self.settings.mono_font = Some(family.clone());
        Theme::update(cx, |theme| theme.mono_family = family.into());
        self.persist();
        cx.notify();
    }

    fn reset_mono_font(&mut self, cx: &mut Context<Self>) {
        self.settings.mono_font = None;
        Theme::update(cx, |theme| theme.mono_family = "JetBrains Mono".into());
        self.persist();
        cx.notify();
    }

    fn set_background_opacity(&mut self, value: f32, cx: &mut Context<Self>) {
        self.settings.background_opacity = value.clamp(0.2, 1.0);
        self.persist();
        cx.notify();
    }

    fn set_cursor_trail(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.cursor_trail = on;
        if !on {
            self.cursor_trail = None;
            self.trail_last = None;
        }
        self.persist();
        cx.notify();
    }
    /// 是否有模态/命令浮层打开；打开时滚轮交给浮层自己处理。
    fn overlay_is_open(&self) -> bool {
        !matches!(self.overlay, Overlay::None)
    }

    /// 把一格滚轮变成一小段缓动滚动，而不是瞬间跳三行。
    fn smooth_scroll(
        &mut self,
        editor: Entity<CodeEditor>,
        handle: ScrollHandle,
        delta: f32,
        cx: &mut Context<Self>,
    ) {
        self.cursor_trail = None;
        self.caret_glide = None;
        cx.notify();
        let max = f32::from(handle.max_offset().y).max(0.0);
        if max <= 0.0 {
            return;
        }
        let from = f32::from(handle.offset().y);
        let target = (from + delta).clamp(-max, 0.0);
        log::debug!("平滑滚动：{from:.1} + {delta:.1} -> {target:.1}（上限 {max:.1}）");
        if (target - from).abs() < 0.01 {
            return;
        }
        if cx.theme().reduced_motion {
            handle.set_offset(point(handle.offset().x, px(target)));
            let _ = editor.update(cx, |_, cx| cx.notify());
            return;
        }
        let epoch = self.scroll_epoch.fetch_add(1, Ordering::Relaxed) + 1;
        let shared = self.scroll_epoch.clone();
        let duration = 130.0f32;
        cx.spawn(async move |_, cx| {
            let start = Instant::now();
            loop {
                if shared.load(Ordering::Relaxed) != epoch {
                    return;
                }
                let t = (start.elapsed().as_secs_f32() * 1000.0 / duration).min(1.0);
                let y = from + (target - from) * motion::ease_out_cubic(t);
                let current = handle.offset();
                handle.set_offset(point(current.x, px(y)));
                editor.update(cx, |_, cx| cx.notify());
                if t >= 1.0 {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(12))
                    .await;
            }
        })
        .detach();
    }

    /// 打开背景图片路径输入框。
    fn open_background_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = self.settings.background_image.clone().unwrap_or_default();
        self.open_prompt(
            PromptKind::BackgroundImage,
            initial,
            "图片文件路径（PNG/JPG/WebP）",
            window,
            cx,
        );
    }

    /// 设置窗口左侧的栏目列表；选中项使用强调色和可配置的选中文字色。
    fn settings_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let selected = self.settings_page;
        let selected_text = colors.on_accent;
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        let rows = SETTINGS_SECTIONS
            .iter()
            .map(|(page, key, name, icon)| {
                let this = cx.entity();
                let page = *page;
                let on = page == selected;
                let ink = if on { selected_text } else { colors.fg_muted };
                div()
                    .id(SharedString::from(format!("settings-nav-{key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded(radius)
                    .cursor_pointer()
                    .when(on, |row| row.bg(colors.accent).text_color(selected_text))
                    .when(!on, |row| {
                        row.text_color(colors.fg_muted)
                            .hover(|row| row.bg(colors.hover).text_color(colors.fg))
                    })
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.settings_page = page;
                            cx.notify();
                        });
                    })
                    .child(Icon::new(*icon).size(IconSize::Sm).color(ink))
                    .child(div().text_size(text_sm).child(*name))
            })
            .collect::<Vec<_>>();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(rows)
            .into_any_element()
    }

    /// 设置窗口右侧的当前页面。
    fn settings_page_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = match self.settings_page {
            SettingsPage::Appearance => self.settings_appearance(window, cx),
            SettingsPage::Editor => self.settings_editor(cx),
        };
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(page)
            .into_any_element()
    }

    /// 独立的设置窗口，布局与 ELYTerminal 一致：左侧栏目、右侧页面。
    fn render_settings_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        window.set_window_title(SETTINGS_TITLE);
        self.apply_glass_tokens(cx);
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let mono = cx.theme().mono_family.clone();
        let config = settings::config_path()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|| "此平台没有配置目录".to_string());
        let nav = self.settings_nav(cx);
        let page = self.settings_page_content(window, cx);
        let nav_column = ShellColumn::new("settings-nav-column")
            .width(px(230.0))
            .title("设置")
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .p_2()
                    .child(
                        div()
                            .id("settings-window-nav")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(nav),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_2()
                            .border_t_1()
                            .border_color(colors.border)
                            .child(
                                div()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child("设置文件"),
                            )
                            .child(
                                div()
                                    .max_w(px(196.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .font_family(mono)
                                    .text_size(text_xs)
                                    .text_color(colors.fg_muted)
                                    .child(config),
                            ),
                    ),
            );
        let page_column = ShellColumn::new("settings-page-column")
            .title(self.settings_page.title())
            .child(
                div()
                    .id(SharedString::from(format!(
                        "settings-window-page-{}",
                        self.settings_page.key()
                    )))
                    .size_full()
                    .overflow_y_scroll()
                    .p_6()
                    .child(page),
            );
        let mut shell = ColumnShell::new("settings-window")
            .column(nav_column)
            .column(page_column);
        if self.translucent() {
            shell = shell.glass();
        }
        let content = ResizeBorder::new().child(
            FocusScope::new(&self.settings_focus)
                .root()
                .size_full()
                .child(shell),
        );
        let overlays = if self.overlay_window == Some(window.window_handle()) {
            self.overlay_element(cx)
        } else {
            None
        };
        div()
            .size_full()
            .when(!self.translucent(), |root| root.bg(colors.bg))
            .key_context("Settings")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                if matches!(this.overlay, Overlay::Prompt(_)) {
                    this.dismiss_overlay(cx);
                } else {
                    window.remove_window();
                }
                cx.stop_propagation();
            }))
            .child(content)
            .children(overlays)
            .into_any_element()
    }

    /// 外观设置：ELYTerminal 风格的主题网格、自定义主题和窗口背景。
    fn settings_appearance(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_custom_theme_ui(window, cx);
        let this = cx.entity();
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let restore = {
            let this = this.clone();
            Button::new("settings-restore-ely", "恢复 Ely 主题")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.restore_ely_theme(cx));
                })
        };
        let main_grid = self.theme_grid(cx);
        let theme_section = SettingsSection::new("主题")
            .description("主题自身决定明暗；选中哪套主题，界面就使用它自带的浅色或深色。")
            .row(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("主题"),
                    )
                    .child(main_grid),
            )
            .row(
                SettingsRow::new("恢复 Ely 主题")
                    .description("按当前系统外观选择 Ely Light 或 Ely Dark。")
                    .control(restore),
            );
        let glass = {
            let this = this.clone();
            Switch::new("settings-glass", self.settings.glass)
                .name("毛玻璃")
                .on_change(move |on, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_glass(on, window, cx));
                })
        };
        let background = self
            .settings
            .background_image
            .clone()
            .unwrap_or_else(|| "未设置".to_string());
        let choose_background = {
            let this = this.clone();
            Button::new("settings-background", "选择图片…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_background_prompt(window, cx));
                })
        };
        let clear_background = {
            let this = this.clone();
            Button::new("settings-background-clear", "清除")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_background_image(None, window, cx));
                })
        };
        let opacity = {
            let this = this.clone();
            Slider::new(
                "settings-background-opacity",
                self.settings.background_opacity as f64,
            )
            .label("背景不透明度")
            .range(0.2, 1.0)
            .step(0.02)
            .on_change(move |value, _, cx| {
                let _ = this.update(cx, |this, cx| this.set_background_opacity(value as f32, cx));
            })
        };
        let background_section = SettingsSection::new("窗口与背景")
            .description("毛玻璃会让标题栏、侧栏、编辑区、标签栏和状态栏一起透出桌面。")
            .row(
                SettingsRow::new("毛玻璃")
                    .description("Windows 10 使用 Acrylic；关闭后窗口与所有面板恢复不透明。")
                    .control(glass),
            )
            .row(
                SettingsRow::new("背景图片")
                    .description("图片会显示在界面后面，编辑区也会透出它。")
                    .control(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .max_w(px(360.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child(background),
                            )
                            .child(choose_background)
                            .child(clear_background),
                    ),
            )
            .row(
                SettingsRow::new("背景不透明度")
                    .description("数值越高，背景图片和半透明面板越明显。")
                    .control(div().w(px(280.0)).child(opacity)),
            );
        let mut body = div().flex().flex_col().gap_6().child(theme_section);
        if let Some(editor) = self.custom_theme_editor(cx) {
            body = body.child(editor);
        }
        body.child(background_section).into_any_element()
    }

    /// 编辑器设置：字体、光标、滚动与语言服务。
    fn settings_editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let Some(appearance) = &self.appearance else {
            return div().into_any_element();
        };
        let (ui_input, mono_input) = (appearance.ui_font.clone(), appearance.mono_font.clone());
        let ui_selected = self
            .settings
            .ui_font
            .clone()
            .unwrap_or_else(|| cx.theme().font_family.to_string());
        let ui_font = {
            let this = this.clone();
            FontPicker::new("settings-ui-font", &ui_input)
                .selected(ui_selected)
                .on_change(move |family, _, cx| {
                    let family = family.to_string();
                    let _ = this.update(cx, |this, cx| this.set_ui_font(family, cx));
                })
        };
        let reset_ui = {
            let this = this.clone();
            Button::new("settings-ui-font-reset", "默认")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.reset_ui_font(cx));
                })
        };
        let mono_selected = self
            .settings
            .mono_font
            .clone()
            .unwrap_or_else(|| cx.theme().mono_family.to_string());
        let mono_font = {
            let this = this.clone();
            FontPicker::new("settings-mono-font", &mono_input)
                .selected(mono_selected)
                .on_change(move |family, _, cx| {
                    let family = family.to_string();
                    let _ = this.update(cx, |this, cx| this.set_mono_font(family, cx));
                })
        };
        let reset_mono = {
            let this = this.clone();
            Button::new("settings-mono-font-reset", "默认")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.reset_mono_font(cx));
                })
        };
        let ui_size = {
            let this = this.clone();
            let mut control = SegmentedControl::new(
                "settings-ui-font-px",
                format!("{}", self.settings.ui_font_px as i32),
            );
            for px in UI_FONT_SIZES {
                control = control.segment(format!("{px}"), format!("{px} px"), None);
            }
            control.size(ControlSize::Sm).on_change(move |key, _, cx| {
                if let Ok(px) = key.parse::<f32>() {
                    let _ = this.update(cx, |this, cx| this.set_ui_font_px(px, cx));
                }
            })
        };
        let editor_size = {
            let this = this.clone();
            let mut control = SegmentedControl::new(
                "settings-editor-font-px",
                format!("{}", self.settings.editor_font_px as i32),
            );
            for px in EDITOR_FONT_SIZES {
                control = control.segment(format!("{px}"), format!("{px} px"), None);
            }
            control.size(ControlSize::Sm).on_change(move |key, _, cx| {
                if let Ok(px) = key.parse::<f32>() {
                    let _ = this.update(cx, |this, cx| this.set_editor_font_px(px, cx));
                }
            })
        };
        let trail = {
            let this = this.clone();
            Switch::new("settings-cursor-trail", self.settings.cursor_trail)
                .name("光标拖尾")
                .on_change(move |on, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_cursor_trail(on, cx));
                })
        };
        let glide = {
            let this = this.clone();
            Switch::new("settings-cursor-glide", self.settings.cursor_glide)
                .name("光标滑动")
                .on_change(move |on, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_cursor_glide(on, cx));
                })
        };
        let smooth = {
            let this = this.clone();
            Switch::new("settings-smooth-scroll", self.settings.smooth_scroll)
                .name("平滑滚动")
                .on_change(move |on, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_smooth_scroll(on, cx));
                })
        };
        let lsp = {
            let this = this.clone();
            Switch::new("settings-lsp", self.settings.lsp_enabled)
                .name("语言服务器")
                .on_change(move |on, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_lsp_enabled(on, cx));
                })
        };
        let fonts = SettingsSection::new("字体")
            .row(
                SettingsRow::new("界面字体")
                    .description("标题、侧栏、标签和状态栏使用的字体。")
                    .control(
                        div()
                            .w(px(360.0))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(ui_font)
                            .child(reset_ui),
                    ),
            )
            .row(
                SettingsRow::new("代码字体")
                    .description("编辑器正文和行号使用的等宽字体。")
                    .control(
                        div()
                            .w(px(360.0))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(mono_font)
                            .child(reset_mono),
                    ),
            )
            .row(
                SettingsRow::new("界面字号")
                    .description(format!(
                        "界面基准字号，当前 {} px；会影响整个界面。",
                        self.settings.ui_font_px as i32
                    ))
                    .control(ui_size),
            )
            .row(
                SettingsRow::new("代码字号")
                    .description(format!(
                        "编辑器正文与行号的绝对字号，当前 {} px。",
                        self.settings.editor_font_px as i32
                    ))
                    .control(editor_size),
            );
        let cursor = SettingsSection::new("光标")
            .description("ELYTerminal 风格的 90ms smoothstep 滑动与拖尾光晕。")
            .row(
                SettingsRow::new("光标滑动")
                    .description("移动光标时让它平滑滑到新的行列；关闭后立即跳转。")
                    .control(glide),
            )
            .row(
                SettingsRow::new("光标拖尾")
                    .description("滑动后留下短暂的光晕尾迹。")
                    .control(trail),
            );
        let scrolling = SettingsSection::new("滚动").row(
            SettingsRow::new("平滑滚动")
                .description("滚轮以 130ms 缓动滚动；关闭后恢复逐格跳转。")
                .control(smooth),
        );
        let language = SettingsSection::new("语言服务")
            .description("当前只接入 Rust 的 rust-analyzer。")
            .row(
                SettingsRow::new("语言服务器")
                    .description(format!("启动命令：{}", self.settings.lsp_command))
                    .control(lsp),
            );
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(fonts)
            .child(cursor)
            .child(scrolling)
            .child(language)
            .into_any_element()
    }

    /// 完整的主题网格，内置与自定义主题混在一起，不按明暗分组。
    fn theme_grid(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let colors = cx.theme().colors.clone();
        let radius = cx.theme().radius(Radius::Lg);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let chosen = self.settings.theme.clone();
        let mut shown: Vec<theme_presets::ThemePreset> = theme_presets::all().to_vec();
        shown.extend(
            self.settings
                .custom_themes
                .iter()
                .filter_map(|theme| theme.preset()),
        );
        let mut cards = Vec::new();
        for theme in shown {
            let selected = chosen == theme.id;
            let id = format!("theme-{}", theme.id);
            let preview = theme_preview(&theme.palette);
            let theme_id = theme.id.to_string();
            let this = this.clone();
            cards.push(
                RadioCard::new(id, selected, theme.name.clone())
                    .preview(preview)
                    .on_select(move |_, cx| {
                        let _ = this.update(cx, |this, cx| this.select_theme(&theme_id, cx));
                    })
                    .into_any_element(),
            );
        }
        {
            let this = this.clone();
            cards.push(
                div()
                    .id("settings-theme-add")
                    .min_h(px(112.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_4()
                    .rounded(radius)
                    .border_1()
                    .border_dashed()
                    .border_color(colors.border)
                    .text_color(colors.fg_muted)
                    .cursor_pointer()
                    .hover(|card| card.border_color(colors.border_strong))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .child(Icon::new(IconName::Plus))
                    .child(div().text_size(text_sm).child("创建主题"))
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| this.add_custom_theme(cx));
                    })
                    .into_any_element(),
            );
        }
        SimpleGrid::new("settings-theme-grid", px(188.0), px(12.0))
            .children(cards)
            .into_any_element()
    }

    /// 活动主题是自定义主题时的名称、21 色 + 选中文字编辑和删除。
    fn custom_theme_editor(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.active_theme_id();
        let custom = self
            .settings
            .custom_themes
            .iter()
            .find(|theme| theme.id == active)?
            .clone();
        let name = self.custom_theme_ui.as_ref()?.name.clone();
        let palette = custom
            .preset()
            .map_or_else(|| cx.theme().palette(), |theme| theme.palette);
        let this = cx.entity();
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let slot = self.theme_slot.min(theme_presets::CUSTOM_SLOTS - 1);
        let swatches = (0..theme_presets::CUSTOM_SELECTED_TEXT_SLOT).map(|ix| {
            let this = this.clone();
            let id = format!("custom-swatch-{}-{ix}", custom.id);
            ColorSwatch::new(id, custom.color(ix))
                .size(ControlSize::Sm)
                .selected(ix == slot)
                .tooltip(theme_presets::CUSTOM_SLOT_NAMES[ix])
                .on_click(move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.theme_slot = ix;
                        cx.notify();
                    });
                })
        });
        let selected_text_swatch = {
            let this = this.clone();
            let id = format!(
                "custom-swatch-{}-{}",
                custom.id,
                theme_presets::CUSTOM_SELECTED_TEXT_SLOT
            );
            ColorSwatch::new(id, custom.color(theme_presets::CUSTOM_SELECTED_TEXT_SLOT))
                .size(ControlSize::Sm)
                .selected(slot == theme_presets::CUSTOM_SELECTED_TEXT_SLOT)
                .tooltip("选中文字")
                .on_click(move |_, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.theme_slot = theme_presets::CUSTOM_SELECTED_TEXT_SLOT;
                        cx.notify();
                    });
                })
        };
        let picker = {
            let this = this.clone();
            let id = format!("custom-picker-{}-{slot}", custom.id);
            ColorPicker::new(id, custom.color(slot))
                .opaque()
                .on_change(move |color, _, cx| {
                    let _ =
                        this.update(cx, |this, cx| this.set_custom_theme_color(slot, color, cx));
                })
        };
        let delete = {
            let this = this.clone();
            let id = custom.id.clone();
            Button::new("custom-theme-delete", "删除主题")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.delete_custom_theme(&id, cx));
                })
        };
        let heading = |text: SharedString| {
            div()
                .text_size(text_sm)
                .font_weight(FontWeight::SEMIBOLD)
                .child(text)
        };
        let left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(heading("UI 预览".into()))
            .child(theme_ui_preview(&palette))
            .child(SettingsRow::new("名称").control(div().w_full().child(Input::new(&name))))
            .child(
                SettingsRow::new("删除")
                    .description("删除后使用它的主题回到 Ely Dark。")
                    .control(delete),
            );
        let right = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(heading(
                format!("颜色 · {}", theme_presets::CUSTOM_SLOT_NAMES[slot]).into(),
            ))
            .child(div().flex().flex_wrap().gap_1p5().children(swatches))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .text_size(text_sm)
                            .text_color(if slot == theme_presets::CUSTOM_SELECTED_TEXT_SLOT {
                                colors.fg
                            } else {
                                colors.fg_muted
                            })
                            .child("选中文字"),
                    )
                    .child(selected_text_swatch)
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("用于高亮背景上的文字"),
                    ),
            )
            .child(div().w_full().h(px(300.0)).child(picker))
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child("选中文字会应用在选中项、主按钮、开关等强调色元素上。"),
            );
        Some(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(heading("自定义主题".into()))
                        .child(
                            div().text_size(text_xs).text_color(colors.fg_muted).child(
                                "左侧是完整 UI 预览，右侧是颜色槽和颜色选择器，两边保持平衡。",
                            ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_stretch()
                        .gap_6()
                        .child(left)
                        .child(right),
                )
                .into_any_element(),
        )
    }

    fn set_cursor_glide(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.cursor_glide = on;
        if !on {
            self.caret_glide = None;
        }
        self.persist();
        cx.notify();
    }

    fn set_smooth_scroll(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.smooth_scroll = on;
        if !on {
            self.scroll_epoch.fetch_add(1, Ordering::Relaxed);
            self.cursor_trail = None;
            self.caret_glide = None;
        }
        self.persist();
        cx.notify();
    }

    /// 代码字号是绝对 px；Ely 的代码基准是 12px，再叠加界面字号缩放。
    fn editor_scale_for_px(&self, cx: &App) -> f32 {
        let font_scale = cx.theme().font_scale.max(0.1);
        (self.settings.editor_font_px / (CODE_BASE_PX * font_scale)).clamp(0.4, 3.0)
    }

    fn sync_editor_scales(&self, cx: &mut Context<Self>) {
        let scale = self.editor_scale_for_px(cx);
        for doc in &self.docs {
            doc.editor
                .update(cx, |editor, cx| editor.set_scale(scale, cx));
        }
    }

    fn set_editor_font_px(&mut self, px: f32, cx: &mut Context<Self>) {
        let px = EDITOR_FONT_SIZES
            .iter()
            .copied()
            .min_by(|a, b| {
                (a - px)
                    .abs()
                    .partial_cmp(&(b - px).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(13.0);
        if (px - self.settings.editor_font_px).abs() < f32::EPSILON {
            return;
        }
        self.settings.editor_font_px = px;
        self.sync_editor_scales(cx);
        self.persist();
        cx.notify();
    }

    fn set_ui_font_px(&mut self, px: f32, cx: &mut Context<Self>) {
        let px = UI_FONT_SIZES
            .iter()
            .copied()
            .min_by(|a, b| {
                (a - px)
                    .abs()
                    .partial_cmp(&(b - px).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(13.0);
        if (px - self.settings.ui_font_px).abs() < f32::EPSILON {
            return;
        }
        self.settings.ui_font_px = px;
        Theme::update(cx, |theme| theme.font_scale = px / UI_BASE_PX);
        self.sync_editor_scales(cx);
        self.persist();
        cx.notify();
    }

    fn prompt_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (input, kind) = match &self.overlay {
            Overlay::Prompt(prompt) => (prompt.input.clone(), prompt.kind),
            _ => return div().into_any_element(),
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let (title, hint) = match kind {
            PromptKind::OpenFolder => ("打开文件夹", "输入本机路径；相对路径按当前文件夹解析。"),
            PromptKind::SaveAs { .. } => ("另存为", "相对路径按工作区解析；缺少的目录会自动创建。"),
            PromptKind::GoToLine => ("跳转到行", "输入行号，或“行:列”，例如 42 或 42:8。"),
            PromptKind::BackgroundImage => (
                "背景图片",
                "输入图片文件路径，支持 PNG、JPG、WebP 等常见格式。",
            ),
        };
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("prompt-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let confirm = {
            let this = this.clone();
            let input = input.clone();
            Button::new("prompt-confirm", "确定")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let text = input.read(cx).text().to_string();
                    let _ = this.update(cx, |this, cx| this.submit_prompt(text, cx));
                })
        };
        let card = div()
            .w(px(520.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_color(colors.fg)
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Lg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(input)
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(hint),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(confirm),
            );
        let dismiss = cx.entity();
        Backdrop::new("prompt-scrim")
            .on_dismiss(move |_window, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn close_tab_overlay(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let title = self
            .docs
            .get(ix)
            .map(|doc| doc.title.clone())
            .unwrap_or_else(|| SharedString::from("this tab"));
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_sm = theme.text_size(TextSize::Sm);
        let text_xs = theme.text_size(TextSize::Xs);
        let this = cx.entity();
        let save = {
            let this = this.clone();
            Button::new("close-save", "保存")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.save_then_close(ix, window, cx));
                })
        };
        let discard = {
            let this = this.clone();
            Button::new("close-discard", "放弃")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.close_now(ix, Some(window), cx));
                })
        };
        let cancel = {
            let this = this.clone();
            Button::new("close-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let card = div()
            .w(px(460.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_color(colors.fg)
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Lg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("保存对 {title} 的修改？")),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .text_color(colors.fg_muted)
                    .child("不保存直接关闭会丢失这些修改。"),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("未命名文档会先要求选择保存路径。"),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(discard)
                    .child(save),
            );
        let dismiss = cx.entity();
        Backdrop::new("close-scrim")
            .on_dismiss(move |_window, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }
}

impl Render for ElyCodeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings_window = cx
            .try_global::<SettingsWindowMarker>()
            .is_some_and(|marker| marker.0 == window.window_handle().window_id());
        if settings_window {
            return self.render_settings_window(window, cx);
        }
        if self.overlay_window.is_some_and(|owner| {
            owner != self.main_window
                && !cx
                    .windows()
                    .iter()
                    .any(|window| window.window_id() == owner.window_id())
        }) {
            self.overlay = Overlay::None;
            self.overlay_window = None;
        }
        self.apply_glass_tokens(cx);
        self.apply_caret_visibility(cx);
        let colors = cx.theme().colors.clone();
        let font = cx.theme().font_family.clone();
        let base = cx.theme().text_size(TextSize::Base);
        let translucent = self.translucent();
        let title = match self.active.and_then(|ix| self.docs.get(ix)) {
            Some(doc) if doc.dirty => format!("• {} — {TITLE}", doc.title),
            Some(doc) => format!("{} — {TITLE}", doc.title),
            None => TITLE.to_string(),
        };
        if window.window_title() != title.as_str() {
            window.set_window_title(title.as_str());
        }
        if std::mem::take(&mut self.focus_root) {
            window.focus(&self.focus, cx);
        }
        if let Some(location) = self.pending_lsp_open.take() {
            self.open_lsp_location(location, window, cx);
        }
        if std::mem::take(&mut self.pending_focus) {
            let focus = self
                .active
                .and_then(|ix| self.docs.get(ix))
                .map(|doc| doc.editor.read(cx).focus_handle(cx))
                .unwrap_or_else(|| self.focus.clone());
            window.focus(&focus, cx);
        }

        let mut frame = ResizeBorder::new();
        if translucent {
            frame = frame.glass();
        }
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.title_bar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(window, cx))
                    .child(self.editor_area(cx)),
            )
            .child(self.status_bar(cx));
        let frame = frame.child(content);
        let main_owns_overlay =
            self.overlay_window.is_none() || self.overlay_window == Some(self.main_window);
        let overlays = if main_owns_overlay {
            self.overlay_element(cx)
        } else {
            None
        };
        let wallpaper = self.wallpaper();

        div()
            .id("elycode-root")
            .relative()
            .size_full()
            .key_context(CONTEXT)
            .font_family(font)
            .text_size(base)
            .text_color(colors.fg)
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| this.save_active(window, cx)))
            .on_action(
                cx.listener(|this, _: &SaveFileAs, window, cx| this.save_as_active(window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.new_file(window, cx)))
            .on_action(
                cx.listener(|this, _: &OpenFolder, window, cx| this.open_folder_prompt(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(ix) = this.active {
                    this.request_close(ix, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.set_sidebar(!this.settings.sidebar, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleGlass, window, cx| {
                this.set_glass(!this.settings.glass, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx)),
            )
            .on_action(cx.listener(|this, _: &QuickOpenPanel, _, cx| this.open_quick_open(cx)))
            .on_action(cx.listener(|this, _: &CommandPalettePanel, _, cx| this.open_commands(cx)))
            .on_action(
                cx.listener(|this, _: &FindInFile, window, cx| this.open_find(window, cx, false)),
            )
            .on_action(
                cx.listener(|this, _: &ReplaceInFile, window, cx| this.open_find(window, cx, true)),
            )
            .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                if this.find.as_ref().is_some_and(|find| find.open) {
                    this.find_step(true, cx);
                } else {
                    this.open_find(window, cx, false);
                }
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, window, cx| {
                if this.find.as_ref().is_some_and(|find| find.open) {
                    this.find_step(false, cx);
                } else {
                    this.open_find(window, cx, false);
                }
            }))
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_goto_prompt(window, cx)),
            )
            .on_action(cx.listener(|this, _: &WorkspaceSearch, window, cx| {
                this.open_workspace_search(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SymbolOutlinePanel, window, cx| {
                    this.open_outline(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &WorkspaceSymbols, window, cx| this.open_symbols(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &GoToDefinition, window, cx| {
                    this.go_to_definition(window, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &Complete, window, cx| this.request_completion(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &HoverDocs, window, cx| this.request_hover(window, cx)),
            )
            .on_action(cx.listener(|this, _: &RestartLsp, window, cx| this.restart_lsp(window, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !matches!(&this.overlay, Overlay::None) {
                    this.dismiss_overlay(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                FocusScope::new(&self.focus).root().size_full().child(
                    div()
                        .relative()
                        .size_full()
                        .children(wallpaper)
                        .child(frame)
                        .children(self.cursor_trail_element(cx))
                        .children(self.caret_glide_element(cx))
                        .children(overlays),
                ),
            )
            .into_any_element()
    }
}

/// `path` 末尾的名称；若没有名称，则返回完整路径。
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// 状态栏为 `path` 显示的语言名称。
fn language_label(path: &Path) -> &'static str {
    if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
        match name {
            "Dockerfile" => return "Dockerfile",
            "Makefile" | "GNUmakefile" => return "Makefile",
            "CMakeLists.txt" => return "CMake",
            _ => {}
        }
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "rs" => "Rust",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JSX",
        "py" | "pyi" | "pyw" => "Python",
        "go" => "Go",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => "C++",
        "cs" => "C#",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "swift" => "Swift",
        "rb" => "Ruby",
        "php" => "PHP",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" => "SCSS",
        "json" => "JSON",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "ini" | "cfg" | "conf" => "INI",
        "md" | "markdown" | "mdown" | "mkd" => "Markdown",
        "sh" | "bash" | "zsh" | "fish" => "Shell",
        "ps1" | "psm1" => "PowerShell",
        "sql" => "SQL",
        "lua" => "Lua",
        "xml" => "XML",
        "tex" | "sty" | "bib" => "LaTeX",
        "txt" | "text" | "log" => "Plain Text",
        _ => "Plain Text",
    }
}

fn extension_is(path: &Path, wanted: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(wanted))
}

/// 扩展未提供语言的文本所用颜色：无，阅读效果如普通文章。
fn no_highlights(_: &str, _: &App) -> Vec<(Range<usize>, Highlight)> {
    Vec::new()
}

/// 把行列与编辑器度量换算成窗口内的近似光标位置。
fn caret_point(
    position: (usize, usize),
    metrics: Metrics,
    top_line: Option<usize>,
) -> Option<TrailPoint> {
    let line_height = f32::from(metrics.line);
    if line_height <= 0.0 || f32::from(metrics.height) <= 0.0 {
        return None;
    }
    let column = position.1.saturating_sub(1) as f32;
    let line = position.0.saturating_sub(1);
    let first = top_line.unwrap_or(line);
    Some(TrailPoint {
        x: f32::from(metrics.left) + column * f32::from(metrics.advance),
        y: f32::from(metrics.top) + line.saturating_sub(first) as f32 * line_height,
        height: line_height,
        line,
    })
}

/// 主题卡片里的迷你编辑窗口，用主题自己的界面色和语法色画出来。
fn theme_preview(palette: &Palette) -> AnyElement {
    let line = |color: gpui::Hsla, width: f32, height: f32| {
        div()
            .w(relative(width))
            .h(px(height))
            .rounded_full()
            .bg(color)
    };
    let code_line = |color: gpui::Hsla, width: f32| {
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(line(color, width, 3.0))
            .child(line(palette.fg_muted, 0.16, 3.0))
    };
    div()
        .w_full()
        .aspect_ratio(2.35)
        .flex()
        .overflow_hidden()
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg)
        .child(
            div()
                .w(relative(0.27))
                .h_full()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .bg(palette.sunken)
                .child(line(palette.accent, 0.55, 4.0))
                .child(line(palette.fg_muted, 0.4, 3.0))
                .child(line(palette.fg_muted, 0.28, 3.0))
                .child(line(palette.fg_muted, 0.36, 3.0))
                .child(line(palette.fg_muted, 0.2, 3.0)),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1p5()
                .p_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(line(palette.accent, 0.25, 4.0))
                        .child(line(palette.fg_muted, 0.18, 3.0)),
                )
                .child(code_line(palette.syntax.keyword, 0.22))
                .child(code_line(palette.syntax.function, 0.3))
                .child(code_line(palette.syntax.string, 0.42))
                .child(code_line(palette.syntax.comment, 0.28))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(line(palette.fg, 0.1, 3.0))
                        .child(div().w(px(1.5)).h(px(9.0)).bg(palette.focus)),
                ),
        )
        .into_any_element()
}

/// 自定义主题编辑器左侧的大块界面预览：标题栏、侧栏选中项、按钮、开关、输入框和代码。
fn theme_ui_preview(palette: &Palette) -> AnyElement {
    let selected_text = palette.on_accent;
    let label = |text: &'static str, color: gpui::Hsla, size: f32| {
        div().text_size(px(size)).text_color(color).child(text)
    };
    let bar = |color: gpui::Hsla, width: f32, height: f32| {
        div()
            .w(relative(width))
            .h(px(height))
            .rounded_full()
            .bg(color)
    };
    let nav_item = |text: &'static str, selected: bool| {
        div()
            .w_full()
            .px_2()
            .py_1()
            .rounded(px(5.0))
            .when(selected, |row| {
                row.bg(palette.accent).text_color(selected_text)
            })
            .when(!selected, |row| row.text_color(palette.fg_muted))
            .text_size(px(9.0))
            .child(text)
    };
    div()
        .w_full()
        .h(px(320.0))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .py_1()
                .bg(palette.surface)
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().size(px(5.0)).rounded_full().bg(palette.accent))
                        .child(label("ElyCode", palette.fg, 9.0)),
                )
                .child(div().flex().gap_1().children(
                    (0..3).map(|_| div().size(px(4.0)).rounded_full().bg(palette.fg_subtle)),
                )),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .w(relative(0.3))
                        .h_full()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .bg(palette.sunken)
                        .child(nav_item("外观设置", true))
                        .child(nav_item("编辑器设置", false))
                        .child(nav_item("扩展", false))
                        .child(div().flex_1())
                        .child(
                            div()
                                .rounded(px(5.0))
                                .bg(palette.accent)
                                .text_color(selected_text)
                                .px_2()
                                .py_1()
                                .text_size(px(8.0))
                                .child("选中按钮"),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .p_3()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(label("theme.rs", palette.fg_muted, 9.0))
                                .child(div().flex_1().h(px(1.0)).bg(palette.border)),
                        )
                        .children(
                            [
                                (palette.syntax.keyword, 0.3),
                                (palette.syntax.function, 0.48),
                                (palette.syntax.string, 0.36),
                                (palette.syntax.comment, 0.42),
                            ]
                            .map(|(color, width)| {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(bar(color, width, 3.0))
                                    .child(bar(palette.fg_muted, 0.16, 3.0))
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(64.0))
                                        .rounded(px(5.0))
                                        .border_1()
                                        .border_color(palette.border)
                                        .bg(palette.surface)
                                        .px_2()
                                        .py_1()
                                        .text_size(px(8.0))
                                        .text_color(palette.fg_muted)
                                        .child("输入内容"),
                                )
                                .child(
                                    div()
                                        .w(px(30.0))
                                        .h(px(15.0))
                                        .rounded_full()
                                        .bg(palette.accent)
                                        .p(px(2.0))
                                        .flex()
                                        .justify_end()
                                        .child(
                                            div().size(px(11.0)).rounded_full().bg(selected_text),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex_1()
                                .rounded(px(5.0))
                                .bg(palette.selection.opacity(0.45))
                                .p_2()
                                .child(
                                    div()
                                        .text_size(px(18.0))
                                        .text_color(selected_text)
                                        .child("选中文字"),
                                ),
                        ),
                ),
        )
        .into_any_element()
}

/// 启动时把设置里的主题和字体一次性装进 Ely 主题。
fn apply_theme_settings(settings: &Settings, cx: &mut App) {
    let theme = theme_presets::find_any(&settings.theme, &settings.custom_themes)
        .or_else(|| theme_presets::find(theme_presets::ELY_DARK).cloned())
        .expect("Ely Dark 是内置主题");
    let mode = theme_presets::mode_of(&theme);
    Theme::set_palette(mode, Some(theme.palette), cx);
    Theme::update(cx, |theme| {
        theme.font_scale = settings.ui_font_px / UI_BASE_PX;
    });
    Theme::set_mode_now(mode, cx);
}

fn lsp_position(value: Option<&Value>) -> Option<(u32, u32)> {
    let value = value?;
    let line = value.get("line")?.as_u64()? as u32;
    let character = value.get("character")?.as_u64()? as u32;
    Some((line, character))
}

fn diagnostic_severity(value: Option<&Value>) -> Severity {
    match value.and_then(Value::as_u64) {
        Some(1) => Severity::Danger,
        Some(2) => Severity::Warning,
        _ => Severity::Info,
    }
}

fn completion_kind(value: Option<&Value>) -> SymbolKind {
    match value.and_then(Value::as_u64) {
        Some(2) | Some(4) => SymbolKind::Method,
        Some(3) => SymbolKind::Function,
        Some(5) => SymbolKind::Field,
        Some(6) | Some(12) => SymbolKind::Variable,
        Some(7) => SymbolKind::Struct,
        Some(8) => SymbolKind::Trait,
        Some(9) => SymbolKind::Module,
        Some(10) => SymbolKind::Field,
        Some(13) => SymbolKind::Enum,
        Some(14) => SymbolKind::Keyword,
        Some(15) => SymbolKind::Snippet,
        Some(20) | Some(21) => SymbolKind::Constant,
        Some(22) => SymbolKind::Struct,
        Some(25) => SymbolKind::Trait,
        _ => SymbolKind::Variable,
    }
}

fn documentation(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn completion_items(result: &Value) -> Vec<CompletionItem> {
    let items = match result {
        Value::Array(items) => items.as_slice(),
        Value::Object(object) => object
            .get("items")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        _ => &[],
    };
    items
        .iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let mut completion = CompletionItem::new(label, completion_kind(item.get("kind")));
            if let Some(detail) = item.get("detail").and_then(Value::as_str) {
                completion = completion.detail(detail.to_string());
            }
            if let Some(docs) = documentation(item.get("documentation")) {
                completion = completion.docs(docs);
            }
            Some(completion)
        })
        .take(300)
        .collect()
}

fn hover_text(value: &Value) -> Option<String> {
    let contents = value.get("contents")?;
    let part = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    };
    match contents {
        Value::Array(parts) => {
            let text: Vec<String> = parts.iter().filter_map(part).collect();
            (!text.is_empty()).then(|| text.join("\n\n"))
        }
        other => part(other),
    }
}

fn split_hover(text: &str) -> (SharedString, Vec<SharedString>) {
    let mut lines = text.lines();
    let signature = lines
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    let rest = text
        .find(&signature)
        .map(|at| text[at + signature.len()..].trim())
        .unwrap_or("");
    let docs = rest
        .split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
        .map(|paragraph| SharedString::from(paragraph.to_string()))
        .collect();
    (signature.into(), docs)
}

fn location_from(value: &Value) -> Option<LspOpen> {
    let value = match value {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let uri = value
        .get("uri")
        .or_else(|| value.get("targetUri"))?
        .as_str()?;
    let range = value
        .get("range")
        .or_else(|| value.get("targetSelectionRange"))
        .or_else(|| value.get("targetRange"))?;
    let (line, character) = lsp_position(range.get("start"))?;
    Some(LspOpen {
        path: lsp::path_from_uri(uri)?,
        line,
        character,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ely_gpui_component::editor::Metrics;
    use gpui::px;

    use super::{caret_point, extension_is, language_label};

    #[test]
    fn extensions_name_their_languages() {
        assert_eq!(language_label(Path::new("main.rs")), "Rust");
        assert_eq!(language_label(Path::new("app.tsx")), "TSX");
        assert_eq!(language_label(Path::new("notes.md")), "Markdown");
        assert_eq!(language_label(Path::new("data.json")), "JSON");
        assert_eq!(language_label(Path::new("README")), "Plain Text");
        assert_eq!(language_label(Path::new("archive.unknown")), "Plain Text");
    }

    #[test]
    fn json_is_recognized_without_case() {
        assert!(extension_is(Path::new("Package.JSON"), "json"));
        assert!(!extension_is(Path::new("notes.txt"), "json"));
    }

    #[test]
    fn caret_point_uses_column_line_and_scroll() {
        let metrics = Metrics {
            left: px(40.0),
            top: px(100.0),
            advance: px(8.0),
            line: px(16.0),
            height: px(400.0),
            ..Default::default()
        };
        let point = caret_point((3, 5), metrics, Some(1)).expect("有行高");
        assert_eq!(point.x, 72.0);
        assert_eq!(point.y, 116.0);
        assert_eq!(point.height, 16.0);
        assert_eq!(point.line, 2);
        assert!(caret_point((3, 5), Metrics::default(), Some(0)).is_none());
    }
}
