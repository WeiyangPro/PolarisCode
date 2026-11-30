//! PolarisCode 的窗口：资源管理器、文档、编辑器标签页，以及
//! 将它们组织在一起的各个浮层。窗口外壳和编辑器界面来自
//! Ely GPUI Component；文件操作则仅使用 `std`。

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton, SegmentedControl},
    editor::{
        CodeEditor, CompletionItem, Diagnostic, EditorEvent, FileHits, FindOptions, FindWidget,
        HoverInfo, LineNumbers, Metrics, SearchPanel, SymbolKind, SymbolOutline, find_all,
    },
    forms::{
        Choice, ColorPicker, ColorSwatch, FontPicker, Input, InputEvent, PasswordInput, RadioCard,
        Select, Slider, Switch, TextInput,
    },
    layout::{Scrollbar, SimpleGrid, resize_handle},
    lists::GitStatus,
    motion,
    navigation::{Command, CommandPalette, EditorTab, EditorTabs, QuickOpen},
    primitives::{Backdrop, FocusScope, Icon, IconName, Severity, file_icon},
    settings::{SettingsRow, SettingsSection},
    shell::{
        ColumnShell, ResizeBorder, ShellColumn, StatusBar, StatusBarItem, WindowControls,
        drag_region, guard_close,
    },
    theme::{
        ActiveTheme, ControlSize, Elevation, IconSize, Mode, Palette, Radius, TextSize, Theme,
    },
};
use gpui::{
    Animation, AnimationExt, AnyElement, AnyWindowHandle, App, AppContext as _, Axis, Bounds,
    ClipboardItem, Context, DispatchPhase, DragMoveEvent, EmptyView, Entity, FocusHandle,
    Focusable, FontWeight, Hsla, IntoElement, KeyBinding, MouseButton, MouseDownEvent, ObjectFit,
    PathPromptOptions, Render, ScrollEvent, ScrollHandle, SharedString, StyleRefinement,
    Subscription, TitlebarOptions, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowId, WindowOptions, actions, canvas, div, img, point, prelude::*, px,
    relative, size,
};
use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;

use crate::database::{DatabaseConnection, DatabaseEngine};
use crate::database_view::DatabaseView;
use crate::remote::{self, RemoteAuth, RemoteConnection, RemoteCredentials, RemoteKey};
use crate::remote_policy::{
    RECONNECT_ATTEMPTS, RECONNECT_INTERVALS, RECONNECT_UNLIMITED, RemotePolicy,
};
use crate::remote_window::RemoteWindow;
use crate::sidebar::{Panel as SidebarPanel, SidebarRail, Utility as SidebarUtility};
use crate::{
    files::{self, FileTree},
    git::panel::{Acted as GitActed, GitPanel},
    glass, lsp, search, settings,
    settings::{
        CODE_BASE_PX, EDITOR_FONT_SIZES, EXPLORER_MAX_PX, EXPLORER_MIN_PX, EditorSession,
        RecentProject, Settings, StartupMode, UI_BASE_PX, UI_FONT_SIZES,
    },
    symbols, syntax_plugins, theme_presets,
};

/// 应用标识，由 macOS 应用包和 Linux 桌面入口共用。
pub const APP_ID: &str = "com.polariscode.editor";

/// 窗口标题。
pub const TITLE: &str = "PolarisCode";
/// 设置窗口的原生标题，也用来区分两个窗口的渲染分支。
const SETTINGS_TITLE: &str = "PolarisCode 设置";
/// 语法插件窗口的原生标题。
const SYNTAX_TITLE: &str = "PolarisCode 语法插件";

/// 哪个窗口 id 是独立的设置窗口；主窗口与设置窗口共用同一个 App 实体。
struct SettingsWindowMarker(WindowId);

impl gpui::Global for SettingsWindowMarker {}

/// 哪个窗口 id 是独立的语法插件窗口。
struct SyntaxWindowMarker(WindowId);

/// 全局动作（例如 Ctrl+Q）需要找到主 App 实体来检查活动状态。
struct AppEntity(WeakEntity<PolarisCodeApp>);

impl gpui::Global for SyntaxWindowMarker {}

impl gpui::Global for AppEntity {}

/// 拖拽资源管理器右边缘时携带的拖拽类型；不绘制拖拽浮层。
#[derive(Clone, Copy)]
struct ExplorerResizeDrag;

/// 固定活动栏宽度，用于把拖拽条定位在资源管理器右边缘。
const ACTIVITY_RAIL_WIDTH: f32 = 48.0;

/// 编辑器自身快捷键所处的按键上下文。
const CONTEXT: &str = "PolarisCode";

/// 通知在状态栏中停留的时长。
const NOTICE: Duration = Duration::from_secs(5);
/// 与 ELYTerminal 相同的 90ms 光标滑动。
const CARET_GLIDE_MS: u64 = 90;

actions!(
    polariscode,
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
    RemoteForm(RemoteFormUi),
    RemoteKeyForm(RemoteKeyFormUi),
    RemoteKeyDelete(RemoteKey),
    RemoteSecret(RemoteSecretUi),
    DatabaseForm(DatabaseFormUi),
    DatabaseSecret(DatabaseSecretUi),
    AppClose(AppCloseInfo),
    CloseTab(usize),
    TreeMenu(TreeMenuUi),
    DeletePath(DeleteTarget),
    ExitProject,
    Projects(ProjectMenuUi),
}

/// 资源管理器右键菜单。
struct TreeMenuUi {
    path: PathBuf,
    is_dir: bool,
    is_workspace: bool,
    at: gpui::Point<gpui::Pixels>,
}

/// 活动栏顶部“最近项目”菜单。
struct ProjectMenuUi {
    at: gpui::Point<gpui::Pixels>,
}

/// 等待确认删除的资源管理器条目。
#[derive(Clone)]
struct DeleteTarget {
    path: PathBuf,
    is_dir: bool,
}

/// 设置窗口左侧的栏目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SettingsPage {
    /// 字体、光标、滚动、语言服务。
    #[default]
    System,
    /// 主题、玻璃、背景。
    Appearance,
    /// SSH 保活与断线重连。
    Remote,
}

impl SettingsPage {
    fn key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::System => "system",
            Self::Remote => "remote",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Appearance => "外观设置",
            Self::System => "系统设置",
            Self::Remote => "远程设置",
        }
    }
}

/// 语法插件窗口顶部的两个栏目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PluginTab {
    /// 用户导入的插件。
    #[default]
    User,
    /// 程序内置的官方插件。
    Official,
}

impl PluginTab {
    fn key(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Official => "official",
        }
    }
}

/// 资源管理器顶部的两个页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ExplorerTab {
    /// 文件树。
    #[default]
    Files,
    /// 当前文件夹的 Git 仓库。
    Git,
}

impl ExplorerTab {
    fn key(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Git => "git",
        }
    }
}

/// 设置窗口左侧的普通栏目；新增模块加在这里。
///
/// 外观固定放在最后，不加入这个数组，由 settings_sections 追加。
const SETTINGS_SECTIONS: [(SettingsPage, &str, &str, IconName); 2] = [
    (SettingsPage::System, "system", "系统设置", IconName::Code),
    (SettingsPage::Remote, "remote", "远程设置", IconName::Server),
];

/// 永远排在最后的“外观设置”。
const APPEARANCE_SECTION: (SettingsPage, &str, &str, IconName) = (
    SettingsPage::Appearance,
    "appearance",
    "外观设置",
    IconName::Palette,
);

/// 左侧栏目顺序：普通栏目按声明顺序，外观永远追加在最后。
fn settings_sections() -> impl Iterator<Item = (SettingsPage, &'static str, &'static str, IconName)>
{
    SETTINGS_SECTIONS
        .into_iter()
        .chain(std::iter::once(APPEARANCE_SECTION))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteManagerTab {
    Connections,
    Keys,
}

impl RemoteManagerTab {
    fn key(self) -> &'static str {
        match self {
            Self::Connections => "connections",
            Self::Keys => "keys",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Connections => "连接",
            Self::Keys => "密钥",
        }
    }
}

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
    GoToLine,
    RemoteForm,
    RemoteKeyForm,
    RemoteKeyDelete,
    RemoteSecret,
    DatabaseForm,
    DatabaseSecret,
    AppClose,
    NewFile,
    NewFolder,
    Rename,
    TreeMenu,
    DeletePath,
    ExitProject,
    Projects,
    CloseTab(usize),
}

/// 在窗口上方的小卡片中请求输入。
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

/// 远程连接表单的认证方式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteAuthChoice {
    Password,
    Key,
}

impl RemoteAuthChoice {
    fn key(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Key => "key",
        }
    }
}

/// 连接远程服务器前临时输入密码或私钥口令。
struct RemoteSecretUi {
    connection: RemoteConnection,
    key_path: Option<PathBuf>,
    title: &'static str,
    hint: &'static str,
    test_only: bool,
    input: Entity<TextInput>,
}

/// 用户粘贴 SSH 私钥并命名的新建密钥表单。
struct RemoteKeyFormUi {
    name: Entity<TextInput>,
    secret: Entity<TextInput>,
    error: Option<SharedString>,
    /// 从连接表单进入时暂存原表单，保存/取消后恢复。
    return_to: Option<Box<RemoteFormUi>>,
}

/// 新建/编辑远程连接的表单。
struct RemoteFormUi {
    editing_id: Option<String>,
    name: Entity<TextInput>,
    host: Entity<TextInput>,
    port: Entity<TextInput>,
    username: Entity<TextInput>,
    remote_dir: Entity<TextInput>,
    auth: RemoteAuthChoice,
    key_id: Option<String>,
    /// 仅用于“测试连接”的临时密码/口令，不写入设置。
    test_secret: Entity<TextInput>,
    testing: bool,
    test_result: Option<(String, bool)>,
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

/// 提示框所请求内容的用途。
#[derive(Clone)]
enum PromptKind {
    GoToLine,
    NewFile { parent: PathBuf },
    NewFolder { parent: PathBuf },
    Rename { path: PathBuf },
}

/// 一个已打开的文档及其用于显示的编辑器。
struct Document {
    /// 文档打开期间保持稳定；标签页和文件树都使用它。
    id: SharedString,
    /// 标签页显示的名称。
    title: SharedString,
    /// 文档所在位置；未命名文档在保存前为空。
    path: Option<PathBuf>,
    /// 状态栏中显示的语言名称；可能来自用户插件。
    language: SharedString,
    /// 内置语言身份，用于 LSP 判断；插件改名不会关闭 rust-analyzer。
    language_id: SharedString,
    /// 高亮器按这个共享路径查插件；另存为或重命名后立即更新。
    syntax_path: Rc<RefCell<String>>,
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

/// 数据库标签页及它的图形工作页。
struct DatabaseTab {
    /// 标签页稳定 id。
    id: SharedString,
    /// 对应设置中的连接 id。
    connection_id: String,
    /// 标签页标题。
    title: SharedString,
    /// 图形化数据库工作页。
    view: Entity<DatabaseView>,
}

/// 新建或编辑数据库连接的浮层。
struct DatabaseFormUi {
    /// 编辑时的连接 id；新建为空。
    id: Option<String>,
    /// 数据库类型。
    engine: DatabaseEngine,
    /// 显示名称。
    name: Entity<TextInput>,
    /// 服务器地址。
    host: Entity<TextInput>,
    /// 端口。
    port: Entity<TextInput>,
    /// 数据库名。
    database: Entity<TextInput>,
    /// 用户名。
    username: Entity<TextInput>,
    /// SQLite 文件。
    file: Entity<TextInput>,
    /// ODBC 连接字符串。
    odbc_dsn: Entity<TextInput>,
    /// 最近一次校验错误。
    error: Option<SharedString>,
}

/// 关闭主窗口前统计到的活动状态。
#[derive(Clone, Copy, Debug, Default)]
struct AppCloseInfo {
    /// 有未保存修改的文本文件数。
    unsaved_text: usize,
    /// 打开的远程连接窗口数。
    remote_windows: usize,
    /// 打开的数据库连接数。
    databases: usize,
}

impl AppCloseInfo {
    fn total(self) -> usize {
        self.unsaved_text + self.remote_windows + self.databases
    }
}

/// 连接数据库前的密码输入。
struct DatabaseSecretUi {
    /// 待连接的数据库。
    connection: DatabaseConnection,
    /// 密码输入框。
    input: Entity<TextInput>,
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
pub struct PolarisCodeApp {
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
    /// 文件操作完成后在下一次有窗口时打开的路径。
    pending_open_path: Option<PathBuf>,
    /// 下一次打开待处理路径时，是否把它作为新的单文件工作区。
    pending_open_new_workspace: bool,
    /// 恢复会话时为真，避免把还原的标签页当成新的“最近项目”。
    suppress_project_history: bool,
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
    /// 活动栏上方当前选中的板块。
    sidebar_panel: SidebarPanel,
    /// 远程连接管理器的“连接 / 密钥”标签页。
    remote_tab: RemoteManagerTab,
    /// 编辑器区域中的数据库标签页。
    database_tabs: Vec<DatabaseTab>,
    /// 当前活动的数据库标签页；有值时编辑器显示数据库而非代码。
    active_database: Option<usize>,
    /// 打开数据库标签前活动的代码标签，关闭数据库标签时恢复。
    last_code_active: Option<usize>,
    /// 数据库管理器中各类型分组是否展开。
    database_group_open: [bool; 4],
    /// 本次运行中缓存过的数据库密码；不写盘。
    database_secrets: HashMap<String, String>,
    /// 用户确认关闭后，guard_close 直接放行。
    force_close: bool,
    /// 拖拽资源管理器右边缘时的起点：鼠标 x 坐标与当时的宽度（px）。
    explorer_drag_start: Option<(f32, f32)>,
    /// 资源管理器当前是文件还是 Git。
    explorer_tab: ExplorerTab,
    /// 资源管理器里的 Git 面板；工作区变化时重建。
    git: Option<Entity<GitPanel>>,
    /// Git 面板对应的文件夹。
    git_root: Option<PathBuf>,
    /// 观察 Git 面板刷新文件树标记。
    _git_observed: Option<Subscription>,
    /// Git 操作完成后刷新文件索引。
    _git_acted: Option<Subscription>,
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
    /// 已打开的远程工作窗口；玻璃和背景变更时要同步。
    remote_windows: Vec<AnyWindowHandle>,
    /// 语法插件窗口句柄；关闭后下一次打开会重建。
    syntax_window: Option<AnyWindowHandle>,
    /// 语法插件窗口正在异步创建。
    syntax_opening: bool,
    /// 语法插件窗口自己的焦点根。
    syntax_focus: FocusHandle,
    /// 语法插件窗口当前栏目。
    plugin_tab: PluginTab,
    /// 插件窗口中的最近一次错误或成功提示。
    plugin_notice: Option<(SharedString, bool)>,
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

impl PolarisCodeApp {
    /// 窗口内容，可选择基于 `workspace`，并可选显示
    /// `initial_file`。
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        mut settings: Settings,
        workspace: Option<PathBuf>,
        initial_file: Option<PathBuf>,
        restore_session: bool,
    ) -> Self {
        if !theme_presets::valid(&settings.theme, &settings.custom_themes) {
            settings.theme = theme_presets::ELY_DARK.to_string();
        }
        let focus = cx.focus_handle();
        let settings_focus = cx.focus_handle();
        let syntax_focus = cx.focus_handle();
        let main_window = window.window_handle();
        window.focus(&focus, cx);
        let system_mode: Mode = window.appearance().into();
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            this.system_mode = window.appearance().into();
            cx.notify();
        });
        apply_theme_settings(&settings, cx);
        glass::set(cx, &settings);
        if let Err(error) = syntax_plugins::install(cx, &settings.syntax_plugins) {
            log::error!("语法插件：用户插件加载失败，仅加载官方插件：{error}");
            if let Err(error) = syntax_plugins::install(cx, &[]) {
                log::error!("语法插件：官方插件加载失败：{error}");
            }
        }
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
            pending_open_path: None,
            pending_open_new_workspace: false,
            suppress_project_history: false,
            cursor_trail: None,
            trail_last: None,
            trail_generation: 0,
            caret_glide: None,
            caret_glide_generation: 0,
            scroll_epoch: Arc::new(AtomicU64::new(0)),
            settings_page: SettingsPage::System,
            sidebar_panel: SidebarPanel::Explorer,
            remote_tab: RemoteManagerTab::Connections,
            database_tabs: Vec::new(),
            active_database: None,
            last_code_active: None,
            database_group_open: [true; 4],
            database_secrets: HashMap::new(),
            force_close: false,
            explorer_drag_start: None,
            explorer_tab: ExplorerTab::Files,
            git: None,
            git_root: None,
            _git_observed: None,
            _git_acted: None,
            theme_slot: 0,
            custom_theme_ui: None,
            main_window,
            settings_window: None,
            settings_opening: false,
            settings_focus,
            remote_windows: Vec::new(),
            syntax_window: None,
            syntax_opening: false,
            syntax_focus,
            plugin_tab: PluginTab::User,
            plugin_notice: None,
            overlay_window: None,
            system_mode,
            pending_focus: false,
            notice: None,
            notice_serial: 0,
            _appearance: appearance,
        };
        cx.set_global(AppEntity(cx.entity().downgrade()));
        if let Some(root) = workspace {
            app.load_workspace(root, true, cx);
        }
        // 在打开启动文件之前记下会话；打开它会立刻刷新 session，不能覆盖待恢复的标签。
        let saved_session = app.settings.session.clone();
        if let Some(file) = initial_file {
            app.open_path(file, window, cx, true, false);
        }
        if restore_session {
            app.suppress_project_history = true;
            for file in saved_session.open_files {
                let path = PathBuf::from(file);
                if path.is_file() {
                    app.open_path(path, window, cx, true, false);
                }
            }
            if let Some(active) = saved_session.active_file {
                if let Some(ix) = app
                    .docs
                    .iter()
                    .position(|doc| doc.path.as_deref() == Some(Path::new(&active)))
                {
                    app.activate(ix, window, cx);
                }
            }
            app.suppress_project_history = false;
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
            KeyBinding::new(
                "cmd-s",
                crate::remote_window::SaveRemoteFile,
                Some("Remote"),
            ),
            KeyBinding::new(
                "ctrl-s",
                crate::remote_window::SaveRemoteFile,
                Some("Remote"),
            ),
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
        cx.on_action(|_: &QuitApp, cx| {
            let Some(app) = cx.try_global::<AppEntity>().map(|app| app.0.clone()) else {
                cx.quit();
                return;
            };
            if app.update(cx, |app, cx| app.request_app_quit(cx)).is_err() {
                cx.quit();
            }
        });
    }

    // ---------------------------------------------------------------------
    // 文件与文档
    // ---------------------------------------------------------------------

    /// 停止语言服务并清掉所有诊断；重启、禁用、切换项目和退出共用。
    fn stop_lsp(&mut self) {
        self.lsp = None;
        self.lsp_initialized = false;
        self.lsp_pending.clear();
        self.lsp_generation += 1;
        self.completion = None;
        self.hover = None;
        if self.overlay_is_lsp_panel() {
            self.overlay = Overlay::None;
        }
    }

    /// 清除诊断，包括已经打开但不在当前问题表里的编辑器。
    fn clear_lsp_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.lsp_problems.clear();
        let editors: Vec<_> = self.docs.iter().map(|doc| doc.editor.clone()).collect();
        for editor in editors {
            editor.update(cx, |editor, cx| editor.set_diagnostics(Vec::new(), cx));
        }
    }

    /// 把语言服务恢复到未启动状态，并清除所有诊断。
    fn reset_lsp_state(&mut self, cx: &mut Context<Self>) {
        self.stop_lsp();
        self.clear_lsp_diagnostics(cx);
        self.lsp_failed = false;
    }

    /// 终止正在进行的搜索并清掉结果。
    fn reset_search_results(&mut self) {
        if let Some(search) = &mut self.search {
            search.generation += 1;
            search.results.clear();
            search.hits = 0;
            search.truncated = false;
            search.searching = false;
        }
    }

    /// 清空项目级服务状态；切换工作区和退出当前环境共用。
    fn reset_project_services(&mut self, cx: &mut Context<Self>) {
        self.git = None;
        self.git_root = None;
        self._git_observed = None;
        self._git_acted = None;
        self.project_symbols = None;
        self.reset_lsp_state(cx);
        self.reset_search_results();
    }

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
        self.settings.last_project = Some(self.remember_project(&root, true));
        self.settings.sidebar = true;
        let name = folder_name(&root);
        self.workspace = Some(root);
        self.reset_project_services(cx);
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
            self.remember_opened_file(&path);
            self.remember_session();
            self.persist();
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
        let path_text = path.to_string_lossy().to_string();
        let language: SharedString = syntax_plugins::language_for_path(&path_text, cx)
            .unwrap_or_else(|| language_label(&path).into());
        let language_id: SharedString = language_label(&path).into();
        let syntax_path = Rc::new(RefCell::new(path_text));
        let highlighter_path = syntax_path.clone();
        let scale = self.editor_scale_for_px(cx);
        let initial = text.clone();
        let label = language.clone();
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(initial, window, cx)
                .language(label)
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .sticky_scroll()
                .rainbow_brackets()
                .highlighter(move |line, cx| {
                    let path = highlighter_path.borrow().clone();
                    syntax_plugins::highlight_line(&path, line, cx)
                });
            editor.set_scale(scale, cx);
            editor
        });
        let (changed, moved) = self.watch_editor(&editor, cx);
        self.docs.push(Document {
            id,
            title: title.clone(),
            path: Some(path.clone()),
            language,
            language_id,
            syntax_path,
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
        self.remember_opened_file(&path);
        self.remember_session();
        self.persist();
        if !quiet {
            let language = self.docs[ix].language_id.clone();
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
        let language = self.docs[ix].language_id.clone();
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
        self.remember_session();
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
        self.remember_session();
        cx.notify();
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        let n = self.untitled;
        let title: SharedString = format!("Untitled-{n}").into();
        let id: SharedString = format!("untitled-{n}").into();
        let syntax_path = Rc::new(RefCell::new(String::new()));
        let highlighter_path = syntax_path.clone();
        let scale = self.editor_scale_for_px(cx);
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(String::new(), window, cx)
                .language("Plain Text")
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .sticky_scroll()
                .rainbow_brackets()
                .highlighter(move |line, cx| {
                    let path = highlighter_path.borrow().clone();
                    syntax_plugins::highlight_line(&path, line, cx)
                });
            editor.set_scale(scale, cx);
            editor
        });
        let (changed, moved) = self.watch_editor(&editor, cx);
        self.docs.push(Document {
            id,
            title,
            path: None,
            language: "Plain Text".into(),
            language_id: "Plain Text".into(),
            syntax_path,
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

    /// 打开或关闭活动栏顶部的“最近项目”菜单。
    fn toggle_project_menu(&mut self, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        if matches!(self.overlay, Overlay::Projects(_)) {
            self.dismiss_overlay(cx);
            return;
        }
        self.overlay = Overlay::Projects(ProjectMenuUi { at });
        self.overlay_window = Some(self.main_window);
        self.pending_focus = false;
        cx.notify();
    }

    /// 只删除历史记录，不删除磁盘上的文件或文件夹。
    fn remove_project_record(&mut self, path: &Path, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().to_string();
        self.settings
            .recent_projects
            .retain(|project| project.path != text);
        self.persist();
        cx.notify();
    }

    /// 清空最近项目记录。
    fn clear_project_records(&mut self, cx: &mut Context<Self>) {
        self.settings.recent_projects.clear();
        self.persist();
        cx.notify();
    }

    /// 当前实际打开的编辑环境：目录，或没有目录时当前打开的文件。
    ///
    /// 不能直接返回 `settings.last_project`：它只是下次“上次工作”的恢复目标，
    /// 首页启动时仍然保留，但此时编辑器并没有真正打开任何环境。
    fn current_project(&self) -> Option<RecentProject> {
        if let Some(root) = &self.workspace {
            return Some(self.project_record(root, true));
        }
        let active_path = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .and_then(|doc| doc.path.clone());
        let fallback_path = self.docs.iter().find_map(|doc| doc.path.clone());
        let path = active_path.or(fallback_path)?;
        Some(self.project_record(&path, false))
    }

    /// 标题栏和状态栏的工作区名称；无文件夹时显示已保存的单文件。
    fn workspace_label(&self) -> String {
        if let Some(root) = &self.workspace {
            return folder_name(root);
        }
        self.active_path()
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "未打开文件夹".to_string())
    }

    /// 用当前记录或稳定回退值构造工作环境显示数据，不写入持久化状态。
    fn project_record(&self, path: &Path, is_dir: bool) -> RecentProject {
        let text = path.to_string_lossy().to_string();
        self.settings
            .last_project
            .clone()
            .filter(|project| project.path == text)
            .unwrap_or(RecentProject {
                path: text,
                is_dir,
                opened_at: 0,
            })
    }

    /// 请求退出当前项目；有未保存文档时先确认。
    fn request_exit_project(&mut self, cx: &mut Context<Self>) {
        if self.current_project().is_none() {
            return;
        }
        if self.docs.iter().any(|doc| doc.dirty) {
            self.completion = None;
            self.hover = None;
            self.overlay = Overlay::ExitProject;
            self.overlay_window = Some(self.main_window);
            self.pending_focus = false;
            cx.notify();
        } else {
            self.exit_project(cx);
        }
    }

    /// 关闭所有编辑器文档并停止对应的语言服务；保留当前工作区与持久化状态。
    fn close_all_documents(&mut self, _cx: &mut Context<Self>) {
        let open_paths: Vec<PathBuf> = self
            .docs
            .iter()
            .filter_map(|doc| doc.path.clone())
            .collect();
        for path in open_paths {
            self.lsp_close_document(&path);
        }
        self.docs.clear();
        self.active = None;
        self.last_code_active = None;
        self.cursor = (1, 1);
        self.cursor_trail = None;
        self.trail_last = None;
        self.caret_glide = None;
        self.pending_open_path = None;
        self.pending_open_new_workspace = false;
        self.pending_lsp_open = None;
        self.find = None;
        self.search = None;
        self.completion = None;
        self.hover = None;
    }

    /// 统一清空运行时编辑环境；不修改持久化的上次工作目标。
    fn clear_open_environment(&mut self, cx: &mut Context<Self>) {
        self.close_all_documents(cx);
        self.workspace = None;
        self.tree = None;
        self.files.clear();
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.reset_project_services(cx);
    }

    /// 关闭所有标签和目录，回到编辑器未打开任何项目的状态。
    fn exit_project(&mut self, cx: &mut Context<Self>) {
        self.clear_open_environment(cx);
        self.settings.last_project = None;
        self.settings.last_folder = None;
        self.settings.session = EditorSession::default();
        self.settings.sidebar = true;
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.pending_focus = true;
        self.persist();
        self.set_notice("已退出当前项目", false, cx);
        log::info!("项目：已退出当前编辑环境，标签页已关闭");
        cx.notify();
    }

    /// 切换工作区前的安全检查；有未保存文档时保留当前标签，避免静默丢失内容。
    fn can_switch_workspace(&mut self, cx: &mut Context<Self>) -> bool {
        if self.docs.iter().any(|doc| doc.dirty) {
            self.set_notice("有未保存文件，保存或关闭后再切换工作区", true, cx);
            false
        } else {
            true
        }
    }

    /// 切换到另一个文件夹工作区，先清空旧工作区的所有标签和会话。
    fn switch_workspace_folder(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let root = std::path::absolute(&root).unwrap_or(root);
        if !root.is_dir() {
            self.set_notice(format!("{} 不是文件夹", root.display()), true, cx);
            return;
        }
        if !self.can_switch_workspace(cx) {
            return;
        }
        self.clear_open_environment(cx);
        self.settings.session = EditorSession::default();
        self.settings.last_folder = None;
        self.settings.last_project = None;
        self.pending_focus = true;
        self.persist();
        self.load_workspace(root, false, cx);
    }

    /// 切换到一个新的单文件工作区，先清空旧文件/文件夹工作区的所有标签和会话。
    fn switch_workspace_file(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = if path.is_absolute() {
            path
        } else {
            match std::env::current_dir() {
                Ok(dir) => dir.join(path),
                Err(error) => {
                    self.set_notice(format!("没有当前文件夹：{error}"), true, cx);
                    return;
                }
            }
        };
        let path = std::path::absolute(&path).unwrap_or(path);
        if !path.is_file() {
            self.set_notice(format!("{} 不是文件", path.display()), true, cx);
            return;
        }
        if let Err(error) = files::read_text(&path) {
            self.set_notice(format!("{}：{error}", path.display()), true, cx);
            return;
        }
        if !self.can_switch_workspace(cx) {
            return;
        }
        self.clear_open_environment(cx);
        self.settings.session = EditorSession::default();
        self.settings.last_folder = None;
        self.settings.last_project = None;
        self.settings.sidebar = true;
        self.pending_focus = true;
        self.persist();
        self.open_path(path, window, cx, false, false);
    }

    /// 打开资源管理器右键菜单。
    fn open_tree_menu(
        &mut self,
        path: PathBuf,
        is_dir: bool,
        at: gpui::Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.overlay = Overlay::TreeMenu(TreeMenuUi {
            is_workspace: self.workspace.as_deref() == Some(path.as_path()),
            path,
            is_dir,
            at,
        });
        self.overlay_window = Some(self.main_window);
        self.pending_focus = false;
        cx.notify();
    }

    /// 右键菜单里的新建文件。
    fn begin_new_file(&mut self, parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_prompt(
            PromptKind::NewFile { parent },
            String::new(),
            "文件名",
            window,
            cx,
        );
    }

    /// 右键菜单里的新建文件夹。
    fn begin_new_folder(&mut self, parent: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.open_prompt(
            PromptKind::NewFolder { parent },
            String::new(),
            "文件夹名",
            window,
            cx,
        );
    }

    /// 右键菜单里的重命名。
    fn begin_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.open_prompt(PromptKind::Rename { path }, name, "新名称", window, cx);
    }

    /// 在文件夹里创建文件，并在下一次渲染时打开。
    fn create_file_in(&mut self, parent: PathBuf, name: &str, cx: &mut Context<Self>) {
        let name = match valid_entry_name(name) {
            Ok(name) => name,
            Err(error) => {
                self.set_notice(error, true, cx);
                return;
            }
        };
        let path = parent.join(name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => {
                if let Some(tree) = &mut self.tree {
                    tree.expand(&parent);
                }
                self.refresh_index();
                self.queue_open(path.clone(), false, cx);
                self.refresh_git(cx);
                self.set_notice(format!("已新建 {}", path.display()), false, cx);
            }
            Err(error) => {
                self.set_notice(format!("无法新建 {}：{error}", path.display()), true, cx);
            }
        }
        cx.notify();
    }

    /// 在文件夹里创建文件夹。
    fn create_folder_in(&mut self, parent: PathBuf, name: &str, cx: &mut Context<Self>) {
        let name = match valid_entry_name(name) {
            Ok(name) => name,
            Err(error) => {
                self.set_notice(error, true, cx);
                return;
            }
        };
        let path = parent.join(name);
        if path.exists() {
            self.set_notice(format!("{} 已存在", path.display()), true, cx);
            return;
        }
        match std::fs::create_dir(&path) {
            Ok(()) => {
                if let Some(tree) = &mut self.tree {
                    tree.expand(&parent);
                }
                self.refresh_index();
                self.refresh_git(cx);
                self.set_notice(format!("已新建文件夹 {}", path.display()), false, cx);
            }
            Err(error) => {
                self.set_notice(format!("无法新建 {}：{error}", path.display()), true, cx);
            }
        }
        cx.notify();
    }

    /// 重命名文件或文件夹，并同步已打开的文档路径。
    fn rename_path(&mut self, path: PathBuf, name: &str, cx: &mut Context<Self>) {
        let name = match valid_entry_name(name) {
            Ok(name) => name,
            Err(error) => {
                self.set_notice(error, true, cx);
                return;
            }
        };
        let Some(parent) = path.parent() else {
            self.set_notice("无法重命名工作区根目录", true, cx);
            return;
        };
        let target = parent.join(&name);
        if target == path {
            return;
        }
        if target.exists() {
            self.set_notice(format!("{} 已存在", target.display()), true, cx);
            return;
        }
        let was_dir = path.is_dir();
        if let Err(error) = std::fs::rename(&path, &target) {
            self.set_notice(format!("无法重命名 {}：{error}", path.display()), true, cx);
            return;
        }
        if let Some(tree) = &mut self.tree {
            if was_dir {
                tree.rename_prefix(&path, &target);
            }
        }
        self.retarget_docs(&path, &target, was_dir, cx);
        self.retarget_recent(&path, &target);
        self.retarget_projects(&path, &target);
        self.remember_session();
        self.refresh_index();
        self.refresh_git(cx);
        self.persist();
        self.set_notice(
            format!("已重命名 {} → {}", path.display(), target.display()),
            false,
            cx,
        );
        cx.notify();
    }

    /// 文件/文件夹重命名后更新已打开文档的路径、标题、语言和高亮路径。
    fn retarget_docs(&mut self, old: &Path, new: &Path, was_dir: bool, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let mut closed_lsp = Vec::new();
        let mut reopen_lsp = Vec::new();
        for doc in &mut self.docs {
            let Some(old_doc) = doc.path.clone() else {
                continue;
            };
            let affected = old_doc == old || (was_dir && old_doc.starts_with(old));
            if !affected {
                continue;
            }
            let suffix = old_doc.strip_prefix(old).unwrap_or(Path::new(""));
            let new_doc = new.join(suffix);
            closed_lsp.push(old_doc);
            doc.title = new_doc
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "未命名".to_string())
                .into();
            doc.id = match &workspace {
                Some(root) if new_doc.starts_with(root) => {
                    files::relative_path(root, &new_doc).into()
                }
                _ => new_doc.to_string_lossy().replace('\\', "/").into(),
            };
            doc.path = Some(new_doc.clone());
            let text = new_doc.to_string_lossy().to_string();
            doc.language = syntax_plugins::language_for_path(&text, cx)
                .unwrap_or_else(|| language_label(&new_doc).into());
            doc.language_id = language_label(&new_doc).into();
            let mut syntax_path = doc.syntax_path.borrow_mut();
            syntax_path.clear();
            syntax_path.push_str(&text);
            drop(syntax_path);
            doc.editor.update(cx, |_, cx| cx.notify());
            reopen_lsp.push((
                new_doc,
                doc.language_id.clone(),
                doc.editor.read(cx).text().to_string(),
            ));
        }
        for path in closed_lsp {
            self.lsp_close_document(&path);
        }
        for (path, language, text) in reopen_lsp {
            self.lsp_open_document(&path, language.as_ref(), &text, cx);
        }
        let problems = std::mem::take(&mut self.lsp_problems);
        self.lsp_problems = problems
            .into_iter()
            .map(|(path, count)| (remap_path(&path, old, new), count))
            .collect();
        if let Some(pending) = &mut self.pending_lsp_open {
            pending.path = remap_path(&pending.path, old, new);
        }
        self.lsp_pending.clear();
        self.completion = None;
        self.hover = None;
        self.reset_search_results();
        if let Some(background) = &self.settings.background_image {
            let path = PathBuf::from(background);
            if path.starts_with(old) {
                self.settings.background_image =
                    Some(remap_path(&path, old, new).to_string_lossy().to_string());
            }
        }
    }

    /// 重命名后更新最近文件列表里的前缀。
    fn retarget_recent(&mut self, old: &Path, new: &Path) {
        for recent in &mut self.settings.recent_files {
            let path = PathBuf::from(&recent);
            if path.starts_with(old) {
                *recent = remap_path(&path, old, new).to_string_lossy().to_string();
            }
        }
        let mut seen = HashSet::new();
        self.settings
            .recent_files
            .retain(|recent| seen.insert(recent.clone()));
    }

    /// 重命名后更新最近项目记录里的前缀。
    fn retarget_projects(&mut self, old: &Path, new: &Path) {
        for project in &mut self.settings.recent_projects {
            let path = PathBuf::from(&project.path);
            if path.starts_with(old) {
                project.path = remap_path(&path, old, new).to_string_lossy().to_string();
            }
        }
        let mut seen = HashSet::new();
        self.settings
            .recent_projects
            .retain(|project| seen.insert(project.path.clone()));
        if let Some(last) = &mut self.settings.last_project {
            let path = PathBuf::from(&last.path);
            if path.starts_with(old) {
                last.path = remap_path(&path, old, new).to_string_lossy().to_string();
            }
        }
    }

    /// 把条目送入系统回收站；阻塞的 Shell 调用放在后台线程。
    fn delete_path(&mut self, target: DeleteTarget, cx: &mut Context<Self>) {
        if target.path == self.workspace.clone().unwrap_or_default() {
            self.overlay = Overlay::None;
            self.set_notice("不能删除工作区根目录", true, cx);
            return;
        }
        self.overlay = Overlay::None;
        self.overlay_window = None;
        let path = target.path.clone();
        let moved =
            cx.background_spawn(
                async move { trash::delete(&path).map_err(|error| format!("{error}")) },
            );
        cx.spawn(async move |this, cx| {
            let result = moved.await;
            this.update(cx, |this, cx| this.finish_delete(target, result, cx))
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn finish_delete(
        &mut self,
        target: DeleteTarget,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                let mut closed = Vec::new();
                for ix in (0..self.docs.len()).rev() {
                    let affected = self.docs[ix].path.as_deref().is_some_and(|path| {
                        path == target.path || (target.is_dir && path.starts_with(&target.path))
                    });
                    if affected {
                        closed.push(ix);
                        self.close_now(ix, None, cx);
                    }
                }
                self.settings
                    .recent_files
                    .retain(|recent| !Path::new(recent).starts_with(&target.path));
                self.refresh_index();
                self.refresh_git(cx);
                self.persist();
                self.set_notice(format!("已移入回收站 {}", target.path.display()), false, cx);
                log::info!(
                    "资源管理器：{} 已移入回收站，关闭 {} 个文档",
                    target.path.display(),
                    closed.len()
                );
            }
            Err(error) => {
                self.set_notice(
                    format!("无法删除 {}：{error}", target.path.display()),
                    true,
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn activate(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        self.active_database = None;
        self.last_code_active = Some(ix);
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
        self.remember_session();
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
            self.set_notice("固定的标签页不能关闭，需先取消固定", false, cx);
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
        self.remember_session();
        cx.notify();
    }

    fn save_active(&mut self, cx: &mut Context<Self>) {
        match self.active {
            Some(ix) if self.docs[ix].path.is_some() => {
                self.save_doc(ix, cx);
            }
            Some(ix) => self.save_as_dialog(ix, false, cx),
            None => self.set_notice("没有打开的文件", false, cx),
        }
    }

    fn save_as_active(&mut self, cx: &mut Context<Self>) {
        match self.active {
            Some(ix) => self.save_as_dialog(ix, false, cx),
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
                self.refresh_git(cx);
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

    /// 用系统“另存为”对话框保存文档；保存和关闭共用同一个回调。
    fn save_as_dialog(&mut self, ix: usize, close_after: bool, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        let doc_id = self.docs[ix].id.clone();
        let existing = self.docs[ix].path.clone();
        let (directory, name) = if let Some(path) = existing {
            let directory = path
                .parent()
                .filter(|parent| parent.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.start_directory());
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| Self::DEFAULT_NEW_FILE_NAME.to_string());
            (directory, name)
        } else {
            (
                self.start_directory(),
                Self::DEFAULT_NEW_FILE_NAME.to_string(),
            )
        };
        self.pick_new_path(
            cx,
            directory,
            name,
            "保存对话框",
            move |this, path, cx| {
                let Some(ix) = this.docs.iter().position(|doc| doc.id == doc_id) else {
                    this.set_notice("标签页已关闭，无法保存", true, cx);
                    return;
                };
                match this.write_doc_as(ix, path, cx) {
                    Ok(()) => {
                        if close_after {
                            this.close_now(ix, None, cx);
                        }
                    }
                    Err(error) => this.set_notice(error, true, cx),
                }
            },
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
            self.save_as_dialog(ix, true, cx);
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
        if self
            .docs
            .iter()
            .enumerate()
            .any(|(other, doc)| other != ix && doc.path.as_deref() == Some(path.as_path()))
        {
            return Err(format!("{} 已在另一个标签页打开", path.display()));
        }
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "未命名".to_string())
            .into();
        let id: SharedString = self.doc_id_for(&path).into();
        let path_text = path.to_string_lossy().to_string();
        let language: SharedString = syntax_plugins::language_for_path(&path_text, cx)
            .unwrap_or_else(|| language_label(&path).into());
        let language_id: SharedString = language_label(&path).into();
        {
            let doc = &mut self.docs[ix];
            doc.id = id;
            doc.title = title.clone();
            doc.path = Some(path.clone());
            doc.language = language.clone();
            doc.language_id = language_id.clone();
            doc.syntax_path.borrow_mut().clear();
            doc.syntax_path.borrow_mut().push_str(&path_text);
            doc.saved = text;
            doc.dirty = false;
        }
        if old_path.as_deref().is_some_and(|old| old != path.as_path()) {
            if let Some(old) = old_path {
                self.lsp_close_document(&old);
            }
        }
        self.lsp_open_document(&path, language_id.as_ref(), &lsp_text, cx);
        self.refresh_index();
        self.remember_recent(&path);
        self.remember_opened_file(&path);
        self.remember_session();
        self.persist();
        self.project_symbols = None;
        self.refresh_git(cx);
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

    /// 新文件默认名；创建和另存为共用，避免两个入口显示不同名字。
    const DEFAULT_NEW_FILE_NAME: &str = "Untitled.txt";

    /// 选择一个可用的起始目录，优先工作区，其次上次文件夹，最后进程目录。
    fn start_directory(&self) -> PathBuf {
        self.workspace
            .clone()
            .or_else(|| {
                self.settings
                    .last_folder
                    .as_ref()
                    .map(PathBuf::from)
                    .filter(|path| path.is_dir())
            })
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default()
    }

    /// 在下一帧打开路径并展开侧栏；原生选择器和新建文件共用。
    fn queue_open(&mut self, path: PathBuf, new_workspace: bool, cx: &mut Context<Self>) {
        self.pending_open_path = Some(path);
        self.pending_open_new_workspace = new_workspace;
        self.settings.sidebar = true;
        cx.notify();
    }

    /// 打开系统路径选择器。所有原生文件/文件夹入口都走这里，统一取消和错误处理。
    fn pick_path(
        &mut self,
        cx: &mut Context<Self>,
        files: bool,
        directories: bool,
        prompt: &'static str,
        failure: &'static str,
        on_pick: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files,
            directories,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, move |this, cx| on_pick(this, path, cx));
                }
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |this, cx| {
                    this.set_notice(format!("无法打开{failure}：{error}"), true, cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    /// 打开系统“另存为”对话框。保存和创建文本文件共用这一实现。
    fn pick_new_path(
        &mut self,
        cx: &mut Context<Self>,
        directory: PathBuf,
        suggested_name: String,
        failure: &'static str,
        on_pick: impl FnOnce(&mut Self, PathBuf, &mut Context<Self>) + 'static,
    ) {
        let receiver = cx.prompt_for_new_path(&directory, Some(&suggested_name));
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(path))) => {
                let _ = this.update(cx, move |this, cx| on_pick(this, path, cx));
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |this, cx| {
                    this.set_notice(format!("无法打开{failure}：{error}"), true, cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    /// 用系统对话框打开文件；没有文件夹时进入单文件工作区，有文件夹时加入当前工作区。
    /// 空白资源管理器按钮转调通用的系统文件选择器。
    fn choose_file_from_empty(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.choose_file(cx);
    }

    /// 空白资源管理器按钮转调通用的系统文件夹选择器。
    fn choose_folder_from_empty(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.choose_folder(cx);
    }

    fn choose_file(&mut self, cx: &mut Context<Self>) {
        self.choose_file_with(false, cx);
    }

    /// 最近项目菜单的“打开文件”：始终作为新的单文件工作区打开。
    fn choose_project_file(&mut self, cx: &mut Context<Self>) {
        self.choose_file_with(true, cx);
    }

    fn choose_file_with(&mut self, as_project: bool, cx: &mut Context<Self>) {
        self.pick_path(
            cx,
            true,
            false,
            "打开文件",
            "文件选择器",
            move |this, path, cx| {
                let new_workspace = as_project || this.workspace.is_none();
                this.queue_open(path, new_workspace, cx);
            },
        );
    }

    /// 用系统对话框选择文件夹。
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        self.pick_path(
            cx,
            false,
            true,
            "打开文件夹",
            "文件夹选择器",
            |this, path, cx| this.switch_workspace_folder(path, cx),
        );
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
            PromptKind::GoToLine => {
                self.overlay = Overlay::None;
                self.jump_to_line(&text, cx);
            }
            PromptKind::NewFile { parent } => {
                self.overlay = Overlay::None;
                self.create_file_in(parent, &text, cx);
            }
            PromptKind::NewFolder { parent } => {
                self.overlay = Overlay::None;
                self.create_folder_in(parent, &text, cx);
            }
            PromptKind::Rename { path } => {
                self.overlay = Overlay::None;
                self.rename_path(path, &text, cx);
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
            self.set_notice("未打开文件夹", false, cx);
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

    /// 记录打开过的目录/文件，供侧边栏“最近项目”使用；只改记录，不碰磁盘。
    fn remember_project(&mut self, path: &Path, is_dir: bool) -> RecentProject {
        let project = new_project_record(path, is_dir);
        self.settings
            .recent_projects
            .retain(|recent| recent.path != project.path);
        self.settings.recent_projects.insert(0, project.clone());
        self.settings.recent_projects.truncate(50);
        project
    }

    /// 文件只有在没有打开目录时才算一个独立“项目”；目录内的文件不污染最近项目。
    fn remember_opened_file(&mut self, path: &Path) {
        if self.suppress_project_history || self.workspace.is_some() {
            return;
        }
        self.settings.last_project = Some(self.remember_project(path, false));
    }

    /// 保存当前标签页顺序与活动文件，供异常终止后的恢复。
    fn remember_session(&mut self) {
        let open_files: Vec<String> = self
            .docs
            .iter()
            .filter_map(|doc| doc.path.as_ref())
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        let active_file = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .and_then(|doc| doc.path.as_ref())
            .map(|path| path.to_string_lossy().to_string());
        let session = EditorSession {
            open_files,
            active_file,
        };
        if self.settings.session != session {
            self.settings.session = session;
            self.persist();
        }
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

    /// 窗口是否使用透明/玻璃外观。
    fn translucent(&self, cx: &App) -> bool {
        glass::translucent(cx)
    }

    fn background(&self, cx: &App) -> WindowBackgroundAppearance {
        glass::background(cx)
    }

    /// 让所有窗口的编辑区、标签页和面板使用同一套玻璃 token。
    fn apply_glass_tokens(&self, cx: &mut Context<Self>) {
        glass::apply_tokens(cx);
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
        let appearance = glass::background(cx);
        if let Some(window) = current {
            window.set_background_appearance(appearance);
        }
        let main = self.main_window;
        let settings = self.settings_window;
        let syntax = self.syntax_window;
        let remotes = self.remote_windows.clone();
        let app = cx.entity();
        cx.defer(move |cx| {
            let _ = app.update(cx, |_, cx| {
                let appearance = glass::background(cx);
                let _ = main.update(cx, |_, window, _| {
                    window.set_background_appearance(appearance);
                    window.refresh();
                });
                if let Some(settings) = settings {
                    let _ = settings.update(cx, |_, window, _| {
                        window.set_background_appearance(appearance);
                        window.refresh();
                    });
                }
                if let Some(syntax) = syntax {
                    let _ = syntax.update(cx, |_, window, _| {
                        window.set_background_appearance(appearance);
                        window.refresh();
                    });
                }
                for handle in remotes {
                    let _ = handle.update(cx, |_, window, _| {
                        window.set_background_appearance(appearance);
                        window.refresh();
                    });
                }
            });
        });
    }

    fn set_glass(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.glass = on;
        glass::set(cx, &self.settings);
        self.apply_window_backgrounds(Some(window), cx);
        self.persist();
        cx.notify();
    }

    /// 设置或清除背景图片路径。
    fn set_wallpaper_path(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.settings.background_image = path.map(|path| path.to_string_lossy().to_string());
        glass::set(cx, &self.settings);
        self.apply_window_backgrounds(None, cx);
        self.persist();
        cx.notify();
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
                .id("polariscode-wallpaper")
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
        if !open && let Some(git) = &self.git {
            git.update(cx, |git, cx| git.close_overlays(cx));
        }
        self.persist();
        if !open {
            // 收起动画结束后再渲染一次，卸载已经移到宽度 0 的面板内容。
            let duration = motion::duration(motion::BASE, cx);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(duration).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        cx.notify();
    }

    /// 资源管理器右边缘的拖拽分隔条，类似 VSCode 的侧栏 sash。
    /// 使用绝对定位覆盖边界，不占用布局宽度，因此不会在侧栏和编辑器之间留下缝隙。
    fn explorer_resizer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let left = ACTIVITY_RAIL_WIDTH + self.settings.explorer_width_px - 4.0;
        let this = cx.entity();
        resize_handle("explorer-resizer", Axis::Horizontal, cx)
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left))
            .w(px(8.0))
            .aria_label("调整资源管理器宽度")
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, window, cx| {
                    window.prevent_default();
                    let _ = this.update(cx, |this, cx| {
                        this.explorer_drag_start =
                            Some((f32::from(event.position.x), this.settings.explorer_width_px));
                        cx.stop_propagation();
                    });
                },
            )
            .on_drag(ExplorerResizeDrag, |_, _, _, cx| cx.new(|_| EmptyView))
            .into_any_element()
    }

    /// 拖拽期间只更新内存宽度，避免鼠标移动频繁写设置文件。
    fn set_explorer_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = width.clamp(EXPLORER_MIN_PX, EXPLORER_MAX_PX);
        if (width - self.settings.explorer_width_px).abs() > f32::EPSILON {
            self.settings.explorer_width_px = width;
            cx.notify();
        }
    }

    /// 鼠标释放后清除拖拽起点，并把最终宽度写入设置。
    fn finish_explorer_resize(&mut self, cx: &mut Context<Self>) {
        if self.explorer_drag_start.take().is_some() {
            self.persist();
            cx.notify();
        }
    }

    /// 打开或关闭语言服务器；关闭时清掉诊断并结束进程。
    fn set_lsp_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.lsp_enabled = on;
        if !on {
            self.reset_lsp_state(cx);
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
            self.set_notice("行号无效", true, cx);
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
                    self.set_notice("列号无效", true, cx);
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
            self.set_notice("未打开文件夹", false, cx);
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
            self.set_notice("未打开文件夹", false, cx);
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
                self.set_notice(format!("无法启动语言服务器“{command}”：{error}"), true, cx);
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
            .filter(|doc| doc.language_id.as_ref() == "Rust")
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
        self.reset_lsp_state(cx);
        self.pending_lsp_open = None;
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
        self.stop_lsp();
        // 没握手就退出的，多半是找不到 rust-analyzer；先不再自动重试，避免每次打开文件都弹提示。
        if !was_initialized {
            self.lsp_failed = true;
        }
        self.clear_lsp_diagnostics(cx);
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
                    self.set_notice("没有悬停信息", false, cx);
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
            self.set_notice("未命名文档没有补全", false, cx);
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
            self.set_notice("语言服务器正在初始化", false, cx);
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
        self.open_settings_page(SettingsPage::System, window, cx);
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
        let background = self.background(cx);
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

    /// 关闭语法插件窗口并清理它拥有的提示/浮层。
    fn close_syntax_window(&mut self, window: &mut Window) {
        if self.overlay_window == Some(window.window_handle()) {
            self.overlay = Overlay::None;
            self.overlay_window = None;
        }
        self.plugin_notice = None;
        self.syntax_window = None;
        window.remove_window();
    }

    /// 关闭设置窗口并清理它拥有的提示/浮层。
    fn close_settings_window(&mut self, window: &mut Window) {
        if self.overlay_window == Some(window.window_handle()) {
            self.overlay = Overlay::None;
            self.overlay_window = None;
        }
        self.settings_window = None;
        window.remove_window();
    }

    fn open_commands(&mut self, cx: &mut Context<Self>) {
        self.pending_focus = false;
        self.overlay = Overlay::Commands;
        cx.notify();
    }

    /// 打开语法插件窗口；已经打开时切到指定栏目并把它带到前台。
    fn open_syntax_window(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        self.plugin_tab = tab;
        if let Some(handle) = self.syntax_window {
            if handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
            {
                cx.notify();
                return;
            }
            self.syntax_window = None;
        }
        if self.syntax_opening {
            return;
        }
        self.syntax_opening = true;
        let app = cx.entity();
        let background = self.background(cx);
        cx.defer(move |cx| {
            let root = app.clone();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.0), px(680.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(720.0), px(520.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(SYNTAX_TITLE.into()),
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
                cx.set_global(SyntaxWindowMarker(id));
                let focus = root.read(cx).syntax_focus.clone();
                window.focus(&focus, cx);
                root.clone()
            }) {
                Ok(handle) => {
                    let any: AnyWindowHandle = handle.into();
                    let _ = app.update(cx, |app, _| {
                        app.syntax_window = Some(any);
                        app.syntax_opening = false;
                    });
                }
                Err(error) => {
                    let _ = app.update(cx, |app, _| app.syntax_opening = false);
                    log::error!("语法插件：窗口未能打开：{error:#}");
                }
            }
        });
    }

    fn open_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.workspace.is_none() {
            self.set_notice("未打开文件夹", false, cx);
            return;
        }
        self.pending_focus = false;
        self.overlay = Overlay::QuickOpen;
        cx.notify();
    }

    fn run_command(&mut self, value: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        match value.as_ref() {
            "file.new" => self.new_file(window, cx),
            "file.open_file" => self.choose_file(cx),
            "file.open_folder" => self.choose_folder(cx),
            "file.save" => self.save_active(cx),
            "file.save_as" => self.save_as_active(cx),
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
            "app.quit" => self.request_app_quit(cx),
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
            Overlay::Prompt(prompt) => Some(match &prompt.kind {
                PromptKind::GoToLine => OverlayKind::GoToLine,
                PromptKind::NewFile { .. } => OverlayKind::NewFile,
                PromptKind::NewFolder { .. } => OverlayKind::NewFolder,
                PromptKind::Rename { .. } => OverlayKind::Rename,
            }),
            Overlay::RemoteForm(_) => Some(OverlayKind::RemoteForm),
            Overlay::RemoteKeyForm(_) => Some(OverlayKind::RemoteKeyForm),
            Overlay::RemoteKeyDelete(_) => Some(OverlayKind::RemoteKeyDelete),
            Overlay::RemoteSecret(_) => Some(OverlayKind::RemoteSecret),
            Overlay::DatabaseForm(_) => Some(OverlayKind::DatabaseForm),
            Overlay::DatabaseSecret(_) => Some(OverlayKind::DatabaseSecret),
            Overlay::AppClose(_) => Some(OverlayKind::AppClose),
            Overlay::TreeMenu(_) => Some(OverlayKind::TreeMenu),
            Overlay::DeletePath(_) => Some(OverlayKind::DeletePath),
            Overlay::ExitProject => Some(OverlayKind::ExitProject),
            Overlay::Projects(_) => Some(OverlayKind::Projects),
            Overlay::CloseTab(ix) => Some(OverlayKind::CloseTab(*ix)),
        }
    }

    fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.overlay, Overlay::RemoteKeyForm(_)) {
            self.close_remote_key_form(cx);
            return;
        }
        // 敏感输入在丢弃 Entity 前先清空，减少撤销历史残留。
        match &mut self.overlay {
            Overlay::RemoteSecret(secret) => {
                secret.input.update(cx, |input, cx| {
                    input.set_text(String::new(), cx);
                });
            }
            Overlay::DatabaseSecret(secret) => {
                secret.input.update(cx, |input, cx| {
                    input.set_text(String::new(), cx);
                });
            }
            Overlay::RemoteForm(form) => {
                form.test_secret.update(cx, |input, cx| {
                    input.set_text(String::new(), cx);
                });
            }
            _ => {}
        }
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
        let translucent = self.translucent(cx);
        let workspace = self.workspace_label();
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
                    .child("PolarisCode"),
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
            .children((!cfg!(target_os = "macos")).then(|| WindowControls::new("window-controls")));

        let background = if translucent { colors.glass } else { colors.bg };
        let bar = drag_region("titlebar", window, cx)
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(titlebar_height)
            .px_2()
            // 主窗口标题栏自行拼装；Windows 下让关闭按钮像 ColumnShell 一样贴住用户区右缘。
            .when(cfg!(target_os = "windows"), |bar| bar.pr_0())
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

    /// 资源管理器顶部的 Files / Git 自定义标签，命中区域覆盖整段。
    fn explorer_tab_button(
        &self,
        tab: ExplorerTab,
        icon: IconName,
        label: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let radius = theme.radius(Radius::Sm);
        let active = self.explorer_tab == tab;
        let this = cx.entity();
        div()
            .id(SharedString::from(format!("explorer-tab-{}", tab.key())))
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .justify_center()
            .gap_1()
            .h(px(24.0))
            .rounded(radius)
            .cursor_pointer()
            .when(active, |button| {
                button.bg(colors.active).text_color(colors.fg)
            })
            .when(!active, |button| {
                button
                    .text_color(colors.fg_muted)
                    .hover(|style| style.bg(colors.hover).text_color(colors.fg))
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.explorer_tab = tab;
                    if tab == ExplorerTab::Git {
                        this.refresh_git(cx);
                    } else if let Some(git) = &this.git {
                        git.update(cx, |git, cx| git.close_overlays(cx));
                    }
                    cx.notify();
                });
            })
            .child(Icon::new(icon).size(IconSize::Sm).color(if active {
                colors.accent
            } else {
                colors.fg_muted
            }))
            .child(div().text_size(theme.text_size(TextSize::Sm)).child(label))
            .into_any_element()
    }

    /// 左侧固定活动栏：上方是板块切换，下方是应用功能入口。
    fn activity_bar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let background = if self.translucent(cx) {
            colors.glass
        } else {
            colors.bg
        };
        let project_active = matches!(self.overlay, Overlay::Projects(_));
        let plugins_active = self.syntax_window.is_some_and(|handle| {
            cx.windows()
                .iter()
                .any(|window| window.window_id() == handle.window_id())
        });
        let settings_active = self.settings_window.is_some_and(|handle| {
            cx.windows()
                .iter()
                .any(|window| window.window_id() == handle.window_id())
        });
        let project = {
            let this = cx.entity();
            move |at: gpui::Point<gpui::Pixels>, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.toggle_project_menu(at, cx));
            }
        };
        let panels = {
            let this = cx.entity();
            move |panel: SidebarPanel, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    if this.settings.sidebar && this.sidebar_panel == panel {
                        this.set_sidebar(false, cx);
                    } else {
                        this.sidebar_panel = panel;
                        this.settings.sidebar = true;
                        this.persist();
                        cx.notify();
                    }
                });
            }
        };
        let utilities = {
            let this = cx.entity();
            move |utility: SidebarUtility, window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| match utility {
                    SidebarUtility::Plugins => {
                        this.open_syntax_window(this.plugin_tab, cx);
                    }
                    SidebarUtility::Settings => this.open_settings(window, cx),
                });
            }
        };
        SidebarRail::new(
            self.sidebar_panel,
            self.settings.sidebar,
            background,
            project,
            panels,
            utilities,
        )
        .project_active(project_active)
        .utility_active(move |utility| match utility {
            SidebarUtility::Plugins => plugins_active,
            SidebarUtility::Settings => settings_active,
        })
        .into_any_element()
    }

    /// 确保 Git 面板与当前工作区匹配；第一次在资源管理器出现时创建。
    fn ensure_git(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<GitPanel>> {
        let root = self.workspace.clone()?;
        if self.git_root.as_deref() != Some(root.as_path()) {
            let panel = cx.new(|cx| GitPanel::new(root.clone(), window, cx));
            let observed = cx.observe(&panel, |_, _, cx| cx.notify());
            let acted = cx.subscribe(&panel, |this, _, _: &GitActed, cx| {
                this.refresh_index();
                cx.notify();
            });
            self.git = Some(panel);
            self.git_root = Some(root);
            self._git_observed = Some(observed);
            self._git_acted = Some(acted);
        }
        self.git.clone()
    }

    /// 让 Git 面板重新读取仓库。
    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        if let Some(git) = &self.git {
            git.update(cx, |git, cx| git.refresh(cx));
        }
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
        let wide = px(self.settings.explorer_width_px);
        let narrow = px(0.0);
        let duration = motion::duration(motion::BASE, cx);
        let collapsing = collapsed && generation != 0 && changed.elapsed() < duration;
        // 收起时先让宽度动画把内容和背景一起裁掉，动画结束后再卸载面板，
        // 避免面板先变透明、编辑器随后才移动的割裂感。
        let content_visible = !collapsed || collapsing;
        let background = if self.translucent(cx) {
            colors.glass
        } else {
            colors.bg
        };
        let body = if content_visible {
            match self.sidebar_panel {
                SidebarPanel::Explorer => self.explorer(window, cx),
                SidebarPanel::Remote => self.remote_manager(window, cx),
                SidebarPanel::Database => self.database_manager(window, cx),
            }
        } else {
            div().into_any_element()
        };
        let column = div()
            .id("explorer")
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .when(content_visible, |column| column.bg(background))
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

    /// 未打开项目时的资源管理器引导页。
    fn explorer_empty(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        let this = cx.entity();
        let hover = colors.hover;
        let action = |icon: IconName,
                      label: &'static str,
                      primary: bool,
                      run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            div()
                .id(SharedString::from(format!("explorer-empty-{label}")))
                .flex()
                .items_center()
                .gap_2()
                .w_full()
                .h(px(38.0))
                .px_3()
                .rounded(radius)
                .border_1()
                .border_color(if primary {
                    colors.accent.opacity(0.55)
                } else {
                    colors.border
                })
                .bg(if primary {
                    colors.accent.opacity(0.12)
                } else {
                    colors.surface
                })
                .text_size(text_sm)
                .text_color(if primary { colors.accent } else { colors.fg })
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| run(this, window, cx));
                })
                .child(Icon::new(icon).size(IconSize::Sm).color(if primary {
                    colors.accent
                } else {
                    colors.fg_muted
                }))
                .child(label)
                .into_any_element()
        };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .h(cx.theme().control_height(ControlSize::Lg))
            .px_2()
            .text_size(text_xs)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(colors.fg_subtle)
            .child("资源管理器");
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .h_full()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap_2()
                    .px_3()
                    .pb_6()
                    .child(
                        div().flex().flex_col().gap_1().pb_2().child(
                            div()
                                .text_size(text_sm)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("未打开文件夹"),
                        ),
                    )
                    .child(action(
                        IconName::FileText,
                        "打开文件…",
                        false,
                        Self::choose_file_from_empty,
                    ))
                    .child(action(
                        IconName::FolderOpen,
                        "打开文件夹…",
                        true,
                        Self::choose_folder_from_empty,
                    ))
                    .child(action(
                        IconName::FilePlus,
                        "新建文本文件",
                        false,
                        Self::new_file,
                    )),
            )
            .into_any_element()
    }

    /// 侧边栏的 SQL 数据库连接管理器。
    fn database_manager(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        let this = cx.entity();
        let add = {
            let this = this.clone();
            Button::new("database-new", "新建连接")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.open_database_form(None, window, cx);
                    });
                })
        };
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .h(cx.theme().control_height(ControlSize::Lg))
            .px_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(text_xs)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.fg_subtle)
                    .child(Icon::new(IconName::Database).size(IconSize::Xs))
                    .child("数据库管理"),
            )
            .child(add);
        if self.settings.database_connections.is_empty() {
            let this = this.clone();
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .h_full()
                .child(header)
                .child(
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
                            Icon::new(IconName::Database)
                                .size(IconSize::Lg)
                                .color(colors.fg_subtle),
                        )
                        .child(
                            div()
                                .text_size(text_sm)
                                .text_color(colors.fg_muted)
                                .child("还没有数据库连接"),
                        )
                        .child(
                            Button::new("database-empty-new", "新建连接")
                                .size(ControlSize::Sm)
                                .variant(ButtonVariant::Primary)
                                .on_click(move |_, window, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.open_database_form(None, window, cx);
                                    });
                                }),
                        ),
                )
                .into_any_element();
        }
        let mut groups = Vec::new();
        for (engine_index, engine) in DatabaseEngine::ALL.into_iter().enumerate() {
            let connections: Vec<DatabaseConnection> = self
                .settings
                .database_connections
                .iter()
                .filter(|connection| connection.engine == engine)
                .cloned()
                .collect();
            if connections.is_empty() {
                continue;
            }
            let open = self.database_group_open[engine_index];
            let toggle = {
                let this = this.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| {
                        this.database_group_open[engine_index] =
                            !this.database_group_open[engine_index];
                        cx.notify();
                    });
                }
            };
            let mut rows = Vec::new();
            for connection in connections {
                let connected = self
                    .database_tabs
                    .iter()
                    .any(|tab| tab.connection_id == connection.id);
                let open_this = this.clone();
                let open_connection = connection.clone();
                let edit_this = this.clone();
                let edit_connection = connection.clone();
                let remove_this = this.clone();
                let remove_id = connection.id.clone();
                let endpoint = connection.endpoint();
                rows.push(
                    div()
                        .id(SharedString::from(format!(
                            "database-connection-{}",
                            connection.id
                        )))
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(radius)
                        .px_2()
                        .py_1p5()
                        .cursor_pointer()
                        .hover(move |style| style.bg(colors.hover))
                        .on_click(move |_, window, cx| {
                            let _ = open_this.update(cx, |this, cx| {
                                this.request_database_connection(
                                    open_connection.clone(),
                                    window,
                                    cx,
                                );
                            });
                        })
                        .child(
                            div()
                                .size(px(28.0))
                                .rounded(cx.theme().radius(Radius::Sm))
                                .bg(colors.active)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(if engine.is_file() {
                                        IconName::FileText
                                    } else {
                                        IconName::Database
                                    })
                                    .size(IconSize::Sm)
                                    .color(colors.accent),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(text_sm)
                                        .text_color(colors.fg)
                                        .child(connection.name.clone())
                                        .children(connected.then(|| {
                                            div().size(px(6.0)).rounded_full().bg(colors.accent)
                                        })),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(text_xs)
                                        .text_color(colors.fg_subtle)
                                        .child(endpoint),
                                ),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("database-edit-{}", connection.id)),
                                IconName::Pencil,
                            )
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip("编辑连接")
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let _ = edit_this.update(cx, |this, cx| {
                                    this.open_database_form(
                                        Some(edit_connection.clone()),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("database-delete-{}", connection.id)),
                                IconName::Trash2,
                            )
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .tooltip("删除连接")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = remove_this.update(cx, |this, cx| {
                                    this.delete_database_connection(&remove_id, cx);
                                });
                            }),
                        )
                        .into_any_element(),
                );
            }
            groups.push(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "database-group-{}",
                                engine.key()
                            )))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .cursor_pointer()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .hover(|row| row.bg(colors.hover))
                            .on_click(toggle)
                            .child(
                                Icon::new(if open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(IconSize::Xs)
                                .color(colors.fg_subtle),
                            )
                            .child(engine.label()),
                    )
                    .children(if open { rows } else { Vec::new() })
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .h_full()
            .child(header)
            .child(
                div()
                    .id("database-connections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(groups),
            )
            .into_any_element()
    }

    fn open_database_form(
        &mut self,
        existing: Option<DatabaseConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = existing
            .as_ref()
            .map_or(DatabaseEngine::Sqlite, |connection| connection.engine);
        let name = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("", |connection| connection.name.as_str()),
            "连接名称",
        );
        let host = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("localhost", |connection| connection.host.as_str()),
            "服务器地址",
        );
        let port = Self::database_input(
            window,
            cx,
            &existing.as_ref().map_or_else(
                || engine.default_port().to_string(),
                |connection| connection.port.to_string(),
            ),
            "端口",
        );
        let database = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("", |connection| connection.database.as_str()),
            "数据库名",
        );
        let username = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("", |connection| connection.username.as_str()),
            "用户名",
        );
        let file = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("", |connection| connection.file_path.as_str()),
            "SQLite 文件路径",
        );
        let odbc_dsn = Self::database_input(
            window,
            cx,
            existing
                .as_ref()
                .map_or("", |connection| connection.odbc_dsn.as_str()),
            "ODBC 连接字符串（不含密码）",
        );
        let focus = name.read(cx).focus_handle(cx);
        self.overlay = Overlay::DatabaseForm(DatabaseFormUi {
            id: existing.map(|connection| connection.id),
            engine,
            name,
            host,
            port,
            database,
            username,
            file,
            odbc_dsn,
            error: None,
        });
        self.overlay_window = Some(self.main_window);
        self.pending_focus = false;
        window.focus(&focus, cx);
        cx.notify();
    }

    fn database_input(
        window: &mut Window,
        cx: &mut Context<Self>,
        value: &str,
        placeholder: &'static str,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder(placeholder);
            input.set_text(value.to_string(), cx);
            input
        })
    }
    fn database_form_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Overlay::DatabaseForm(form) = &self.overlay else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let engine = form.engine;
        let title = if form.id.is_some() {
            "编辑数据库连接"
        } else {
            "新建数据库连接"
        };
        let this = cx.entity();
        let engine_select = {
            let this = this.clone();
            Select::new(
                "database-form-engine",
                DatabaseEngine::ALL
                    .into_iter()
                    .map(|engine| Choice::new(engine.key(), engine.label()))
                    .collect::<Vec<_>>(),
            )
            .label("数据库类型")
            .selected(engine.key())
            .size(ControlSize::Sm)
            .on_change(move |key, _, cx| {
                let engine = DatabaseEngine::ALL
                    .into_iter()
                    .find(|engine| engine.key() == key.as_ref())
                    .unwrap_or_default();
                let _ = this.update(cx, |this, cx| {
                    if let Overlay::DatabaseForm(form) = &mut this.overlay {
                        form.engine = engine;
                        form.error = None;
                    }
                    cx.notify();
                });
            })
        };
        let file = Input::new(&form.file);
        let odbc_dsn = Input::new(&form.odbc_dsn);
        let host = Input::new(&form.host);
        let port = Input::new(&form.port);
        let database = Input::new(&form.database);
        let username = Input::new(&form.username);
        let pick_file = {
            let this = this.clone();
            Button::new("database-pick-file", "选择…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_database_file(cx));
                })
        };
        let error = form.error.clone();
        let cancel = {
            let this = this.clone();
            Button::new("database-form-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let save = {
            let this = this.clone();
            Button::new("database-form-save", "保存")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.save_database_form(cx));
                })
        };
        let mut fields = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("名称"),
                    )
                    .child(Input::new(&form.name)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("类型"),
                    )
                    .child(engine_select),
            );
        if engine == DatabaseEngine::Sqlite {
            fields = fields.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("SQLite 文件"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(file))
                            .child(pick_file),
                    ),
            );
        } else if engine == DatabaseEngine::Odbc {
            fields = fields.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("ODBC 连接字符串"),
                    )
                    .child(odbc_dsn)
                    .child(
                        div()
                            .text_size(px(10.0))
                            .text_color(colors.fg_subtle)
                            .child("驱动需在系统中安装；密码留到连接时输入，不写入设置。"),
                    ),
            );
        } else {
            fields = fields
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(text_xs)
                                .text_color(colors.fg_subtle)
                                .child("服务器"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(host))
                                .child(div().w(px(90.0)).child(port)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(text_xs)
                                .text_color(colors.fg_subtle)
                                .child("数据库"),
                        )
                        .child(database),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(text_xs)
                                .text_color(colors.fg_subtle)
                                .child("用户名"),
                        )
                        .child(username),
                );
        }
        if let Some(error) = error {
            fields = fields.child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.danger)
                    .child(error),
            );
        }
        let card = div()
            .w(px(560.0))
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
            .child(fields)
            .child(div().flex().justify_end().gap_2().child(cancel).child(save));
        let dismiss = cx.entity();
        let _ = window;
        Backdrop::new("database-form-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn database_secret_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Overlay::DatabaseSecret(secret) = &self.overlay else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let this = cx.entity();
        let input = secret.input.clone();
        let connection = secret.connection.clone();
        let cancel = {
            let this = this.clone();
            Button::new("database-secret-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let connect = {
            let this = this.clone();
            let input = input.clone();
            let connection = connection.clone();
            Button::new("database-secret-connect", "连接")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let password = input.read(cx).text().to_string();
                    let _ = this.update(cx, |this, cx| {
                        this.database_secrets
                            .insert(connection.id.clone(), password.clone());
                        this.overlay = Overlay::None;
                        this.overlay_window = None;
                        this.open_database_tab(connection.clone(), Some(password), window, cx);
                    });
                })
        };
        let card = div()
            .w(px(440.0))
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
                    .child("连接数据库"),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(format!("{} · {}", connection.name, connection.endpoint())),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child("密码只用于本次运行，不写入设置文件；可留空。"),
            )
            .child(div().w_full().child(PasswordInput::new(&input)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(connect),
            );
        let dismiss = cx.entity();
        let _ = window;
        Backdrop::new("database-secret-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn choose_database_file(&mut self, cx: &mut Context<Self>) {
        self.pick_path(
            cx,
            true,
            false,
            "选择 SQLite 文件",
            "文件选择器",
            |this, path, cx| {
                if let Overlay::DatabaseForm(form) = &mut this.overlay {
                    form.file.update(cx, |input, cx| {
                        input.set_text(path.to_string_lossy().to_string(), cx);
                    });
                }
                cx.notify();
            },
        );
    }

    fn save_database_form(&mut self, cx: &mut Context<Self>) {
        let Overlay::DatabaseForm(form) = &self.overlay else {
            return;
        };
        let name = form.name.read(cx).text().trim().to_string();
        let host = form.host.read(cx).text().trim().to_string();
        let port_text = form.port.read(cx).text().trim().to_string();
        let database = form.database.read(cx).text().trim().to_string();
        let username = form.username.read(cx).text().trim().to_string();
        let file_path = form.file.read(cx).text().trim().to_string();
        let odbc_dsn = form.odbc_dsn.read(cx).text().trim().to_string();
        let engine = form.engine;
        let id = form.id.clone();
        let error = if name.is_empty() {
            Some("连接名称不能为空")
        } else if engine == DatabaseEngine::Sqlite && file_path.is_empty() {
            Some("请选择或填写 SQLite 文件")
        } else if matches!(engine, DatabaseEngine::Postgres | DatabaseEngine::MySql)
            && (host.is_empty() || database.is_empty())
        {
            Some("服务器和数据库名不能为空")
        } else if engine == DatabaseEngine::Odbc && odbc_dsn.is_empty() {
            Some("ODBC 连接字符串不能为空")
        } else if engine == DatabaseEngine::Odbc
            && (odbc_dsn.to_ascii_lowercase().contains("pwd=")
                || odbc_dsn.to_ascii_lowercase().contains("password="))
        {
            Some("连接字符串不能包含密码，连接时会单独输入")
        } else {
            None
        };
        if let Some(error) = error {
            if let Overlay::DatabaseForm(form) = &mut self.overlay {
                form.error = Some(error.into());
            }
            cx.notify();
            return;
        }
        let port = port_text
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .unwrap_or_else(|| engine.default_port());
        let connection = DatabaseConnection {
            id: id.clone().unwrap_or_else(DatabaseConnection::new_id),
            name,
            engine,
            host,
            port,
            database,
            username,
            file_path,
            odbc_dsn,
        };
        if let Some(id) = id {
            if let Some(existing) = self
                .settings
                .database_connections
                .iter_mut()
                .find(|connection| connection.id == id)
            {
                *existing = connection.clone();
            }
            self.close_database_tab_for_connection(&id, cx);
            self.database_secrets.remove(&id);
        } else {
            self.settings.database_connections.push(connection.clone());
        }
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.pending_focus = true;
        self.persist();
        self.set_notice(format!("已保存数据库连接 {}", connection.name), false, cx);
        cx.notify();
    }
    fn delete_database_connection(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings
            .database_connections
            .retain(|connection| connection.id != id);
        self.close_database_tab_for_connection(id, cx);
        self.database_secrets.remove(id);
        self.persist();
        self.set_notice("已删除数据库连接记录", false, cx);
        cx.notify();
    }

    fn request_database_connection(
        &mut self,
        connection: DatabaseConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.database_tab_index(&connection.id) {
            self.activate_database_tab(ix, cx);
            return;
        }
        if connection.engine == DatabaseEngine::Sqlite {
            self.open_database_tab(connection, None, window, cx);
            return;
        }
        if let Some(secret) = self.database_secrets.get(&connection.id).cloned() {
            self.open_database_tab(connection, Some(secret), window, cx);
            return;
        }
        let input = Self::password_field(window, cx, String::new(), "数据库密码");
        let focus = input.read(cx).focus_handle(cx);
        self.overlay = Overlay::DatabaseSecret(DatabaseSecretUi { connection, input });
        self.overlay_window = Some(window.window_handle());
        self.pending_focus = false;
        window.focus(&focus, cx);
        cx.notify();
    }

    fn open_database_tab(
        &mut self,
        connection: DatabaseConnection,
        secret: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.database_tab_index(&connection.id) {
            self.activate_database_tab(ix, cx);
            return;
        }
        let id: SharedString = format!("database-tab-{}", connection.id).into();
        let title: SharedString = connection.name.clone().into();
        let view = cx.new(|cx| {
            DatabaseView::new(connection.clone(), secret.unwrap_or_default(), window, cx)
        });
        if let Some(active) = self.active.take() {
            self.last_code_active = Some(active);
        }
        self.active_database = Some(self.database_tabs.len());
        self.database_tabs.push(DatabaseTab {
            id,
            connection_id: connection.id,
            title,
            view,
        });
        self.settings.sidebar = true;
        self.persist();
        cx.notify();
    }

    fn database_tab_index(&self, connection_id: &str) -> Option<usize> {
        self.database_tabs
            .iter()
            .position(|tab| tab.connection_id == connection_id)
    }

    fn activate_database_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.database_tabs.len() {
            return;
        }
        if self.active_database != Some(ix) {
            if let Some(active) = self.active.take() {
                self.last_code_active = Some(active);
            }
            self.active_database = Some(ix);
        }
        cx.notify();
    }

    fn close_database_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.database_tabs.len() {
            return;
        }
        let tab = self.database_tabs.remove(ix);
        tab.view.update(cx, |view, _| view.shutdown());
        let was_active = self.active_database == Some(ix);
        self.active_database = self.active_database.and_then(|active| {
            if active == ix {
                None
            } else if active > ix {
                Some(active - 1)
            } else {
                Some(active)
            }
        });
        if was_active {
            self.restore_code_active();
        }
        cx.notify();
    }

    fn close_database_tab_for_connection(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.database_tab_index(connection_id) {
            self.close_database_tab(ix, cx);
        }
    }

    /// 关闭应用前结束所有数据库标签和后台连接。
    fn close_all_database_tabs(&mut self, cx: &mut Context<Self>) {
        while let Some(tab) = self.database_tabs.pop() {
            tab.view.update(cx, |view, _| view.shutdown());
        }
        self.active_database = None;
    }

    fn restore_code_active(&mut self) {
        let previous = self.last_code_active;
        self.last_code_active = None;
        if self.docs.is_empty() {
            self.active = None;
            if !self.database_tabs.is_empty() {
                self.active_database = Some(0);
            }
        } else {
            let ix = previous.filter(|ix| *ix < self.docs.len()).unwrap_or(0);
            self.active = Some(ix);
            self.last_code_active = Some(ix);
        }
    }

    /// 侧边栏的 SSH / SFTP 连接管理器。
    fn remote_manager(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        let this = cx.entity();
        let tab_button = |tab: RemoteManagerTab, selected: bool| {
            let this = this.clone();
            div()
                .id(SharedString::from(format!("remote-tab-{}", tab.key())))
                .flex()
                .flex_1()
                .h(px(30.0))
                .items_center()
                .justify_center()
                .rounded(radius)
                .text_size(text_sm)
                .text_color(if selected {
                    colors.accent
                } else {
                    colors.fg_muted
                })
                .when(selected, |button| button.bg(colors.active))
                .cursor_pointer()
                .hover(move |style| style.bg(colors.hover))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.remote_tab = tab;
                        cx.notify();
                    });
                })
                .child(tab.label())
                .into_any_element()
        };
        let tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .child(tab_button(
                RemoteManagerTab::Connections,
                self.remote_tab == RemoteManagerTab::Connections,
            ))
            .child(tab_button(
                RemoteManagerTab::Keys,
                self.remote_tab == RemoteManagerTab::Keys,
            ));

        let add = match self.remote_tab {
            RemoteManagerTab::Connections => {
                let this = this.clone();
                Some(
                    Button::new("remote-new", "新建连接")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.open_remote_form(None, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }
            RemoteManagerTab::Keys => {
                let this = this.clone();
                Some(
                    Button::new("remote-key-new", "新建密钥")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.open_remote_key_form(false, window, cx);
                            });
                        })
                        .into_any_element(),
                )
            }
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .h(cx.theme().control_height(ControlSize::Lg))
            .px_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(text_xs)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colors.fg_subtle)
                    .child(Icon::new(IconName::Server).size(IconSize::Xs))
                    .child("远程连接"),
            )
            .children(add);
        let body = match self.remote_tab {
            RemoteManagerTab::Connections => self.remote_connections_view(cx),
            RemoteManagerTab::Keys => self.remote_keys_view(cx),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .h_full()
            .child(header)
            .child(tabs)
            .child(body)
            .into_any_element()
    }

    fn remote_connections_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        if self.settings.remote_connections.is_empty() {
            let this = cx.entity();
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .px_4()
                .child(
                    Icon::new(IconName::Server)
                        .size(IconSize::Lg)
                        .color(colors.fg_subtle),
                )
                .child(
                    div()
                        .text_size(text_sm)
                        .text_color(colors.fg_muted)
                        .child("还没有服务器连接"),
                )
                .child(
                    Button::new("remote-empty-new", "新建连接")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.open_remote_form(None, window, cx);
                            });
                        }),
                )
                .into_any_element();
        }
        let this = cx.entity();
        let mut rows = Vec::new();
        for connection in &self.settings.remote_connections {
            let connection = connection.clone();
            let connect = connection.clone();
            let connect_this = this.clone();
            let test = connection.clone();
            let test_this = this.clone();
            let edit = connection.clone();
            let edit_this = this.clone();
            let remove = connection.clone();
            let remove_this = this.clone();
            let auth_label = match &connection.auth {
                RemoteAuth::Password => "密码",
                RemoteAuth::Key { .. } => "私钥",
            };
            rows.push(
                div()
                    .id(SharedString::from(format!(
                        "remote-connection-{}",
                        connection.id
                    )))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(radius)
                    .px_2()
                    .py_1p5()
                    .cursor_pointer()
                    .hover(move |style| style.bg(colors.hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |_, window, cx| {
                        let _ = connect_this.update(cx, |this, cx| {
                            this.connect_remote(connect.clone(), window, cx);
                        });
                    })
                    .child(
                        div()
                            .size(px(28.0))
                            .rounded(cx.theme().radius(Radius::Sm))
                            .bg(colors.active)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Server)
                                    .size(IconSize::Sm)
                                    .color(colors.accent),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(text_sm)
                                    .text_color(colors.fg)
                                    .child(connection.name.clone()),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child(format!("{} · {auth_label}", connection.label())),
                            ),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remote-test-{}", connection.id)),
                            IconName::Activity,
                        )
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("测试连接")
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = test_this.update(cx, |this, cx| {
                                this.test_remote(test.clone(), window, cx);
                            });
                        }),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remote-edit-{}", connection.id)),
                            IconName::Pencil,
                        )
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("编辑连接")
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            let _ = edit_this.update(cx, |this, cx| {
                                this.open_remote_form(Some(edit.clone()), window, cx);
                            });
                        }),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remote-delete-{}", connection.id)),
                            IconName::Trash2,
                        )
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("删除连接")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = remove_this.update(cx, |this, cx| {
                                this.delete_remote_connection(&remove.id, cx);
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id("remote-connections")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_1()
            .children(rows)
            .into_any_element()
    }

    fn remote_keys_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        if self.settings.remote_keys.is_empty() {
            let this = cx.entity();
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_4()
                .child(
                    Icon::new(IconName::Key)
                        .size(IconSize::Lg)
                        .color(colors.fg_subtle),
                )
                .child(
                    div()
                        .text_size(text_sm)
                        .text_color(colors.fg_muted)
                        .child("还没有 SSH 私钥"),
                )
                .child(
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child("支持 OpenSSH、PKCS#1/PKCS#8 和 PuTTY PPK 格式。"),
                )
                .child(
                    Button::new("remote-key-empty-new", "新建密钥")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.open_remote_key_form(false, window, cx);
                            });
                        }),
                )
                .into_any_element();
        }
        let this = cx.entity();
        let mut rows = Vec::new();
        for key in &self.settings.remote_keys {
            let remove_id = key.id.clone();
            let remove_this = this.clone();
            let algorithm = if key.algorithm.is_empty() {
                if key.encrypted {
                    "待解锁私钥"
                } else {
                    "未知算法"
                }
            } else {
                &key.algorithm
            };
            let mut detail = algorithm.to_string();
            if key.encrypted {
                detail.push_str(" · 需要口令");
                if let Some(cipher) = &key.cipher {
                    detail.push_str(" · ");
                    detail.push_str(cipher);
                }
            }
            if !key.fingerprint.is_empty() {
                detail.push_str(" · ");
                detail.push_str(&key.fingerprint);
            }
            if key.managed {
                detail.push_str(" · 本机密钥库");
            }
            rows.push(
                div()
                    .id(SharedString::from(format!("remote-key-{}", key.id)))
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(radius)
                    .px_2()
                    .py_1p5()
                    .child(
                        Icon::new(IconName::Key)
                            .size(IconSize::Sm)
                            .color(colors.accent),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(text_sm)
                                    .text_color(colors.fg)
                                    .child(key.name.clone()),
                            )
                            .child(
                                div()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child(detail),
                            ),
                    )
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remote-key-delete-{}", key.id)),
                            IconName::Trash2,
                        )
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .tooltip("删除密钥")
                        .on_click(move |_, _, cx| {
                            let _ = remove_this.update(cx, |this, cx| {
                                this.delete_remote_key(&remove_id, cx);
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        div()
            .id("remote-keys")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_1()
            .children(rows)
            .into_any_element()
    }

    fn open_remote_form(
        &mut self,
        editing: Option<RemoteConnection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (editing_id, name, host, port, username, remote_dir, auth, key_id) = match editing {
            Some(connection) => {
                let auth = match &connection.auth {
                    RemoteAuth::Password => RemoteAuthChoice::Password,
                    RemoteAuth::Key { .. } => RemoteAuthChoice::Key,
                };
                (
                    Some(connection.id.clone()),
                    connection.name,
                    connection.host,
                    connection.port.to_string(),
                    connection.username,
                    connection.remote_dir,
                    auth,
                    connection.auth.key_id().map(str::to_string),
                )
            }
            None => (
                None,
                String::new(),
                String::new(),
                "22".to_string(),
                String::new(),
                ".".to_string(),
                RemoteAuthChoice::Key,
                self.settings.remote_keys.first().map(|key| key.id.clone()),
            ),
        };
        let name = Self::text_field(window, cx, name, "生产服务器");
        let host = Self::text_field(window, cx, host, "主机名或 IP");
        let port = Self::text_field(window, cx, port, "22");
        let username = Self::text_field(window, cx, username, "登录用户名");
        let remote_dir = Self::text_field(window, cx, remote_dir, "远端目录（默认主目录）");
        let test_secret = Self::password_field(window, cx, String::new(), "测试密码或私钥口令");
        self.overlay = Overlay::RemoteForm(RemoteFormUi {
            editing_id,
            name,
            host,
            port,
            username,
            remote_dir,
            auth,
            key_id,
            test_secret,
            testing: false,
            test_result: None,
        });
        self.overlay_window = Some(window.window_handle());
        self.pending_focus = false;
        cx.notify();
    }

    fn remote_key_form_overlay(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Overlay::RemoteKeyForm(form) = &self.overlay else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let name = form.name.clone();
        let secret = form.secret.clone();
        let error = form.error.clone();
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("remote-key-form-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.close_remote_key_form(cx));
                })
        };
        let save = {
            let this = this.clone();
            Button::new("remote-key-form-save", "保存密钥")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.save_remote_key_form(cx));
                })
        };
        let error_box = error.map(|message| {
            div()
                .rounded(theme.radius(Radius::Md))
                .bg(colors.danger_subtle)
                .px_3()
                .py_2()
                .text_size(text_xs)
                .text_color(colors.danger)
                .child(message)
        });
        let card = div()
            .id("remote-key-form-card")
            .w(px(620.0))
            .max_h(px(500.0))
            .overflow_y_scroll()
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Lg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("新建 SSH 密钥"),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("私钥保存在本机密钥库。"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("密钥名称"),
                    )
                    .child(div().w_full().child(Input::new(&name))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("私钥内容"),
                    )
                    .child(
                        div()
                            .w_full()
                            .font_family(theme.mono_family.clone())
                            .child(Input::new(&secret)),
                    ),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("支持 OpenSSH、PKCS#1/PKCS#8 和 PuTTY PPK。"),
            )
            .children(error_box)
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .pt_1()
                    .child(cancel)
                    .child(save),
            );
        let dismiss = cx.entity();
        Backdrop::new("remote-key-form-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.close_remote_key_form(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn remote_form_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Overlay::RemoteForm(form) = &self.overlay else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let editing = form.editing_id.is_some();
        let (name, host, port, username, remote_dir) = (
            form.name.clone(),
            form.host.clone(),
            form.port.clone(),
            form.username.clone(),
            form.remote_dir.clone(),
        );
        let auth = form.auth;
        let key_id = form.key_id.clone();
        let test_secret = form.test_secret.clone();
        // 始终允许临时口令：连接时以磁盘私钥为准，旧元数据可能没有标记加密。
        let needs_test_secret = true;
        let testing = form.testing;
        let test_result = form.test_result.clone();
        let key_choices: Vec<Choice> = self
            .settings
            .remote_keys
            .iter()
            .map(|key| Choice::new(key.id.clone(), key.name.clone()))
            .collect();
        let selected_key = key_id.clone().unwrap_or_default();
        let first_key = self.settings.remote_keys.first().map(|key| key.id.clone());
        let this = cx.entity();

        let auth_select = {
            let this = this.clone();
            Select::new(
                "remote-form-auth",
                [Choice::new("key", "私钥"), Choice::new("password", "密码")],
            )
            .label("认证方式")
            .selected(auth.key())
            .size(ControlSize::Sm)
            .on_change(move |key, _, cx| {
                let auth = if key.as_ref() == "password" {
                    RemoteAuthChoice::Password
                } else {
                    RemoteAuthChoice::Key
                };
                if auth == RemoteAuthChoice::Key && first_key.is_none() {
                    let _ = this.update(cx, |this, cx| {
                        this.set_notice("没有可用的私钥，需在密钥页新建密钥。", true, cx);
                    });
                }
                let _ = this.update(cx, |this, cx| {
                    if let Overlay::RemoteForm(form) = &mut this.overlay {
                        form.auth = auth;
                        if auth == RemoteAuthChoice::Key && form.key_id.is_none() {
                            form.key_id = first_key.clone();
                        }
                        form.test_result = None;
                    }
                    cx.notify();
                });
            })
        };
        let key_select = {
            let this = this.clone();
            Select::new("remote-form-key", key_choices.clone())
                .label("私钥")
                .selected(selected_key)
                .placeholder("选择私钥")
                .size(ControlSize::Sm)
                .disabled(key_choices.is_empty())
                .on_change(move |key, _, cx| {
                    let key = key.to_string();
                    let _ = this.update(cx, |this, cx| {
                        if let Overlay::RemoteForm(form) = &mut this.overlay {
                            form.auth = RemoteAuthChoice::Key;
                            form.key_id = Some(key);
                            form.test_result = None;
                        }
                        cx.notify();
                    });
                })
        };
        let generate_key = {
            let this = this.clone();
            Button::new("remote-form-generate-key", "新建密钥…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.open_remote_key_form(true, window, cx);
                    });
                })
        };
        let cancel = {
            let this = this.clone();
            Button::new("remote-form-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let test = {
            let this = this.clone();
            Button::new(
                "remote-form-test",
                if testing {
                    "测试中…"
                } else {
                    "测试连接"
                },
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Secondary)
            .disabled(testing)
            .on_click(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.test_remote_form(window, cx));
            })
        };
        let save = {
            let this = this.clone();
            Button::new(
                "remote-form-save",
                if editing {
                    "保存修改"
                } else {
                    "创建连接"
                },
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Primary)
            .on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.save_remote_form(cx));
            })
        };
        let field = |label: &'static str, input: Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_muted)
                        .child(label),
                )
                .child(div().w_full().child(Input::new(&input)))
        };
        let key_row = if auth == RemoteAuthChoice::Key {
            div()
                .flex()
                .items_end()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(text_xs)
                                .text_color(colors.fg_muted)
                                .child("私钥"),
                        )
                        .child(key_select),
                )
                .child(generate_key)
        } else {
            div()
        };
        let result = test_result.map(|(message, error)| {
            div()
                .rounded(theme.radius(Radius::Md))
                .bg(if error {
                    colors.danger_subtle
                } else {
                    colors.success_subtle
                })
                .px_3()
                .py_2()
                .text_size(text_xs)
                .text_color(if error { colors.danger } else { colors.success })
                .child(message)
        });
        let card = div()
            .id("remote-form-card")
            .w(px(580.0))
            .max_h(px(700.0))
            .overflow_y_scroll()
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
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(theme.text_size(TextSize::Lg))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if editing {
                        "编辑远程连接"
                    } else {
                        "新建远程连接"
                    }),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("密码和私钥口令不会保存。"),
            )
            .child(field("连接名称", name))
            .child(field("服务器", host))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().child(field("用户名", username)))
                    .child(div().w(px(110.0)).child(field("端口", port))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("认证方式"),
                    )
                    .child(auth_select),
            )
            .child(key_row)
            .children(needs_test_secret.then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("测试密码 / 口令"),
                    )
                    .child(div().w_full().child(PasswordInput::new(&test_secret)))
            }))
            .child(field("远端初始目录（留空为主目录）", remote_dir))
            .children(result)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .pt_1()
                    .child(test)
                    .child(div().flex().gap_1().child(cancel).child(save)),
            );
        let dismiss = cx.entity();
        let _ = window;
        Backdrop::new("remote-form-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn remote_form_connection(
        &self,
        cx: &App,
    ) -> Result<(Option<String>, RemoteConnection), String> {
        let Overlay::RemoteForm(form) = &self.overlay else {
            return Err("连接表单已关闭".to_string());
        };
        let name = form.name.read(cx).text().to_string();
        let host = form.host.read(cx).text().to_string();
        let port = form
            .port
            .read(cx)
            .text()
            .trim()
            .parse::<u16>()
            .map_err(|_| "端口必须是 1–65535 之间的数字".to_string())?;
        let username = form.username.read(cx).text().to_string();
        let remote_dir = form.remote_dir.read(cx).text().to_string();
        let auth = match form.auth {
            RemoteAuthChoice::Password => RemoteAuth::Password,
            RemoteAuthChoice::Key => {
                let key_id = form
                    .key_id
                    .clone()
                    .filter(|key_id| {
                        self.settings
                            .remote_keys
                            .iter()
                            .any(|key| &key.id == key_id)
                    })
                    .ok_or_else(|| "未选择私钥".to_string())?;
                RemoteAuth::Key { key_id }
            }
        };
        let mut connection = RemoteConnection {
            id: form
                .editing_id
                .clone()
                .unwrap_or_else(RemoteConnection::new_id),
            name,
            host,
            port,
            username,
            auth,
            remote_dir,
        };
        connection.normalize();
        connection.validate()?;
        Ok((form.editing_id.clone(), connection))
    }

    fn save_remote_form(&mut self, cx: &mut Context<Self>) {
        let (editing_id, connection) = match self.remote_form_connection(cx) {
            Ok(value) => value,
            Err(error) => {
                self.set_notice(error, true, cx);
                return;
            }
        };
        if let Some(id) = &editing_id {
            if let Some(existing) = self
                .settings
                .remote_connections
                .iter_mut()
                .find(|item| &item.id == id)
            {
                *existing = connection;
            } else {
                self.settings.remote_connections.push(connection);
            }
        } else {
            self.settings.remote_connections.push(connection);
        }
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.remote_tab = RemoteManagerTab::Connections;
        self.persist();
        self.set_notice("已保存远程连接", false, cx);
        cx.notify();
    }

    fn test_remote_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let (_, connection) = match self.remote_form_connection(cx) {
            Ok(value) => value,
            Err(error) => {
                if let Overlay::RemoteForm(form) = &mut self.overlay {
                    form.testing = false;
                    form.test_result = Some((error.clone(), true));
                }
                self.set_notice(error, true, cx);
                return;
            }
        };
        let mut secret = None;
        let key_path = match &connection.auth {
            RemoteAuth::Key { key_id } => {
                let Some(key) = self
                    .settings
                    .remote_keys
                    .iter()
                    .find(|key| &key.id == key_id)
                    .cloned()
                else {
                    if let Overlay::RemoteForm(form) = &mut self.overlay {
                        form.testing = false;
                        form.test_result = Some(("找不到连接引用的私钥".to_string(), true));
                    }
                    cx.notify();
                    return;
                };
                let encrypted = match self.inspect_remote_key_for_connect(&key, cx) {
                    Ok(encrypted) => encrypted,
                    Err(error) => {
                        if let Overlay::RemoteForm(form) = &mut self.overlay {
                            form.testing = false;
                            form.test_result = Some((error, true));
                        }
                        cx.notify();
                        return;
                    }
                };
                if encrypted {
                    let value = match &self.overlay {
                        Overlay::RemoteForm(form) => form.test_secret.read(cx).text().to_string(),
                        _ => String::new(),
                    };
                    if value.is_empty() {
                        if let Overlay::RemoteForm(form) = &mut self.overlay {
                            form.testing = false;
                            form.test_result = Some(("未填写测试私钥口令".to_string(), true));
                        }
                        cx.notify();
                        return;
                    }
                    secret = Some(value);
                }
                Some(key.path())
            }
            RemoteAuth::Password => {
                let value = match &self.overlay {
                    Overlay::RemoteForm(form) => form.test_secret.read(cx).text().to_string(),
                    _ => String::new(),
                };
                if value.is_empty() {
                    if let Overlay::RemoteForm(form) = &mut self.overlay {
                        form.testing = false;
                        form.test_result = Some(("未填写测试密码".to_string(), true));
                    }
                    cx.notify();
                    return;
                }
                secret = Some(value);
                None
            }
        };
        if let Overlay::RemoteForm(form) = &mut self.overlay {
            form.testing = true;
            form.test_result = None;
        }
        cx.notify();
        let receiver = match remote::probe_async(
            connection,
            key_path,
            RemoteCredentials { secret },
            RemotePolicy::from_settings(&self.settings),
        ) {
            Ok(receiver) => receiver,
            Err(error) => {
                if let Overlay::RemoteForm(form) = &mut self.overlay {
                    form.testing = false;
                    form.test_result = Some((error, true));
                }
                cx.notify();
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let result = receiver.recv().await;
            let _ = this.update(cx, |this, cx| {
                if let Overlay::RemoteForm(form) = &mut this.overlay {
                    form.testing = false;
                    form.test_result = Some(match result {
                        Ok(Ok(path)) => (format!("连接成功，远端目录：{path}"), false),
                        Ok(Err(error)) => (error, true),
                        Err(_) => ("连接测试被取消".to_string(), true),
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn text_field(
        window: &mut Window,
        cx: &mut Context<Self>,
        value: String,
        placeholder: &'static str,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder(placeholder);
            input.set_text(value, cx);
            input
        })
    }

    /// 密码/口令输入框必须从创建时就启用遮罩，不能只靠外层 PasswordInput。
    fn password_field(
        window: &mut Window,
        cx: &mut Context<Self>,
        value: String,
        placeholder: &'static str,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            let mut input = TextInput::new(window, cx).masked().placeholder(placeholder);
            input.set_text(value, cx);
            input
        })
    }

    /// 打开新建密钥表单；从连接表单进入时暂存原表单。
    fn open_remote_key_form(
        &mut self,
        from_connection_form: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut return_to = None;
        if from_connection_form {
            if matches!(&self.overlay, Overlay::RemoteForm(_))
                && let Overlay::RemoteForm(mut form) =
                    std::mem::replace(&mut self.overlay, Overlay::None)
            {
                // 暂存期间原表单不在前台，结束进行中的测试，避免恢复后卡在“测试中…”。
                form.testing = false;
                return_to = Some(Box::new(form));
            }
        } else {
            self.overlay = Overlay::None;
        }
        let name = Self::text_field(window, cx, String::new(), "生产服务器");
        let secret = Self::multiline_field(
            window,
            cx,
            String::new(),
            "粘贴 OpenSSH / PEM / PKCS#8 / PuTTY PPK 私钥",
        );
        self.overlay = Overlay::RemoteKeyForm(RemoteKeyFormUi {
            name: name.clone(),
            secret,
            error: None,
            return_to,
        });
        self.overlay_window = Some(window.window_handle());
        self.pending_focus = false;
        window.focus(&name.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// 关闭新建密钥表单并按来源恢复连接表单；敏感文本清空后随 Entity 一起丢弃。
    fn close_remote_key_form(&mut self, cx: &mut Context<Self>) {
        let Overlay::RemoteKeyForm(form) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            return;
        };
        form.secret
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        if let Some(previous) = form.return_to {
            self.overlay = Overlay::RemoteForm(*previous);
            self.pending_focus = false;
        } else {
            self.overlay_window = None;
            self.pending_focus = true;
        }
        cx.notify();
    }

    fn set_remote_key_error(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Overlay::RemoteKeyForm(form) = &mut self.overlay {
            form.error = Some(message.into());
        }
        cx.notify();
    }

    fn save_remote_key_form(&mut self, cx: &mut Context<Self>) {
        let Overlay::RemoteKeyForm(form) = &self.overlay else {
            return;
        };
        let raw_name = form.name.read(cx).text().to_string();
        let secret = form.secret.read(cx).text().to_string();
        let name = match RemoteKey::validate_name(&raw_name) {
            Ok(name) => name,
            Err(error) => {
                self.set_remote_key_error(error, cx);
                return;
            }
        };
        if self
            .settings
            .remote_keys
            .iter()
            .any(|key| key.name.eq_ignore_ascii_case(&name))
        {
            self.set_remote_key_error("已存在同名密钥", cx);
            return;
        }
        let directory = match settings::ensure_keys_dir() {
            Ok(directory) => directory,
            Err(error) => {
                self.set_remote_key_error(error, cx);
                return;
            }
        };
        let key = match RemoteKey::store_from_text(&directory, &name, &secret) {
            Ok(key) => key,
            Err(error) => {
                self.set_remote_key_error(error, cx);
                return;
            }
        };
        if let Some(existing) = RemoteKey::find_duplicate(&self.settings.remote_keys, &key) {
            let _ = std::fs::remove_file(key.path());
            self.set_remote_key_error(format!("已存在相同的私钥：{}", existing.name), cx);
            return;
        }

        self.settings.remote_keys.push(key.clone());
        self.persist();
        let Overlay::RemoteKeyForm(form) = std::mem::replace(&mut self.overlay, Overlay::None)
        else {
            return;
        };
        form.secret
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        let restored_form = form.return_to.is_some();
        if let Some(mut previous) = form.return_to {
            previous.auth = RemoteAuthChoice::Key;
            previous.key_id = Some(key.id.clone());
            previous.test_result = Some((format!("已创建密钥：{}", key.name), false));
            self.overlay = Overlay::RemoteForm(*previous);
            self.pending_focus = false;
        } else {
            self.remote_tab = RemoteManagerTab::Keys;
            self.overlay_window = None;
            self.pending_focus = true;
        }
        if !restored_form {
            self.set_notice(format!("已保存密钥 {}", key.name), false, cx);
        }
        cx.notify();
    }

    fn multiline_field(
        window: &mut Window,
        cx: &mut Context<Self>,
        value: String,
        placeholder: &'static str,
    ) -> Entity<TextInput> {
        cx.new(|cx| {
            let mut input = TextInput::new(window, cx)
                .multi_line(8, 12)
                .placeholder(placeholder);
            input.set_text(value, cx);
            input
        })
    }

    fn delete_remote_connection(&mut self, id: &str, cx: &mut Context<Self>) {
        self.settings
            .remote_connections
            .retain(|connection| connection.id != id);
        self.persist();
        self.set_notice("已删除连接记录", false, cx);
        cx.notify();
    }

    fn delete_remote_key(&mut self, id: &str, cx: &mut Context<Self>) {
        if self
            .settings
            .remote_connections
            .iter()
            .any(|connection| connection.auth.key_id() == Some(id))
        {
            self.set_notice("密钥仍被连接使用，无法删除", true, cx);
            return;
        }
        let Some(key) = self
            .settings
            .remote_keys
            .iter()
            .find(|key| key.id == id)
            .cloned()
        else {
            return;
        };
        self.overlay = Overlay::RemoteKeyDelete(key);
        self.overlay_window = Some(self.main_window);
        self.pending_focus = false;
        cx.notify();
    }

    fn confirm_delete_remote_key(&mut self, key: RemoteKey, cx: &mut Context<Self>) {
        if self
            .settings
            .remote_connections
            .iter()
            .any(|connection| connection.auth.key_id() == Some(&key.id))
        {
            self.overlay = Overlay::None;
            self.overlay_window = None;
            self.pending_focus = true;
            self.set_notice("密钥仍被连接使用，无法删除", true, cx);
            return;
        }
        let file = managed_key_file(&key);
        if let Some(path) = &file
            && let Err(error) = std::fs::remove_file(path)
        {
            self.overlay = Overlay::None;
            self.overlay_window = None;
            self.pending_focus = true;
            self.set_notice(
                format!("无法删除私钥文件 {}：{error}", path.display()),
                true,
                cx,
            );
            return;
        }
        self.settings.remote_keys.retain(|item| item.id != key.id);
        self.persist();
        self.overlay = Overlay::None;
        self.overlay_window = None;
        self.pending_focus = true;
        let message = if file.is_some() {
            "已删除密钥和私钥文件"
        } else if key.managed {
            "已删除密钥记录，密钥库文件不存在或未删除"
        } else {
            "已删除密钥记录，磁盘文件仍保留"
        };
        self.set_notice(message, false, cx);
        cx.notify();
    }

    fn remote_key_delete_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Overlay::RemoteKeyDelete(key) = &self.overlay else {
            return div().into_any_element();
        };
        let key = key.clone();
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let deletes_file = managed_key_file(&key).is_some();
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("remote-key-delete-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let delete = {
            let this = this.clone();
            let key = key.clone();
            Button::new("remote-key-delete-confirm", "删除密钥")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.confirm_delete_remote_key(key.clone(), cx);
                    });
                })
        };
        let message = if deletes_file {
            "密钥记录和密钥库文件将被永久删除，无法撤销。"
        } else if key.managed {
            "将删除密钥记录；密钥库文件不可访问，不会删除其他文件。"
        } else {
            "将只删除密钥记录，密钥文件保留。"
        };
        let card = div()
            .w(px(500.0))
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_size(text_sm)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("删除密钥？"),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child(key.name.clone()),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(if deletes_file {
                        colors.danger
                    } else {
                        colors.fg_muted
                    })
                    .child(message),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(delete),
            );
        let dismiss = cx.entity();
        Backdrop::new("remote-key-delete-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    /// 连接前以磁盘内容为准检查密钥；同时修正旧设置里过期的加密/算法元数据。
    fn inspect_remote_key_for_connect(
        &mut self,
        key: &RemoteKey,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        let inspection = RemoteKey::inspect_file(&key.path())?;
        let fingerprint_mismatch = !key.fingerprint.is_empty()
            && !inspection.fingerprint.is_empty()
            && key.fingerprint != inspection.fingerprint;
        if fingerprint_mismatch && key.managed {
            return Err(format!(
                "私钥文件与密钥记录不一致（记录 {}，文件 {}）。密钥库文件可能已被替换，需恢复原文件或重新添加私钥。",
                key.fingerprint, inspection.fingerprint
            ));
        }
        if fingerprint_mismatch {
            self.set_notice("密钥文件与旧记录不一致，已更新指纹。", true, cx);
        }
        let mut changed = false;
        if let Some(item) = self
            .settings
            .remote_keys
            .iter_mut()
            .find(|item| item.id == key.id)
        {
            if item.encrypted != inspection.encrypted {
                item.encrypted = inspection.encrypted;
                changed = true;
            }
            if !inspection.algorithm.is_empty() && item.algorithm != inspection.algorithm {
                item.algorithm = inspection.algorithm.clone();
                changed = true;
            }
            if (item.fingerprint.is_empty() || fingerprint_mismatch)
                && !inspection.fingerprint.is_empty()
            {
                item.fingerprint = inspection.fingerprint.clone();
                changed = true;
            }
            if item.cipher != inspection.cipher {
                item.cipher = inspection.cipher.clone();
                changed = true;
            }
            if item.kdf_rounds != inspection.kdf_rounds {
                item.kdf_rounds = inspection.kdf_rounds;
                changed = true;
            }
        }
        if changed {
            self.persist();
        }
        Ok(inspection.encrypted)
    }

    fn connect_remote(
        &mut self,
        connection: RemoteConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &connection.auth {
            RemoteAuth::Password => {
                self.open_remote_secret(
                    connection,
                    None,
                    "输入 SSH 密码",
                    "密码不会保存。",
                    false,
                    window,
                    cx,
                );
            }
            RemoteAuth::Key { key_id } => {
                let Some(key) = self
                    .settings
                    .remote_keys
                    .iter()
                    .find(|key| &key.id == key_id)
                    .cloned()
                else {
                    self.set_notice("连接引用的私钥不在密钥库中", true, cx);
                    return;
                };
                match self.inspect_remote_key_for_connect(&key, cx) {
                    Ok(true) => self.open_remote_secret(
                        connection,
                        Some(key.path()),
                        "输入私钥口令",
                        "口令不会保存。",
                        false,
                        window,
                        cx,
                    ),
                    Ok(false) => self.open_remote_window(
                        connection,
                        Some(key.path()),
                        RemoteCredentials::default(),
                        cx,
                    ),
                    Err(error) => self.set_notice(error, true, cx),
                }
            }
        }
    }

    /// 测试一条已保存的连接；密码或口令在浮层中临时输入。
    fn test_remote(
        &mut self,
        connection: RemoteConnection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match &connection.auth {
            RemoteAuth::Password => {
                self.open_remote_secret(
                    connection,
                    None,
                    "测试 SSH 密码",
                    "仅测试 SSH 登录。",
                    true,
                    window,
                    cx,
                );
            }
            RemoteAuth::Key { key_id } => {
                let Some(key) = self
                    .settings
                    .remote_keys
                    .iter()
                    .find(|key| &key.id == key_id)
                    .cloned()
                else {
                    self.set_notice("连接引用的私钥不在密钥库中", true, cx);
                    return;
                };
                match self.inspect_remote_key_for_connect(&key, cx) {
                    Ok(true) => self.open_remote_secret(
                        connection,
                        Some(key.path()),
                        "测试私钥口令",
                        "仅测试 SSH 登录。",
                        true,
                        window,
                        cx,
                    ),
                    Ok(false) => self.probe_remote_profile(
                        connection,
                        Some(key.path()),
                        RemoteCredentials::default(),
                        cx,
                    ),
                    Err(error) => self.set_notice(error, true, cx),
                }
            }
        }
    }

    /// 在后台验证 SSH 登录，结果通过状态提示返回。
    fn probe_remote_profile(
        &mut self,
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        credentials: RemoteCredentials,
        cx: &mut Context<Self>,
    ) {
        let label = connection.label();
        self.set_notice(format!("正在测试 {label}…"), false, cx);
        let receiver = match remote::probe_async(
            connection,
            key_path,
            credentials,
            RemotePolicy::from_settings(&self.settings),
        ) {
            Ok(receiver) => receiver,
            Err(error) => {
                self.set_notice(error, true, cx);
                return;
            }
        };
        cx.spawn(async move |this, cx| {
            let result = receiver.recv().await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(Ok(path)) => {
                    this.set_notice(format!("连接成功：{label} · 远端目录 {path}"), false, cx)
                }
                Ok(Err(error)) => this.set_notice(format!("连接失败：{error}"), true, cx),
                Err(_) => this.set_notice("连接测试未完成", true, cx),
            });
        })
        .detach();
    }

    fn open_remote_secret(
        &mut self,
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        title: &'static str,
        hint: &'static str,
        test_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = Self::password_field(
            window,
            cx,
            String::new(),
            if key_path.is_some() {
                "私钥口令"
            } else {
                "SSH 密码"
            },
        );
        self.overlay = Overlay::RemoteSecret(RemoteSecretUi {
            connection,
            key_path,
            title,
            hint,
            test_only,
            input,
        });
        self.overlay_window = Some(window.window_handle());
        self.pending_focus = false;
        let focus = match &self.overlay {
            Overlay::RemoteSecret(ui) => ui.input.read(cx).focus_handle(cx),
            _ => self.focus.clone(),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn remote_secret_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Overlay::RemoteSecret(ui) = &self.overlay else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let title = ui.title;
        let hint = ui.hint;
        let connection = ui.connection.clone();
        let key_path = ui.key_path.clone();
        let test_only = ui.test_only;
        let input = ui.input.clone();
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("remote-secret-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let connect = {
            let this = this.clone();
            let input_for_connect = input.clone();
            let connection_for_connect = connection.clone();
            Button::new(
                "remote-secret-connect",
                if test_only { "测试" } else { "连接" },
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Primary)
            .on_click(move |_, _, cx| {
                let secret = input_for_connect.read(cx).text().to_string();
                let _ = this.update(cx, |this, cx| {
                    if secret.is_empty() {
                        this.set_notice("未输入密码或口令", true, cx);
                        return;
                    }
                    this.overlay = Overlay::None;
                    this.overlay_window = None;
                    let credentials = RemoteCredentials {
                        secret: Some(secret),
                    };
                    if test_only {
                        this.probe_remote_profile(
                            connection_for_connect.clone(),
                            key_path.clone(),
                            credentials,
                            cx,
                        );
                    } else {
                        this.open_remote_window(
                            connection_for_connect.clone(),
                            key_path.clone(),
                            credentials,
                            cx,
                        );
                    }
                });
            })
        };
        let card = div()
            .w(px(440.0))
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
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(format!("{} · {}", connection.name, connection.label())),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child(hint),
            )
            .child(div().w_full().child(PasswordInput::new(&input)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(connect),
            );
        let dismiss = cx.entity();
        let _ = window;
        Backdrop::new("remote-secret-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn open_remote_window(
        &mut self,
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        credentials: RemoteCredentials,
        cx: &mut Context<Self>,
    ) {
        let settings = self.settings.clone();
        let policy = RemotePolicy::from_settings(&self.settings);
        let background = self.background(cx);
        let app = cx.entity();
        cx.defer(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1180.0), px(780.0)),
                    cx,
                ))),
                window_min_size: Some(size(px(900.0), px(600.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(connection.name.clone().into()),
                    appears_transparent: true,
                    traffic_light_position: Some(cx.theme().traffic_light_origin()),
                }),
                window_decorations: Some(WindowDecorations::Client),
                window_background: background,
                ..Default::default()
            };
            match cx.open_window(options, move |window, cx| {
                window.set_app_id(APP_ID);
                cx.new(|cx| {
                    RemoteWindow::new(
                        connection.clone(),
                        key_path.clone(),
                        credentials.clone(),
                        policy,
                        settings.clone(),
                        window,
                        cx,
                    )
                })
            }) {
                Ok(handle) => {
                    let any: AnyWindowHandle = handle.into();
                    let _ = app.update(cx, |this, _| this.remote_windows.push(any));
                    log::info!("远程：已打开工作窗口");
                }
                Err(error) => {
                    log::error!("远程：窗口未能打开：{error:#}");
                    let _ = app.update(cx, |this, cx| {
                        this.set_notice(format!("远程窗口未能打开：{error:#}"), true, cx);
                    });
                }
            }
        });
        cx.notify();
    }

    fn explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(root) = self.workspace.clone() else {
            return self.explorer_empty(cx);
        };
        let colors = cx.theme().colors.clone();
        let control_height = cx.theme().control_height(ControlSize::Lg);
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius_sm = cx.theme().radius(Radius::Sm);
        let _ = self.ensure_git(window, cx);

        let rows = self
            .tree
            .as_mut()
            .map(|tree| tree.rows())
            .unwrap_or_default();
        let git_marks: Vec<Option<GitStatus>> = rows
            .iter()
            .map(|row| {
                self.git
                    .as_ref()
                    .and_then(|git| git.read(cx).mark(&row.path))
            })
            .collect();
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "未打开文件夹".to_string());
        let file_count = self.files.len();
        let this = cx.entity();

        let tabs = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(self.explorer_tab_button(ExplorerTab::Files, IconName::FileText, "文件", cx))
            .child(self.explorer_tab_button(ExplorerTab::Git, IconName::GitBranch, "Git", cx));
        let actions = match self.explorer_tab {
            ExplorerTab::Files => {
                let new_file = {
                    let this = this.clone();
                    let root = self.workspace.clone();
                    IconButton::new("explorer-new", IconName::FilePlus)
                        .size(ControlSize::Sm)
                        .tooltip("新建文件")
                        .on_click(move |_, window, cx| {
                            let root = root.clone();
                            let _ = this.update(cx, |this, cx| match root {
                                Some(root) => this.begin_new_file(root, window, cx),
                                None => this.new_file(window, cx),
                            });
                        })
                };
                let open_folder = {
                    let this = this.clone();
                    IconButton::new("explorer-open", IconName::FolderOpen)
                        .size(ControlSize::Sm)
                        .tooltip("打开文件夹")
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.choose_folder(cx));
                        })
                };
                let new_folder = {
                    let this = this.clone();
                    let root = self.workspace.clone();
                    IconButton::new("explorer-new-folder", IconName::FolderPlus)
                        .size(ControlSize::Sm)
                        .tooltip("新建文件夹")
                        .on_click(move |_, window, cx| {
                            if let Some(root) = root.clone() {
                                let _ = this.update(cx, |this, cx| {
                                    this.begin_new_folder(root, window, cx);
                                });
                            }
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
                                this.refresh_git(cx);
                                cx.notify();
                            });
                        })
                };
                div()
                    .flex()
                    .items_center()
                    .gap_0p5()
                    .child(new_file)
                    .child(new_folder)
                    .child(open_folder)
                    .child(refresh)
            }
            ExplorerTab::Git => {
                let refresh = {
                    let this = this.clone();
                    IconButton::new("explorer-git-refresh", IconName::RefreshCw)
                        .size(ControlSize::Sm)
                        .tooltip("刷新 Git 仓库")
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.refresh_git(cx));
                        })
                };
                div().flex().items_center().gap_0p5().child(refresh)
            }
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(control_height)
            .px_2()
            .child(tabs);

        let workspace_row = {
            let row = div()
                .flex()
                .flex_none()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .text_size(text_xs)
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
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(workspace),
                )
                .child(actions);
            match self.workspace.clone() {
                Some(root) => {
                    let this = this.clone();
                    row.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let root = root.clone();
                        let _ = this.update(cx, |this, cx| {
                            this.open_tree_menu(root, true, event.position, cx);
                        });
                    })
                }
                None => row,
            }
        };

        let active_path = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .and_then(|doc| doc.path.clone());
        let tree_rows: Vec<AnyElement> = rows
            .into_iter()
            .zip(git_marks)
            .map(|(row, status)| {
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
                let mark = status.map(|status| {
                    let (letter, color) = match status {
                        GitStatus::Modified => ("M", colors.warning),
                        GitStatus::Added => ("A", colors.success),
                        GitStatus::Deleted => ("D", colors.danger),
                        GitStatus::Untracked => ("U", colors.fg_subtle),
                        GitStatus::Renamed => ("R", colors.accent),
                        GitStatus::Conflicted => ("!", colors.danger),
                    };
                    (letter, color)
                });
                let this = this.clone();
                let menu_path = path.clone();
                let menu_this = this.clone();
                div()
                    .id(SharedString::from(format!("tree:{}", row.path.display())))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.0))
                    .pl(px(indent))
                    .pr_2()
                    .rounded(radius_sm)
                    .cursor_pointer()
                    .when(is_active, |line| line.bg(colors.hover))
                    .hover(|style| style.bg(colors.hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let path = menu_path.clone();
                        let _ = menu_this.update(cx, |this, cx| {
                            this.open_tree_menu(path, is_dir, event.position, cx);
                        });
                    })
                    .on_click(move |_, window, cx| {
                        let path = path.clone();
                        let _ =
                            this.update(cx, |this, cx| this.tree_click(path, is_dir, window, cx));
                    })
                    .child(chevron)
                    .child(file)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(text_sm)
                            .text_color(if is_dir { colors.fg_muted } else { colors.fg })
                            .child(row.name),
                    )
                    .children(mark.map(|(letter, color)| {
                        div()
                            .flex_none()
                            .text_size(text_xs)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(color)
                            .child(letter)
                    }))
                    .into_any_element()
            })
            .collect();

        let files_body = {
            let this = this.clone();
            div()
                .id("explorer-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_1()
                .py_0p5()
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    let root = root.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.open_tree_menu(root, true, event.position, cx);
                    });
                })
                .children(tree_rows)
                .into_any_element()
        };
        let body = match self.explorer_tab {
            ExplorerTab::Files => files_body,
            ExplorerTab::Git => self.git_explorer(window, cx),
        };
        let footer = (self.explorer_tab == ExplorerTab::Files).then(|| {
            div()
                .flex_none()
                .border_t_1()
                .border_color(colors.border)
                .px_2()
                .py_1()
                .text_size(text_xs)
                .text_color(colors.fg_subtle)
                .child(format!("{file_count} 个文件"))
        });

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .h_full()
            .child(header)
            .child(workspace_row)
            .child(body)
            .children(footer)
            .into_any_element()
    }

    /// Git 页的占位；真正的面板在 git 模块接入后填充。
    fn git_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_sm = cx.theme().text_size(TextSize::Sm);
        if self.workspace.is_none() {
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child("未打开文件夹")
                .into_any_element();
        }
        match self.ensure_git(window, cx) {
            Some(git) => div()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(git.cached(StyleRefinement::default().size_full()))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child("正在读取 Git 仓库…")
                .into_any_element(),
        }
    }

    fn editor_area(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self
            .active_database
            .is_some_and(|ix| ix >= self.database_tabs.len())
        {
            self.active_database = None;
        }
        if self.docs.is_empty() && self.database_tabs.is_empty() {
            return self.welcome(cx);
        }
        if self.active_database.is_none() && self.active.is_none() {
            if self.docs.is_empty() {
                self.active_database = Some(0);
            } else {
                self.active = Some(0);
                self.last_code_active = Some(0);
            }
        }
        let this = cx.entity();
        let mut tabs: Vec<EditorTab> = self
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
        tabs.extend(
            self.database_tabs.iter().map(|tab| {
                EditorTab::new(tab.id.clone(), tab.title.clone()).icon(IconName::Database)
            }),
        );
        let selected = self
            .active_database
            .and_then(|ix| self.database_tabs.get(ix))
            .map(|tab| tab.id.clone())
            .or_else(|| {
                self.active
                    .and_then(|ix| self.docs.get(ix))
                    .map(|doc| doc.id.clone())
            })
            .unwrap_or_default();
        let on_select = {
            let this = this.clone();
            move |id: &SharedString, window: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| {
                    if let Some(ix) = this.database_tabs.iter().position(|tab| tab.id == id) {
                        this.activate_database_tab(ix, cx);
                    } else {
                        this.select_doc(&id, window, cx);
                    }
                });
            }
        };
        let on_close = {
            let this = this.clone();
            move |id: &SharedString, window: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| {
                    if let Some(ix) = this.database_tabs.iter().position(|tab| tab.id == id) {
                        this.close_database_tab(ix, cx);
                    } else {
                        this.close_doc_id(&id, window, cx);
                    }
                });
            }
        };
        let on_pin = {
            let this = this.clone();
            move |id: &SharedString, _: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| {
                    if !this.database_tabs.iter().any(|tab| tab.id == id) {
                        this.unpin_doc(&id, cx);
                    }
                });
            }
        };
        let on_keep = {
            let this = this.clone();
            move |id: &SharedString, _: &mut Window, cx: &mut App| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| {
                    if !this.database_tabs.iter().any(|tab| tab.id == id) {
                        this.promote_doc(&id, cx);
                    }
                });
            }
        };
        let on_reorder = {
            let this = this.clone();
            move |from: usize, to: usize, _: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| {
                    if from < this.docs.len() && to <= this.docs.len() {
                        this.reorder_doc(from, to, cx);
                    }
                });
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
        let database_content = self
            .active_database
            .and_then(|ix| self.database_tabs.get(ix))
            .map(|tab| tab.view.clone().into_any_element());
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
        let content = if let Some(database) = database_content {
            database
        } else {
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .children(editor)
                .children(wheel)
                .children(scrollbar)
                .children(find)
                .into_any_element()
        };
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
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(content),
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
        let open_file = {
            let this = this.clone();
            Button::new("welcome-open-file", "打开文件…")
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_file(cx));
                })
        };
        let open = {
            let this = this.clone();
            Button::new("welcome-open", "打开文件夹…")
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_folder(cx));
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
        let recent = if self.workspace.is_none() {
            self.settings.last_folder.clone().and_then(|folder| {
                let path = PathBuf::from(&folder);
                path.is_dir().then_some((path, folder))
            })
        } else {
            None
        };
        let recent = recent.map(|(path, _label)| {
            let this = this.clone();
            let folder = path.display().to_string();
            Button::new("welcome-recent", "重新打开上次文件夹")
                .variant(ButtonVariant::Link)
                .on_click(move |_, _, cx| {
                    let path = path.clone();
                    let folder = folder.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.switch_workspace_folder(path.clone(), cx);
                        log::info!("工作区：重新打开 {folder}");
                    });
                })
        });
        let hint_keys = match (cfg!(target_os = "macos"), self.workspace.is_some()) {
            (true, true) => "Cmd+P 快速打开  ·  Cmd+N 新建文件  ·  Cmd+Shift+P 命令面板",
            (true, false) => "Cmd+N 新建文件  ·  Cmd+O 打开文件夹  ·  Cmd+Shift+P 命令面板",
            (false, true) => "Ctrl+P 快速打开  ·  Ctrl+N 新建文件  ·  Ctrl+Shift+P 命令面板",
            (false, false) => "Ctrl+N 新建文件  ·  Ctrl+O 打开文件夹  ·  Ctrl+Shift+P 命令面板",
        };
        let background = if self.translucent(cx) {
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
                    .child("PolarisCode"),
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
                    .child(open_file)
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
        let workspace = self.workspace_label();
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

    /// 统计关闭主窗口需要提醒的活动状态。
    fn close_activity(&self, cx: &App) -> AppCloseInfo {
        let settings = self.settings_window.map(|handle| handle.window_id());
        let syntax = self.syntax_window.map(|handle| handle.window_id());
        let main = self.main_window.window_id();
        let remote_windows = cx
            .windows()
            .iter()
            .filter(|handle| {
                let id = handle.window_id();
                id != main && Some(id) != settings && Some(id) != syntax
            })
            .count();
        AppCloseInfo {
            unsaved_text: self.docs.iter().filter(|doc| doc.dirty).count(),
            remote_windows,
            databases: self.database_tabs.len(),
        }
    }

    /// Ctrl+Q、命令面板退出和主窗口关闭共用同一套活动状态检查。
    fn request_app_quit(&mut self, cx: &mut Context<Self>) {
        if self.force_close {
            cx.quit();
            return;
        }
        let activity = self.close_activity(cx);
        if activity.total() == 0 {
            self.force_close = true;
            cx.quit();
            return;
        }
        self.overlay = Overlay::AppClose(activity);
        self.overlay_window = Some(self.main_window);
        self.pending_focus = false;
        let _ = self
            .main_window
            .update(cx, |_, window, _| window.activate_window());
        cx.notify();
    }

    fn app_close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Overlay::AppClose(activity) = &self.overlay else {
            return div().into_any_element();
        };
        let activity = *activity;
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("app-close-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let confirm = {
            let this = this.clone();
            Button::new("app-close-confirm", "关闭应用")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.force_close = true;
                        this.close_all_database_tabs(cx);
                        this.database_secrets.clear();
                        this.overlay = Overlay::None;
                        this.overlay_window = None;
                        window.remove_window();
                        cx.notify();
                    });
                })
        };
        let mut items = Vec::new();
        if activity.unsaved_text > 0 {
            items.push(format!("{} 个未保存的文本文件", activity.unsaved_text));
        }
        if activity.remote_windows > 0 {
            items.push(format!(
                "{} 个已打开的远程连接窗口",
                activity.remote_windows
            ));
        }
        if activity.databases > 0 {
            items.push(format!("{} 个已打开的数据库连接", activity.databases));
        }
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
                    .child("关闭 PolarisCode？"),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .text_color(colors.fg_muted)
                    .child("当前还有以下工作或连接："),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(items.into_iter().map(|item| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(text_sm)
                            .text_color(colors.fg)
                            .child(
                                Icon::new(IconName::CircleAlert)
                                    .size(IconSize::Sm)
                                    .color(colors.warning),
                            )
                            .child(item)
                    })),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("确认会关闭所有子窗口和连接；未保存的修改不会写入磁盘。"),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(cancel)
                    .child(confirm),
            );
        let dismiss = cx.entity();
        let _ = window;
        Backdrop::new("app-close-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    fn overlay_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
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
            OverlayKind::GoToLine
            | OverlayKind::NewFile
            | OverlayKind::NewFolder
            | OverlayKind::Rename => self.prompt_overlay(cx),
            OverlayKind::RemoteForm => self.remote_form_overlay(window, cx),
            OverlayKind::RemoteKeyForm => self.remote_key_form_overlay(window, cx),
            OverlayKind::RemoteKeyDelete => self.remote_key_delete_overlay(cx),
            OverlayKind::RemoteSecret => self.remote_secret_overlay(window, cx),
            OverlayKind::DatabaseForm => self.database_form_overlay(window, cx),
            OverlayKind::DatabaseSecret => self.database_secret_overlay(window, cx),
            OverlayKind::AppClose => self.app_close_overlay(window, cx),
            OverlayKind::TreeMenu => self.tree_menu_overlay(window, cx),
            OverlayKind::DeletePath => self.delete_path_overlay(cx),
            OverlayKind::ExitProject => self.exit_project_overlay(cx),
            OverlayKind::Projects => self.project_menu_overlay(window, cx),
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
                Command::new("file.open_file", "打开文件…").icon(IconName::FileText),
                Command::new("file.open_folder", "打开文件夹…")
                    .icon(IconName::FolderOpen)
                    .keys(key("o")),
                Command::new("file.new", "新建文件")
                    .icon(IconName::FilePlus)
                    .keys(key("n")),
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
            [Command::new("app.quit", "退出 PolarisCode")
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
        self.set_notice("已恢复 Ely 主题", false, cx);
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
        glass::set(cx, &self.settings);
        self.apply_window_backgrounds(None, cx);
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

    /// 用系统文件选择器设置背景图片。
    fn choose_background_image(&mut self, cx: &mut Context<Self>) {
        self.pick_path(
            cx,
            true,
            false,
            "选择背景图片",
            "文件选择器",
            |this, path, cx| {
                if !path.is_file() {
                    this.set_notice(format!("{} 不是图片文件", path.display()), true, cx);
                    return;
                }
                this.set_wallpaper_path(Some(path), cx);
                this.set_notice("已设置背景图片", false, cx);
            },
        );
    }

    /// 用系统文件选择器导入用户语法插件。
    fn choose_syntax_plugin(&mut self, cx: &mut Context<Self>) {
        self.pick_path(
            cx,
            true,
            false,
            "导入语法插件",
            "文件选择器",
            |this, path, cx| this.import_syntax_plugin(&path, cx),
        );
    }

    /// 从路径读取用户插件并安装；失败只更新插件窗口提示，不改设置。
    fn import_syntax_plugin(&mut self, path: &Path, cx: &mut Context<Self>) {
        let result = (|| -> Result<syntax_plugins::SyntaxPluginSpec, String> {
            if !path.is_file() {
                return Err(format!("{} 不是文件", path.display()));
            }
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
            let spec = syntax_plugins::parse_user_plugin(&text)?;
            if syntax_plugins::user_id_exists(&self.settings.syntax_plugins, &spec.id) {
                return Err(format!("用户插件 id `{}` 已存在", spec.id));
            }
            let conflicts =
                syntax_plugins::user_key_conflicts(&spec, &self.settings.syntax_plugins);
            if !conflicts.is_empty() {
                return Err(conflicts.join("；"));
            }
            Ok(spec)
        })();
        match result {
            Ok(spec) => {
                let name = spec.name.clone();
                let id = spec.id.clone();
                self.settings.syntax_plugins.push(spec);
                if let Err(error) = self.apply_syntax_plugins(cx) {
                    self.settings
                        .syntax_plugins
                        .retain(|plugin| plugin.id != id);
                    self.plugin_notice = Some((format!("插件加载失败：{error}").into(), true));
                } else {
                    self.plugin_tab = PluginTab::User;
                    self.plugin_notice = Some((format!("已导入插件：{name}").into(), false));
                    self.persist();
                }
            }
            Err(error) => {
                self.plugin_notice = Some((error.into(), true));
            }
        }
        cx.notify();
    }

    /// 删除一个用户插件并重新安装注册表。
    fn delete_user_plugin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(removed) = self
            .settings
            .syntax_plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .cloned()
        else {
            return;
        };
        self.settings
            .syntax_plugins
            .retain(|plugin| plugin.id != id);
        if let Err(error) = self.apply_syntax_plugins(cx) {
            self.settings.syntax_plugins.push(removed);
            self.plugin_notice = Some((format!("插件卸载失败：{error}").into(), true));
        } else {
            self.plugin_notice = Some((format!("已删除插件：{}", removed.name).into(), false));
            self.persist();
        }
        cx.notify();
    }

    /// 把设置里的用户插件安装成全局注册表，并刷新已打开文档的语言名和高亮。
    fn apply_syntax_plugins(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        syntax_plugins::install(cx, &self.settings.syntax_plugins)?;
        for doc in &mut self.docs {
            let Some(path) = doc.path.as_ref() else {
                continue;
            };
            let text = path.to_string_lossy().to_string();
            let language = syntax_plugins::language_for_path(&text, cx)
                .unwrap_or_else(|| language_label(path).into());
            doc.language = language;
            doc.editor.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
        Ok(())
    }

    /// 设置窗口左侧的栏目列表；选中项使用强调色和可配置的选中文字色。
    fn settings_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let selected = self.settings_page;
        let selected_text = colors.on_accent;
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Md);
        let rows = settings_sections()
            .map(|(page, key, name, icon)| {
                let this = cx.entity();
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
                    .child(Icon::new(icon).size(IconSize::Sm).color(ink))
                    .child(div().text_size(text_sm).child(name))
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
            SettingsPage::System => self.settings_system(cx),
            SettingsPage::Remote => self.settings_remote(cx),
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
        if self.translucent(cx) {
            shell = shell.glass();
        }
        let close = cx.entity();
        shell = shell.on_close(move |window, cx| {
            let _ = close.update(cx, |this, cx| {
                this.close_settings_window(window);
                cx.notify();
            });
        });
        let shell = glass::render_shell(shell, 0.45, window, cx);
        let content = ResizeBorder::new().child(
            FocusScope::new(&self.settings_focus)
                .root()
                .size_full()
                .child(shell),
        );
        let overlays = if self.overlay_window == Some(window.window_handle()) {
            self.overlay_element(window, cx)
        } else {
            None
        };
        div()
            .size_full()
            .when(!self.translucent(cx), |root| root.bg(colors.bg))
            .key_context("Settings")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                let owns_overlay = this.overlay_window == Some(window.window_handle());
                if owns_overlay && !matches!(this.overlay, Overlay::None) {
                    this.dismiss_overlay(cx);
                } else {
                    this.close_settings_window(window);
                }
                cx.stop_propagation();
            }))
            .child(content)
            .children(overlays)
            .into_any_element()
    }

    /// 独立的语法插件窗口：顶部用户/官方 tab，下面是插件卡片。
    fn render_syntax_window(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        window.set_window_title(SYNTAX_TITLE);
        self.apply_glass_tokens(cx);
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let radius = theme.radius(Radius::Lg);
        let this = cx.entity();
        let tabs = {
            let this = this.clone();
            SegmentedControl::new("syntax-plugin-tabs", self.plugin_tab.key())
                .segment("user", "用户插件", None)
                .segment("official", "官方插件", None)
                .size(ControlSize::Sm)
                .on_change(move |key, _, cx| {
                    let tab = if key.as_ref() == "official" {
                        PluginTab::Official
                    } else {
                        PluginTab::User
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.plugin_tab = tab;
                        this.plugin_notice = None;
                        cx.notify();
                    });
                })
        };
        let import = {
            let this = this.clone();
            Button::new("syntax-plugin-import", "导入插件…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_syntax_plugin(cx));
                })
        };
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_3()
            .p_4()
            .border_b_1()
            .border_color(colors.border)
            .child(div().flex().items_center().gap_3().child(tabs).when(
                self.plugin_tab == PluginTab::Official,
                |row| {
                    row.child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child(format!("官方插件 · {}", syntax_plugins::OFFICIAL_AUTHOR)),
                    )
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(self.plugin_tab == PluginTab::User, |row| row.child(import)),
            );
        let notice = self.plugin_notice.as_ref().map(|(text, error)| {
            let ink = if *error {
                colors.danger
            } else {
                colors.success
            };
            div()
                .mx_4()
                .mt_3()
                .rounded(radius)
                .border_1()
                .border_color(ink.opacity(0.45))
                .bg(if *error {
                    colors.danger_subtle
                } else {
                    colors.success_subtle
                })
                .px_3()
                .py_2()
                .text_size(text_sm)
                .text_color(ink)
                .child(text.clone())
        });
        let (specs, official): (&[syntax_plugins::SyntaxPluginSpec], bool) = match self.plugin_tab {
            PluginTab::User => (&self.settings.syntax_plugins, false),
            PluginTab::Official => (syntax_plugins::official_specs(), true),
        };
        let cards: Vec<AnyElement> = specs
            .iter()
            .map(|spec| self.syntax_plugin_card(spec, official, cx))
            .collect();
        let content = if cards.is_empty() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .py_16()
                .text_color(colors.fg_muted)
                .child(Icon::new(IconName::Puzzle).size(IconSize::Lg))
                .child(div().text_size(text_sm).child("还没有用户插件。"))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .children(cards)
                .into_any_element()
        };
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .children(notice)
            .child(
                div()
                    .id("syntax-plugin-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .child(content),
            );
        let column = ShellColumn::new("syntax-plugin-column")
            .title("语法插件")
            .child(page);
        let mut shell = ColumnShell::new("syntax-window").column(column);
        if self.translucent(cx) {
            shell = shell.glass();
        }
        let close = cx.entity();
        shell = shell.on_close(move |window, cx| {
            let _ = close.update(cx, |this, cx| {
                this.close_syntax_window(window);
                cx.notify();
            });
        });
        let shell = glass::render_shell(shell, 0.45, window, cx);
        let content = ResizeBorder::new().child(
            FocusScope::new(&self.syntax_focus)
                .root()
                .size_full()
                .child(shell),
        );
        let overlays = if self.overlay_window == Some(window.window_handle()) {
            self.overlay_element(window, cx)
        } else {
            None
        };
        div()
            .size_full()
            .when(!self.translucent(cx), |root| root.bg(colors.bg))
            .key_context("SyntaxPlugins")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                let owns_overlay = this.overlay_window == Some(window.window_handle());
                if owns_overlay && !matches!(this.overlay, Overlay::None) {
                    this.dismiss_overlay(cx);
                } else {
                    this.close_syntax_window(window);
                }
                cx.stop_propagation();
            }))
            .child(content)
            .children(overlays)
            .into_any_element()
    }

    /// 插件窗口中的一张卡片。
    fn syntax_plugin_card(
        &self,
        spec: &syntax_plugins::SyntaxPluginSpec,
        official: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let radius = theme.radius(Radius::Lg);
        let this = cx.entity();
        let author = format!("作者：{}", spec.author);
        let version = format!("v{}", spec.version);
        let mut details = Vec::new();
        if !spec.extensions.is_empty() {
            details.push(format!("扩展名：{}", spec.extensions.join(", ")));
        }
        if !spec.filenames.is_empty() {
            details.push(format!("文件名：{}", spec.filenames.join(", ")));
        }
        let highlighter = match spec.highlighter {
            syntax_plugins::Highlighter::Generic => "通用高亮",
            syntax_plugins::Highlighter::Json => "JSON 高亮",
            syntax_plugins::Highlighter::None => "不着色",
        };
        details.push(format!(
            "高亮器：{highlighter}；行注释：{}",
            if spec.line_comment.is_empty() {
                "无"
            } else {
                &spec.line_comment
            }
        ));
        let delete = (!official).then(|| {
            let this = this.clone();
            let id = spec.id.clone();
            Button::new(
                SharedString::from(format!("syntax-plugin-delete-{}", spec.id)),
                "删除",
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Danger)
            .on_click(move |_, _, cx| {
                let id = id.clone();
                let _ = this.update(cx, |this, cx| this.delete_user_plugin(&id, cx));
            })
        });
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .rounded(radius)
            .bg(colors.surface)
            .border_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(theme.text_size(TextSize::Base))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(spec.name.clone()),
                            )
                            .child(
                                div()
                                    .rounded_full()
                                    .bg(if official {
                                        colors.accent.opacity(0.16)
                                    } else {
                                        colors.success_subtle
                                    })
                                    .px_2()
                                    .py_0p5()
                                    .text_size(text_xs)
                                    .text_color(if official {
                                        colors.accent
                                    } else {
                                        colors.success
                                    })
                                    .child(if official { "官方" } else { "用户" }),
                            )
                            .child(
                                div()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child(version),
                            ),
                    )
                    .children(delete),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child(author),
            )
            .when(!spec.description.is_empty(), |card| {
                card.child(
                    div()
                        .text_size(text_sm)
                        .text_color(colors.fg_muted)
                        .child(spec.description.clone()),
                )
            })
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(details.join(" · ")),
            )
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
            .description("主题自带明暗模式。")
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
                    .description("跟随系统外观。")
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
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.choose_background_image(cx));
                })
        };
        let clear_background = {
            let this = this.clone();
            Button::new("settings-background-clear", "清除")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_wallpaper_path(None, cx));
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
            .description("窗口整体透出桌面。")
            .row(
                SettingsRow::new("毛玻璃")
                    .description("关闭后窗口恢复不透明。")
                    .control(glass),
            )
            .row(
                SettingsRow::new("背景图片").control(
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
            .row(SettingsRow::new("背景不透明度").control(div().w(px(280.0)).child(opacity)));
        let mut body = div().flex().flex_col().gap_6().child(theme_section);
        if let Some(editor) = self.custom_theme_editor(cx) {
            body = body.child(editor);
        }
        body.child(background_section).into_any_element()
    }

    /// 系统设置：字体、光标、滚动与语言服务。
    fn settings_system(&mut self, cx: &mut Context<Self>) -> AnyElement {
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
        let startup = {
            let this = this.clone();
            Select::new(
                "settings-startup",
                [
                    Choice::new("last_work", "上次工作"),
                    Choice::new("home", "首页"),
                ],
            )
            .label("启动时")
            .selected(self.settings.startup.key())
            .size(ControlSize::Sm)
            .on_change(move |key, _, cx| {
                let mode = if key.as_ref() == "home" {
                    StartupMode::Home
                } else {
                    StartupMode::LastWork
                };
                let _ = this.update(cx, |this, cx| {
                    this.settings.startup = mode;
                    this.persist();
                    cx.notify();
                });
            })
        };
        let startup_section = SettingsSection::new("启动").row(
            SettingsRow::new("启动时")
                .description(match self.settings.startup {
                    StartupMode::LastWork => "恢复上次打开的目录、文件和标签。".to_string(),
                    StartupMode::Home => "显示首页，资源管理器默认折叠。".to_string(),
                })
                .control(div().w(px(240.0)).child(startup)),
        );
        let fonts = SettingsSection::new("字体")
            .row(
                SettingsRow::new("界面字体")
                    .description("界面文字使用的字体。")
                    .control(
                        div()
                            .w(px(360.0))
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_1()
                            .child(div().w_full().min_w_0().overflow_hidden().child(ui_font))
                            .child(reset_ui),
                    ),
            )
            .row(
                SettingsRow::new("代码字体")
                    .description("代码使用的等宽字体。")
                    .control(
                        div()
                            .w(px(360.0))
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap_1()
                            .child(div().w_full().min_w_0().overflow_hidden().child(mono_font))
                            .child(reset_mono),
                    ),
            )
            .row(
                SettingsRow::new("界面字号")
                    .description(format!(
                        "界面基准字号，当前 {} px。",
                        self.settings.ui_font_px as i32
                    ))
                    .control(ui_size),
            )
            .row(
                SettingsRow::new("代码字号")
                    .description(format!(
                        "编辑器正文与行号的字号，当前 {} px。",
                        self.settings.editor_font_px as i32
                    ))
                    .control(editor_size),
            );
        let cursor = SettingsSection::new("光标")
            .row(
                SettingsRow::new("光标滑动")
                    .description("光标平滑移动到新位置，关闭后立即跳转。")
                    .control(glide),
            )
            .row(
                SettingsRow::new("光标拖尾")
                    .description("光标移动后显示短暂尾迹。")
                    .control(trail),
            );
        let scrolling = SettingsSection::new("滚动").row(
            SettingsRow::new("平滑滚动")
                .description("滚轮滚动带缓动效果，关闭后逐格滚动。")
                .control(smooth),
        );
        let language = SettingsSection::new("语言服务")
            .description("为 Rust 提供代码补全与诊断。")
            .row(
                SettingsRow::new("语言服务器")
                    .description(format!("启动命令：{}", self.settings.lsp_command))
                    .control(lsp),
            );
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(startup_section)
            .child(fonts)
            .child(cursor)
            .child(scrolling)
            .child(language)
            .into_any_element()
    }

    /// 远程设置：SSH 保活和断线重连。
    fn settings_remote(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity();
        let keepalive = {
            let this = this.clone();
            Switch::new("settings-remote-keepalive", self.settings.remote_keepalive)
                .name("连接保活")
                .on_change(move |on, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_remote_keepalive(on, cx));
                })
        };
        let attempts_value = self.settings.remote_reconnect_attempts;
        let mut attempt_values = RECONNECT_ATTEMPTS.to_vec();
        if !attempt_values.contains(&attempts_value) {
            attempt_values.push(attempts_value);
            attempt_values.sort_unstable();
        }
        let attempt_choices: Vec<Choice> = attempt_values
            .into_iter()
            .map(|attempt| {
                let label = if attempt == 0 {
                    "不重连".to_string()
                } else if attempt == RECONNECT_UNLIMITED {
                    "无限".to_string()
                } else {
                    format!("{attempt} 次")
                };
                Choice::new(attempt.to_string(), label)
            })
            .collect();
        let attempts = {
            let this = this.clone();
            Select::new("settings-remote-attempts", attempt_choices)
                .label("重试次数")
                .selected(attempts_value.to_string())
                .size(ControlSize::Sm)
                .on_change(move |value, _, cx| {
                    let Ok(attempts) = value.parse::<u32>() else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.set_remote_reconnect_attempts(attempts, cx);
                    });
                })
        };
        let interval_value = self.settings.remote_reconnect_interval_secs;
        let mut interval_values = RECONNECT_INTERVALS.to_vec();
        if !interval_values.contains(&interval_value) {
            interval_values.push(interval_value);
            interval_values.sort_unstable();
        }
        let interval_choices: Vec<Choice> = interval_values
            .into_iter()
            .map(|seconds| Choice::new(seconds.to_string(), format!("{seconds} 秒")))
            .collect();
        let interval = {
            let this = this.clone();
            Select::new("settings-remote-interval", interval_choices)
                .label("重试间隔")
                .selected(interval_value.to_string())
                .size(ControlSize::Sm)
                .disabled(attempts_value == 0)
                .on_change(move |value, _, cx| {
                    let Ok(seconds) = value.parse::<u64>() else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.set_remote_reconnect_interval(seconds, cx);
                    });
                })
        };
        let connection = SettingsSection::new("连接")
            .description("空闲时发送 SSH 心跳，保持远程会话在线。")
            .row(
                SettingsRow::new("连接保活")
                    .description("空闲时保持 SSH 连接。")
                    .control(keepalive),
            );
        let reconnect = SettingsSection::new("自动重连")
            .description("设置对之后打开的远程窗口生效。")
            .row(
                SettingsRow::new("重试次数")
                    .description("0 次为不重连，无限为持续重试。")
                    .control(div().w(px(150.0)).child(attempts)),
            )
            .row(
                SettingsRow::new("重试间隔")
                    .description("每次重连前等待的秒数。")
                    .control(div().w(px(150.0)).child(interval)),
            );
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(connection)
            .child(reconnect)
            .into_any_element()
    }

    fn set_remote_keepalive(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.remote_keepalive = on;
        self.persist();
        cx.notify();
    }

    fn set_remote_reconnect_attempts(&mut self, attempts: u32, cx: &mut Context<Self>) {
        self.settings.remote_reconnect_attempts = attempts;
        self.persist();
        cx.notify();
    }

    fn set_remote_reconnect_interval(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.settings.remote_reconnect_interval_secs = seconds.clamp(1, 300);
        self.persist();
        cx.notify();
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
                    .description("删除后主题恢复为 Ely Dark。")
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
                    .child("用于选中项和强调色元素。"),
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
                        .child(heading("自定义主题".into())),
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
            Overlay::Prompt(prompt) => (prompt.input.clone(), prompt.kind.clone()),
            _ => return div().into_any_element(),
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let (title, hint) = match kind {
            PromptKind::GoToLine => ("跳转到行", "行号或“行:列”，例如 42 或 42:8。"),
            PromptKind::NewFile { .. } => ("新建文件", "文件将创建在所选文件夹内。"),
            PromptKind::NewFolder { .. } => ("新建文件夹", "文件夹将创建在所选文件夹内。"),
            PromptKind::Rename { .. } => ("重命名", "不能包含路径分隔符。"),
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

    /// 资源管理器右键菜单的一行。
    fn tree_menu_entry(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        icon: IconName,
        danger: bool,
        cx: &App,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let ink = if danger {
            colors.danger
        } else {
            colors.fg_muted
        };
        let text = if danger { colors.danger } else { colors.fg };
        let hover = colors.hover;
        div()
            .id(id.into())
            .flex()
            .items_center()
            .gap_2()
            .h(px(30.0))
            .px_2()
            .rounded(theme.radius(Radius::Sm))
            .cursor_pointer()
            .text_size(theme.text_size(TextSize::Sm))
            .text_color(text)
            .hover(move |row| row.bg(hover))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(on_click)
            .child(Icon::new(icon).size(IconSize::Sm).color(ink))
            .child(label)
            .into_any_element()
    }

    fn tree_menu_separator(&self, cx: &App) -> AnyElement {
        div()
            .h(px(1.0))
            .mx_2()
            .my_1()
            .bg(cx.theme().colors.border)
            .into_any_element()
    }

    /// 文件/文件夹右键菜单，位置限制在窗口内。
    fn tree_menu_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (path, is_dir, is_workspace, at) = match &self.overlay {
            Overlay::TreeMenu(menu) => (menu.path.clone(), menu.is_dir, menu.is_workspace, menu.at),
            _ => return div().into_any_element(),
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let width = px(248.0);
        let estimated_height = px(if is_dir { 326.0 } else { 280.0 });
        let viewport = window.viewport_size();
        let pad = px(8.0);
        let x = at.x.min(viewport.width - width - pad).max(pad);
        let y = at.y.min(viewport.height - estimated_height - pad).max(pad);
        let this = cx.entity();
        let parent = if is_dir {
            path.clone()
        } else {
            path.parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| path.clone())
        };
        let relative = self.workspace.as_ref().map_or_else(
            || path.to_string_lossy().to_string(),
            |root| files::relative_path(root, &path),
        );
        let mut items: Vec<AnyElement> = Vec::new();
        if !is_dir {
            let this = cx.entity();
            let open_path = path.clone();
            items.push(self.tree_menu_entry(
                "tree-menu-open",
                "打开",
                IconName::FileText,
                false,
                cx,
                move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.dismiss_overlay(cx);
                        this.open_path(open_path.clone(), window, cx, false, false);
                    });
                },
            ));
            items.push(self.tree_menu_separator(cx));
        } else {
            let this_file = this.clone();
            let new_parent = parent.clone();
            items.push(self.tree_menu_entry(
                "tree-menu-new-file",
                "新建文件…",
                IconName::FilePlus,
                false,
                cx,
                move |_, window, cx| {
                    let _ = this_file.update(cx, |this, cx| {
                        this.begin_new_file(new_parent.clone(), window, cx);
                    });
                },
            ));
            let this_folder = this.clone();
            let new_parent = parent.clone();
            items.push(self.tree_menu_entry(
                "tree-menu-new-folder",
                "新建文件夹…",
                IconName::FolderPlus,
                false,
                cx,
                move |_, window, cx| {
                    let _ = this_folder.update(cx, |this, cx| {
                        this.begin_new_folder(new_parent.clone(), window, cx);
                    });
                },
            ));
            items.push(self.tree_menu_separator(cx));
        }
        if !is_workspace {
            let this = cx.entity();
            let rename_path = path.clone();
            items.push(self.tree_menu_entry(
                "tree-menu-rename",
                "重命名…",
                IconName::Pencil,
                false,
                cx,
                move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.begin_rename(rename_path.clone(), window, cx);
                    });
                },
            ));
            let this = cx.entity();
            let delete_path = path.clone();
            items.push(self.tree_menu_entry(
                "tree-menu-delete",
                "删除（移到回收站）",
                IconName::Trash2,
                true,
                cx,
                move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.overlay = Overlay::DeletePath(DeleteTarget {
                            path: delete_path.clone(),
                            is_dir,
                        });
                        this.overlay_window = Some(this.main_window);
                        cx.notify();
                    });
                },
            ));
            items.push(self.tree_menu_separator(cx));
        }
        let this = cx.entity();
        let copy_path = path.to_string_lossy().to_string();
        items.push(self.tree_menu_entry(
            "tree-menu-copy-path",
            "复制路径",
            IconName::Copy,
            false,
            cx,
            move |_, _, cx| {
                let text = copy_path.clone();
                let _ = this.update(cx, |this, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    this.dismiss_overlay(cx);
                    this.set_notice("已复制路径", false, cx);
                });
            },
        ));
        let this = cx.entity();
        let copy_relative = relative;
        items.push(self.tree_menu_entry(
            "tree-menu-copy-relative",
            "复制相对路径",
            IconName::Copy,
            false,
            cx,
            move |_, _, cx| {
                let text = copy_relative.clone();
                let _ = this.update(cx, |this, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    this.dismiss_overlay(cx);
                    this.set_notice("已复制相对路径", false, cx);
                });
            },
        ));
        let this = cx.entity();
        let reveal_path = path.clone();
        items.push(self.tree_menu_entry(
            "tree-menu-reveal",
            "在文件管理器中显示",
            IconName::FolderOpen,
            false,
            cx,
            move |_, _, cx| {
                let path = reveal_path.clone();
                let _ = this.update(cx, |this, cx| {
                    this.dismiss_overlay(cx);
                    match reveal_in_file_manager(&path) {
                        Ok(()) => {}
                        Err(error) => this.set_notice(error, true, cx),
                    }
                });
            },
        ));
        let card = div()
            .id("tree-menu-card")
            .absolute()
            .left(x)
            .top(y)
            .w(width)
            .flex()
            .flex_col()
            .p_1()
            .rounded(theme.radius(Radius::Lg))
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(theme.elevation(Elevation::Modal))
            .text_color(colors.fg)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(items);
        let close = cx.entity();
        let close_right = close.clone();
        div()
            .id("tree-menu-layer")
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.prevent_default();
                let _ = close.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                window.prevent_default();
                let _ = close_right.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    /// 活动栏顶部的最近项目菜单。
    fn project_menu_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let at = match &self.overlay {
            Overlay::Projects(menu) => menu.at,
            _ => return div().into_any_element(),
        };
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Lg);
        let shadow = cx.theme().elevation(Elevation::Modal);
        let viewport = window.viewport_size();
        let width = px(360.0);
        let max_height = px(480.0);
        let left = px(56.0);
        let top = (at.y - px(18.0))
            .max(px(8.0))
            .min((viewport.height - max_height - px(8.0)).max(px(8.0)));
        let mut projects = self.settings.recent_projects.clone();
        projects.sort_by(|a, b| b.opened_at.cmp(&a.opened_at));
        let current = self.current_project();
        let current_path = current.as_ref().map(|project| project.path.clone());
        let has_history = !projects.is_empty();
        let this = cx.entity();
        let mut rows = Vec::new();
        for project in projects {
            if current_path.as_deref() == Some(project.path.as_str()) {
                continue;
            }
            let path = PathBuf::from(&project.path);
            let is_dir = project.is_dir;
            let available = if is_dir {
                path.is_dir()
            } else {
                path.is_file()
            };
            let name = if is_dir {
                folder_name(&path)
            } else {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| project.path.clone())
            };
            let open_this = this.clone();
            let open_path = path.clone();
            let row_this = this.clone();
            let delete_path = path.clone();
            let open = move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                let open_path = open_path.clone();
                let _ = open_this.update(cx, |this, cx| {
                    this.dismiss_overlay(cx);
                    if is_dir {
                        if open_path.is_dir() {
                            this.switch_workspace_folder(open_path.clone(), cx);
                        } else {
                            this.remove_project_record(&open_path, cx);
                            this.set_notice("目录不存在，已从最近项目移除", true, cx);
                        }
                    } else if open_path.is_file() {
                        this.switch_workspace_file(open_path.clone(), window, cx);
                    } else {
                        this.remove_project_record(&open_path, cx);
                        this.set_notice("文件不存在，已从最近项目移除", true, cx);
                    }
                });
            };
            let delete = IconButton::new(
                SharedString::from(format!("project-delete-{}", project.path)),
                IconName::X,
            )
            .size(ControlSize::Sm)
            .variant(ButtonVariant::Ghost)
            .tooltip("删除记录")
            .on_click(move |_, _, cx| {
                let delete_path = delete_path.clone();
                let _ = row_this.update(cx, |this, cx| {
                    this.remove_project_record(&delete_path, cx);
                });
            });
            let ink = if available {
                colors.fg_muted
            } else {
                colors.fg_disabled
            };
            let main = div()
                .id(SharedString::from(format!("project-open-{}", project.path)))
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(open)
                .child(if is_dir {
                    Icon::new(IconName::FolderOpen)
                        .size(IconSize::Sm)
                        .color(ink)
                } else {
                    Icon::new(IconName::FileText).size(IconSize::Sm).color(ink)
                })
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(text_sm)
                                .text_color(if available {
                                    colors.fg
                                } else {
                                    colors.fg_disabled
                                })
                                .child(name),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(text_xs)
                                .text_color(colors.fg_subtle)
                                .child(format!(
                                    "{} · {}",
                                    project.path,
                                    project_time_label(project.opened_at)
                                )),
                        ),
                );
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .rounded(radius)
                    .px_1()
                    .hover(|row| row.bg(colors.hover))
                    .child(main)
                    .child(delete)
                    .into_any_element(),
            );
        }
        let clear = (!self.settings.recent_projects.is_empty()).then(|| {
            let this = this.clone();
            Button::new("project-clear-all", "清除全部")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.clear_project_records(cx));
                })
        });
        let has_current = current.is_some();
        let current_bar = current.map(|project| {
            let path = PathBuf::from(&project.path);
            let name = if project.is_dir {
                folder_name(&path)
            } else {
                path.file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| project.path.clone())
            };
            let time = project_time_label(project.opened_at);
            let this = this.clone();
            let exit = Button::new("project-exit-current", "退出")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.request_exit_project(cx));
                });
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(colors.border)
                .bg(colors.surface)
                .child(
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child("当前项目"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(if project.is_dir {
                            Icon::new(IconName::FolderOpen)
                                .size(IconSize::Sm)
                                .color(colors.accent)
                        } else {
                            Icon::new(IconName::FileText)
                                .size(IconSize::Sm)
                                .color(colors.accent)
                        })
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(text_sm)
                                        .text_color(colors.fg)
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(text_xs)
                                        .text_color(colors.fg_subtle)
                                        .child(format!("{} · {}", project.path, time)),
                                ),
                        )
                        .child(exit),
                )
        });
        let empty = (!has_history && !has_current).then(|| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .py_10()
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child(Icon::new(IconName::Menu).size(IconSize::Lg))
                .child("还没有打开过的目录或文件")
                .into_any_element()
        });
        let open_file = {
            let this = this.clone();
            Button::new("projects-open-file", "打开文件…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.dismiss_overlay(cx);
                        this.choose_project_file(cx);
                    });
                })
        };
        let open_folder = {
            let this = this.clone();
            Button::new("projects-open-folder", "打开文件夹…")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.dismiss_overlay(cx);
                        this.choose_folder(cx);
                    });
                })
        };
        let card = div()
            .id("projects-menu-card")
            .absolute()
            .left(left)
            .top(top)
            .w(width)
            .max_h(max_height)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(radius)
            .bg(colors.overlay)
            .border_1()
            .border_color(colors.border)
            .shadow(shadow)
            .text_color(colors.fg)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("最近项目"),
                    )
                    .children(clear),
            )
            .children(current_bar)
            .child(
                div()
                    .id("projects-menu-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .children(rows)
                    .children(empty),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(open_file)
                    .child(open_folder),
            );
        let close = cx.entity();
        let close_right = close.clone();
        div()
            .id("projects-menu-layer")
            .absolute()
            .inset_0()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.prevent_default();
                let _ = close.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                window.prevent_default();
                let _ = close_right.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    /// 退出当前项目前的确认，提醒会关闭所有标签页。
    fn exit_project_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = self.current_project() else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_sm = theme.text_size(TextSize::Sm);
        let text_xs = theme.text_size(TextSize::Xs);
        let dirty = self.docs.iter().filter(|doc| doc.dirty).count();
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("exit-project-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let confirm = {
            let this = this.clone();
            Button::new("exit-project-confirm", "退出项目")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.exit_project(cx));
                })
        };
        let card = div()
            .w(px(500.0))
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
                    .child("退出当前项目？"),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .text_color(colors.fg_muted)
                    .child(project.path),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("关闭所有标签页；磁盘文件不受影响，仍可从最近项目打开。"),
            )
            .when(dirty > 0, |card| {
                card.child(
                    div()
                        .rounded(radius)
                        .bg(colors.danger_subtle)
                        .px_3()
                        .py_2()
                        .text_size(text_xs)
                        .text_color(colors.danger)
                        .child(format!("有 {dirty} 个标签页未保存，继续退出会丢失修改。")),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(confirm),
            );
        let dismiss = cx.entity();
        Backdrop::new("exit-project-scrim")
            .on_dismiss(move |_, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
    }

    /// 删除前确认，说明会进入回收站。
    fn delete_path_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let target = match &self.overlay {
            Overlay::DeletePath(target) => target,
            _ => return div().into_any_element(),
        };
        let path = target.path.clone();
        let is_dir = target.is_dir;
        let dirty = self
            .docs
            .iter()
            .filter(|doc| {
                doc.dirty
                    && doc.path.as_deref().is_some_and(|doc_path| {
                        doc_path == path || (is_dir && doc_path.starts_with(&path))
                    })
            })
            .count();
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_sm = theme.text_size(TextSize::Sm);
        let text_xs = theme.text_size(TextSize::Xs);
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("delete-cancel", "取消")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let confirm = {
            let this = this.clone();
            let confirm_path = path.clone();
            Button::new("delete-confirm", "移到回收站")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, _, cx| {
                    let target = DeleteTarget {
                        path: confirm_path.clone(),
                        is_dir,
                    };
                    let _ = this.update(cx, |this, cx| this.delete_path(target, cx));
                })
        };
        let card = div()
            .w(px(500.0))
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
                    .child(if is_dir {
                        "删除文件夹到回收站？"
                    } else {
                        "删除文件到回收站？"
                    }),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .text_color(colors.fg_muted)
                    .child(path.to_string_lossy().to_string()),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(if is_dir {
                        "文件夹及其中内容会移到回收站。"
                    } else {
                        "文件会移到回收站。"
                    }),
            )
            .when(dirty > 0, |card| {
                card.child(
                    div()
                        .rounded(radius)
                        .bg(colors.danger_subtle)
                        .px_3()
                        .py_2()
                        .text_size(text_xs)
                        .text_color(colors.danger)
                        .child(format!("有 {dirty} 个相关文档未保存，继续删除会丢失修改。")),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_1()
                    .child(cancel)
                    .child(confirm),
            );
        let dismiss = cx.entity();
        Backdrop::new("delete-scrim")
            .on_dismiss(move |_, cx| {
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

impl Render for PolarisCodeApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings_window = cx
            .try_global::<SettingsWindowMarker>()
            .is_some_and(|marker| marker.0 == window.window_handle().window_id());
        if settings_window {
            return self.render_settings_window(window, cx);
        }
        let syntax_window = cx
            .try_global::<SyntaxWindowMarker>()
            .is_some_and(|marker| marker.0 == window.window_handle().window_id());
        if syntax_window {
            return self.render_syntax_window(window, cx);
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
        // 关闭主窗口前询问未保存文本、远程窗口和数据库连接。
        let close_app = cx.entity();
        guard_close(window, cx, move |window, cx| {
            let activity = {
                let app = close_app.read(cx);
                if app.force_close {
                    return true;
                }
                app.close_activity(cx)
            };
            if activity.total() == 0 {
                return true;
            }
            close_app.update(cx, |this, cx| {
                this.overlay = Overlay::AppClose(activity);
                this.overlay_window = Some(this.main_window);
                this.pending_focus = false;
                cx.notify();
            });
            let focus = close_app.read(cx).focus.clone();
            window.focus(&focus, cx);
            false
        });
        self.apply_glass_tokens(cx);
        self.apply_caret_visibility(cx);
        let colors = cx.theme().colors.clone();
        let font = cx.theme().font_family.clone();
        let base = cx.theme().text_size(TextSize::Base);
        let translucent = self.translucent(cx);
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
        if let Some(path) = self.pending_open_path.take() {
            if std::mem::take(&mut self.pending_open_new_workspace) {
                self.switch_workspace_file(path, window, cx);
            } else {
                self.open_path(path, window, cx, false, false);
            }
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
        let activity = self.activity_bar(window, cx);
        let sidebar = self.sidebar(window, cx);
        let editor = self.editor_area(cx);
        let sidebar_open = self.settings.sidebar;
        let resizer = sidebar_open.then(|| self.explorer_resizer(cx));
        let workspace = div()
            .id("workspace-body")
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .on_drag_move(cx.listener(
                |this, event: &DragMoveEvent<ExplorerResizeDrag>, _window, cx| {
                    let Some((start_x, start_width)) = this.explorer_drag_start else {
                        return;
                    };
                    let width = start_width + f32::from(event.event.position.x) - start_x;
                    this.set_explorer_width(width, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.finish_explorer_resize(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    this.finish_explorer_resize(cx);
                }),
            )
            .child(activity)
            .child(sidebar)
            .child(editor)
            .children(resizer);
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.title_bar(window, cx))
            .child(workspace)
            .child(self.status_bar(cx));
        let frame = frame.child(content);
        let main_owns_overlay =
            self.overlay_window.is_none() || self.overlay_window == Some(self.main_window);
        let overlays = if main_owns_overlay {
            self.overlay_element(window, cx)
        } else {
            None
        };
        let wallpaper = self.wallpaper();

        div()
            .id("polariscode-root")
            .relative()
            .size_full()
            .key_context(CONTEXT)
            .font_family(font)
            .text_size(base)
            .text_color(colors.fg)
            .on_action(cx.listener(|this, _: &SaveFile, _, cx| this.save_active(cx)))
            .on_action(cx.listener(|this, _: &SaveFileAs, _, cx| this.save_as_active(cx)))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| this.new_file(window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, _, cx| this.choose_folder(cx)))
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

/// 创建带当前时间的最近项目记录；目录和独立文件共用。
fn new_project_record(path: &Path, is_dir: bool) -> RecentProject {
    RecentProject {
        path: path.to_string_lossy().to_string(),
        is_dir,
        opened_at: now_seconds(),
    }
}

/// 当前 Unix 秒，用于最近项目排序和显示。
fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// 最近项目的本地时间文字；旧记录没有时间时显示“较早打开”。
fn project_time_label(seconds: u64) -> String {
    if seconds == 0 {
        return "较早打开".to_string();
    }
    Timestamp::from_second(seconds as i64)
        .ok()
        .map(|timestamp| {
            timestamp
                .to_zoned(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "未知时间".to_string())
}

/// 把 `path` 中来自 `old` 的前缀替换为 `new`。
fn remap_path(path: &Path, old: &Path, new: &Path) -> PathBuf {
    if path.starts_with(old) {
        new.join(path.strip_prefix(old).unwrap_or(Path::new("")))
    } else {
        path.to_path_buf()
    }
}

/// 新建/重命名时的名称校验：只允许一个文件名，不允许路径分隔符。
fn valid_entry_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("名称不能为空".to_string());
    }
    if name == "." || name == ".." {
        return Err("名称不能是 . 或 ..".to_string());
    }
    if name.contains(['/', '\\', '\0', '<', '>', ':', '"', '|', '?', '*']) {
        return Err("名称不能包含路径分隔符或 Windows 保留字符".to_string());
    }
    if name.chars().any(char::is_control) {
        return Err("名称不能包含控制字符".to_string());
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("名称不能以空格或点结尾".to_string());
    }
    if name.encode_utf16().count() > 255 {
        return Err("名称超过 255 个 UTF-16 单元".to_string());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved {
        return Err("名称是 Windows 保留设备名".to_string());
    }
    Ok(name)
}

/// 在系统文件管理器中选中 `path`。
fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        let mut argument = std::ffi::OsString::from("/select,\"");
        argument.push(path.as_os_str());
        argument.push("\"");
        let mut command = std::process::Command::new("explorer.exe");
        command.raw_arg(argument);
        command.creation_flags(0x0800_0000);
        command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法打开文件管理器：{error}"))
    }
    #[cfg(target_os = "macos")]
    {
        let path = path.to_string_lossy().to_string();
        std::process::Command::new("open")
            .args(["-R", path.as_str()])
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法打开 Finder：{error}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let folder = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(folder)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("无法打开文件管理器：{error}"))
    }
}

/// 状态栏为 `path` 显示的语言名称。
fn managed_key_file(key: &RemoteKey) -> Option<PathBuf> {
    if !key.managed {
        return None;
    }
    let directory = settings::keys_dir()?;
    let directory = std::fs::canonicalize(&directory).unwrap_or(directory);
    let path = std::fs::canonicalize(key.path()).ok()?;
    path.starts_with(&directory).then_some(path)
}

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

#[cfg(test)]
fn extension_is(path: &Path, wanted: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(wanted))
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
                        .child(label("PolarisCode", palette.fg, 9.0)),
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
                        .child(nav_item("系统设置", true))
                        .child(nav_item("远程设置", false))
                        .child(nav_item("外观设置", false))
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

    use super::{SettingsPage, caret_point, extension_is, language_label, settings_sections};

    #[test]
    fn system_settings_comes_first_and_appearance_always_lasts() {
        let sections: Vec<_> = settings_sections().collect();
        assert_eq!(
            sections.first().map(|section| section.0),
            Some(SettingsPage::System)
        );
        assert_eq!(
            sections.last().map(|section| section.0),
            Some(SettingsPage::Appearance)
        );
        assert_eq!(SettingsPage::System.title(), "系统设置");
    }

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
