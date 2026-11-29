//! 独立的远程工作窗口：SFTP 文件管理器、远程编辑器与 SSH 终端。

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton},
    data_display::Meter,
    editor::{CodeEditor, EditorEvent, LineNumbers},
    forms::{Choice, Input, Select, TextInput},
    primitives::{Backdrop, Icon, IconName},
    shell::{ColumnShell, ResizeBorder, ShellColumn},
    terminal::{Launch, Terminal},
    theme::{ActiveTheme, ControlSize, Elevation, IconSize, Radius, TextSize},
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, ExternalPaths, Focusable, FontWeight,
    IntoElement, MouseButton, ParentElement, PathBuilder, Pixels, Render, SharedString, Styled,
    Subscription, Window, canvas, div, point, prelude::*, px,
};

use crate::{
    glass,
    monitor::{
        CHART_POINTS, MonitorPhase, MonitorState, format_kib, format_load, format_percent,
        format_rate, format_uptime,
    },
    remote::{
        RemoteConnection, RemoteCredentials, RemoteEntry, RemoteEvent, RemoteSession, breadcrumbs,
        join_path, parent_path, valid_remote_name,
    },
    settings::{CODE_BASE_PX, Settings},
    syntax_plugins,
};

gpui::actions!(remote_window, [SaveRemoteFile]);

/// 远程窗口的状态行。
struct RemoteStatus {
    text: SharedString,
    error: bool,
}

/// 一个打开的远程文件。
struct RemoteDoc {
    path: String,
    title: SharedString,
    syntax_path: Rc<RefCell<String>>,
    editor: Entity<CodeEditor>,
    saved: String,
    /// 已发出但尚未确认保存的文本快照；用于避免保存期间继续输入被误标为已保存。
    pending_save: Option<String>,
    dirty: bool,
    _changed: Subscription,
}

/// 远端文件列表的浮层。
enum RemoteOverlay {
    None,
    Menu {
        path: String,
        is_dir: bool,
        is_symlink: bool,
        at: gpui::Point<Pixels>,
    },
    Rename {
        path: String,
        is_dir: bool,
        input: Entity<TextInput>,
    },
    NewFolder {
        input: Entity<TextInput>,
    },
    Delete {
        path: String,
        is_dir: bool,
        is_symlink: bool,
    },
    CloseDoc {
        ix: usize,
    },
    StopMonitor,
}

/// 远程窗口底部 dock 的标签。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DockTab {
    #[default]
    Terminal,
    Performance,
}

/// 性能面板右侧进程表的排序方式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ProcessTab {
    #[default]
    Memory,
    Cpu,
    Command,
}

/// 一个独立的远程工作窗口。
pub struct RemoteWindow {
    connection: RemoteConnection,
    settings: Settings,
    local_dir: PathBuf,
    session: Option<RemoteSession>,
    terminal: Option<Entity<Terminal>>,
    terminal_error: Option<SharedString>,
    cwd: String,
    entries: Vec<RemoteEntry>,
    sftp_connected: bool,
    status: RemoteStatus,
    docs: Vec<RemoteDoc>,
    active: Option<usize>,
    pending_doc: Option<(String, String)>,
    overlay: RemoteOverlay,
    focus_terminal: bool,
    dock_tab: DockTab,
    monitor: MonitorState,
    monitor_loop_started: bool,
    monitor_process_tab: ProcessTab,
}

impl RemoteWindow {
    /// 创建远程窗口并启动本地 ssh 终端和后台 SFTP 通道。
    pub fn new(
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        credentials: RemoteCredentials,
        policy: crate::remote_policy::RemotePolicy,
        settings: Settings,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let local_dir = settings
            .last_folder
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let terminal_error: Rc<RefCell<Option<SharedString>>> = Rc::new(RefCell::new(None));
        let error_slot = terminal_error.clone();
        let launch = ssh_launch(&connection, key_path.as_deref(), policy.keepalive);
        let terminal = cx.new(move |cx| match Terminal::spawn(launch, cx) {
            Ok(terminal) => terminal,
            Err(error) => {
                let text = format!("无法启动 ssh：{error}");
                *error_slot.borrow_mut() = Some(text.clone().into());
                Terminal::replay(text.as_bytes(), 80, 24, cx)
            }
        });
        let terminal_error = terminal_error.borrow_mut().take();
        let (session, events) =
            match RemoteSession::spawn(connection.clone(), key_path, credentials, policy) {
                Ok(value) => (Some(value.0), Some(value.1)),
                Err(error) => {
                    log::error!("远程：后台通道启动失败：{error}");
                    (None, None)
                }
            };
        let status = match (&session, &terminal_error) {
            (None, Some(error)) => RemoteStatus {
                text: error.clone(),
                error: true,
            },
            (None, None) => RemoteStatus {
                text: "无法建立 SFTP 连接".into(),
                error: true,
            },
            (Some(_), _) => RemoteStatus {
                text: "正在连接…".into(),
                error: false,
            },
        };
        let this = Self {
            connection,
            settings,
            local_dir,
            session,
            terminal: Some(terminal),
            terminal_error,
            cwd: ".".to_string(),
            entries: Vec::new(),
            sftp_connected: false,
            status,
            docs: Vec::new(),
            active: None,
            pending_doc: None,
            overlay: RemoteOverlay::None,
            focus_terminal: true,
            dock_tab: DockTab::Terminal,
            monitor: MonitorState::new(),
            monitor_loop_started: false,
            monitor_process_tab: ProcessTab::Memory,
        };
        if let Some(events) = events {
            cx.spawn(async move |weak, cx| {
                let events = events;
                while let Some(event) = events.recv().await {
                    if weak
                        .update(cx, |this, cx| this.handle_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        this
    }

    fn handle_event(&mut self, event: RemoteEvent, cx: &mut Context<Self>) {
        match event {
            RemoteEvent::Connecting => {
                self.status = RemoteStatus {
                    text: "正在连接…".into(),
                    error: false,
                };
            }
            RemoteEvent::Connected { path, entries } => {
                self.cwd = path;
                self.entries = entries;
                self.sftp_connected = true;
                self.monitor.on_connected(Instant::now());
                self.status = RemoteStatus {
                    text: "已连接".into(),
                    error: false,
                };
            }
            RemoteEvent::Disconnected { message } => {
                self.sftp_connected = false;
                self.status = RemoteStatus {
                    text: message.into(),
                    error: true,
                };
                self.monitor.on_disconnected(Instant::now());
            }
            RemoteEvent::Reconnecting {
                attempt,
                max,
                interval_secs,
                message,
            } => {
                self.sftp_connected = false;
                let max = max
                    .map(|max| max.to_string())
                    .unwrap_or_else(|| "∞".to_string());
                self.status = RemoteStatus {
                    text: format!("重连中 {attempt}/{max} · {interval_secs} 秒后重试（{message}）")
                        .into(),
                    error: false,
                };
            }
            RemoteEvent::ReconnectFailed { message } => {
                self.sftp_connected = false;
                self.status = RemoteStatus {
                    text: message.into(),
                    error: true,
                };
                self.monitor.on_disconnected(Instant::now());
            }
            RemoteEvent::Listed { path, entries } => {
                self.cwd = path;
                self.entries = entries;
                self.sftp_connected = true;
                self.status = RemoteStatus {
                    text: "已连接".into(),
                    error: false,
                };
            }
            RemoteEvent::TextFile { path, text } => {
                self.pending_doc = Some((path, text));
                self.status = RemoteStatus {
                    text: "正在打开远程文件…".into(),
                    error: false,
                };
            }
            RemoteEvent::Saved { path } => {
                if let Some(ix) = self.docs.iter().position(|doc| doc.path == path) {
                    let current = self.docs[ix].editor.read(cx).text().to_string();
                    // 只把这次实际写入的快照标为已保存；保存期间继续输入仍保持脏状态。
                    if let Some(snapshot) = self.docs[ix].pending_save.take() {
                        self.docs[ix].saved = snapshot;
                        self.docs[ix].dirty = current != self.docs[ix].saved;
                    }
                }
                self.status = RemoteStatus {
                    text: "已保存".into(),
                    error: false,
                };
            }
            RemoteEvent::CreatedDir { path } => {
                self.status = RemoteStatus {
                    text: format!("已创建 {path}").into(),
                    error: false,
                };
                self.refresh(cx);
            }
            RemoteEvent::Renamed { from, to } => {
                for doc in &mut self.docs {
                    if doc.path == from {
                        doc.path = to.clone();
                    } else if let Some(rest) = doc.path.strip_prefix(&(from.clone() + "/")) {
                        doc.path = format!("{to}/{rest}");
                    }
                    *doc.syntax_path.borrow_mut() = doc.path.clone();
                    doc.title = remote_name(&doc.path).into();
                }
                self.refresh(cx);
            }
            RemoteEvent::Removed { path } => {
                let prefix = format!("{path}/");
                self.docs
                    .retain(|doc| doc.path != path && !doc.path.starts_with(&prefix));
                self.active = if self.docs.is_empty() {
                    None
                } else {
                    self.active.map(|ix| ix.min(self.docs.len() - 1))
                };
                self.status = RemoteStatus {
                    text: format!("已删除 {path}").into(),
                    error: false,
                };
                self.refresh(cx);
            }
            RemoteEvent::Uploaded { local, remote } => {
                self.status = RemoteStatus {
                    text: format!("已上传 {} → {remote}", local.display()).into(),
                    error: false,
                };
                // 静默刷新当前目录，不覆盖刚显示的上传结果。
                if let Some(session) = &self.session {
                    session.list(self.cwd.clone());
                }
            }
            RemoteEvent::Downloaded { remote, local } => {
                self.status = RemoteStatus {
                    text: format!("已下载 {remote} → {}", local.display()).into(),
                    error: false,
                };
            }
            RemoteEvent::Error { context, message } => {
                if context == "连接" {
                    self.sftp_connected = false;
                    self.monitor.on_disconnected(Instant::now());
                }
                self.status = RemoteStatus {
                    text: format!("{context}：{message}").into(),
                    error: true,
                };
            }
            RemoteEvent::MonitorStarted { seq } => {
                self.monitor.on_started(seq, Instant::now());
            }
            RemoteEvent::Monitor { seq, result } => match result {
                Ok(sample) => self.monitor.on_sample(seq, sample, Instant::now()),
                Err(error) => self.monitor.on_error(seq, error, Instant::now()),
            },
        }
        cx.notify();
    }

    fn flush_pending_doc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, text)) = self.pending_doc.take() else {
            return;
        };
        if let Some(ix) = self.docs.iter().position(|doc| doc.path == path) {
            self.active = Some(ix);
            return;
        }
        let language =
            syntax_plugins::language_for_path(&path, cx).unwrap_or_else(|| "Plain Text".into());
        let syntax_path = Rc::new(RefCell::new(path.clone()));
        let highlighter_path = syntax_path.clone();
        let scale = (self.settings.editor_font_px
            / (CODE_BASE_PX * cx.theme().font_scale.max(0.1)))
        .clamp(0.4, 3.0);
        let initial = text.clone();
        let language_for_editor = language.clone();
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(initial, window, cx)
                .language(language_for_editor)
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
        let changed = cx.subscribe(&editor, |this, editor, event: &EditorEvent, cx| {
            if *event != EditorEvent::Changed {
                return;
            }
            let id = editor.entity_id();
            if let Some(ix) = this
                .docs
                .iter()
                .position(|doc| doc.editor.entity_id() == id)
            {
                let text = editor.read(cx).text().to_string();
                this.docs[ix].dirty = text != this.docs[ix].saved;
                cx.notify();
            }
        });
        let focus = editor.read(cx).focus_handle(cx);
        self.docs.push(RemoteDoc {
            path: path.clone(),
            title: remote_name(&path).into(),
            syntax_path,
            editor,
            saved: text,
            pending_save: None,
            dirty: false,
            _changed: changed,
        });
        self.active = Some(self.docs.len() - 1);
        window.focus(&focus, cx);
        self.status = RemoteStatus {
            text: format!("已打开 {}", remote_name(&path)).into(),
            error: false,
        };
    }

    /// 返回仍可用的后台通道；断开时在状态栏说明，而不是静默失败。
    fn live_session(&mut self, cx: &mut Context<Self>) -> Option<RemoteSession> {
        if !self.sftp_connected {
            let retrying = self.session.as_ref().is_some_and(RemoteSession::is_alive);
            self.set_status(
                if retrying {
                    "连接不可用，正在重连"
                } else {
                    "SFTP 连接已断开"
                },
                true,
                cx,
            );
            return None;
        }
        match &self.session {
            Some(session) if session.is_alive() => Some(session.clone()),
            Some(_) => {
                self.set_status("SFTP 连接已断开", true, cx);
                None
            }
            None => {
                self.set_status("SFTP 未连接", true, cx);
                None
            }
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.live_session(cx) else {
            return;
        };
        session.list(self.cwd.clone());
        self.set_status("正在刷新…", false, cx);
    }

    fn navigate(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(session) = self.live_session(cx) else {
            return;
        };
        session.list(path);
        self.set_status("正在读取目录…", false, cx);
    }

    fn open_file(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(ix) = self.docs.iter().position(|doc| doc.path == path) {
            self.active = Some(ix);
            cx.notify();
            return;
        }
        let Some(session) = self.live_session(cx) else {
            return;
        };
        session.read_file(path);
        self.set_status("正在读取远程文件…", false, cx);
    }

    fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(ix) = self.active else {
            self.set_status("没有打开的远程文件", true, cx);
            return;
        };
        let Some(session) = self.live_session(cx) else {
            return;
        };
        let text = self.docs[ix].editor.read(cx).text().to_string();
        self.docs[ix].pending_save = Some(text.clone());
        session.write_file(self.docs[ix].path.clone(), text);
        self.set_status("正在保存…", false, cx);
    }

    fn set_status(&mut self, text: impl Into<SharedString>, error: bool, cx: &mut Context<Self>) {
        self.status = RemoteStatus {
            text: text.into(),
            error,
        };
        cx.notify();
    }

    fn ensure_monitor_loop(&mut self, cx: &mut Context<Self>) {
        if self.monitor_loop_started {
            return;
        }
        self.monitor_loop_started = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |this, cx| this.poll_monitor(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// 每秒检查监控是否到点；请求在途时不会重复发送。
    fn poll_monitor(&mut self, cx: &mut Context<Self>) {
        if !self.monitor.enabled() {
            return;
        }
        let now = Instant::now();
        if !self.sftp_connected {
            if self
                .session
                .as_ref()
                .is_none_or(|session| !session.is_alive())
            {
                self.monitor.on_disconnected(now);
                cx.notify();
            }
            return;
        }
        if self
            .session
            .as_ref()
            .is_none_or(|session| !session.is_alive())
        {
            self.monitor.on_disconnected(now);
            cx.notify();
            return;
        }
        if let Some(seq) = self.monitor.tick(now)
            && let Some(session) = &self.session
        {
            session.monitor(seq);
        }
        cx.notify();
    }

    fn open_performance_tab(&mut self, cx: &mut Context<Self>) {
        self.dock_tab = DockTab::Performance;
        if !self.monitor.ever_started() {
            self.monitor.start(Instant::now());
        }
        self.ensure_monitor_loop(cx);
        cx.notify();
    }

    fn start_monitor(&mut self, cx: &mut Context<Self>) {
        self.monitor.start(Instant::now());
        self.ensure_monitor_loop(cx);
        cx.notify();
    }

    fn retry_monitor(&mut self, cx: &mut Context<Self>) {
        self.monitor.retry(Instant::now());
        self.ensure_monitor_loop(cx);
        cx.notify();
    }

    fn request_stop_monitor(&mut self, cx: &mut Context<Self>) {
        if self.monitor.enabled() {
            self.overlay = RemoteOverlay::StopMonitor;
            cx.notify();
        }
    }

    fn close_doc(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= self.docs.len() {
            return;
        }
        self.docs.remove(ix);
        self.active = if self.docs.is_empty() {
            None
        } else {
            Some(ix.min(self.docs.len() - 1))
        };
        cx.notify();
    }

    fn request_close_doc(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.docs.get(ix).is_some_and(|doc| doc.dirty) {
            self.overlay = RemoteOverlay::CloseDoc { ix };
            cx.notify();
        } else {
            self.close_doc(ix, cx);
        }
    }
    fn sftp_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        // 与主窗口资源管理器一致：玻璃模式下用 glass，普通模式下用 bg。
        let background = if glass::translucent(cx) {
            colors.glass
        } else {
            colors.bg
        };
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Sm);
        let cwd = self.cwd.clone();
        let this = cx.entity();
        let up = {
            let this = this.clone();
            let cwd = cwd.clone();
            IconButton::new("remote-up", IconName::ArrowUp)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("上级目录")
                .on_click(move |_, _, cx| {
                    let parent = parent_path(&cwd);
                    let _ = this.update(cx, |this, cx| this.navigate(parent, cx));
                })
        };
        let refresh = {
            let this = this.clone();
            IconButton::new("remote-refresh", IconName::RefreshCw)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("刷新")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.refresh(cx));
                })
        };
        let upload = {
            let this = this.clone();
            IconButton::new("remote-upload", IconName::Upload)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("上传文件")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.upload_file(cx));
                })
        };
        let new_folder = {
            let this = this.clone();
            IconButton::new("remote-new-folder", IconName::FolderPlus)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("新建远端文件夹")
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_new_folder(window, cx));
                })
        };
        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_0p5()
            .px_1()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .child(up)
            .child(refresh)
            .child(upload)
            .child(new_folder)
            .child({
                let this = this.clone();
                let crumbs = breadcrumbs(&cwd);
                let mut items = Vec::new();
                for (index, (label, path)) in crumbs.into_iter().enumerate() {
                    let this = this.clone();
                    items.push(
                        div()
                            .id(SharedString::from(format!("remote-crumb-{index}-{path}")))
                            .flex_none()
                            .px_1()
                            .rounded(radius)
                            .cursor_pointer()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .hover(move |style| style.bg(colors.hover))
                            .on_click(move |_, _, cx| {
                                let path = path.clone();
                                let _ = this.update(cx, |this, cx| this.navigate(path, cx));
                            })
                            .child(if label == "/" {
                                "根".to_string()
                            } else {
                                label
                            }),
                    );
                }
                div()
                    .id("remote-breadcrumbs")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .ml_1()
                    .items_center()
                    .overflow_x_scroll()
                    .children(items)
            });
        let mut rows = Vec::new();
        let this = cx.entity();
        for entry in &self.entries {
            let name = entry.name.clone();
            let path = entry.path.clone();
            let is_dir = entry.is_dir;
            let is_symlink = entry.is_symlink;
            let open_this = this.clone();
            let menu_this = this.clone();
            let menu_path = path.clone();
            rows.push(
                div()
                    .id(SharedString::from(format!("remote-file-{path}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(26.0))
                    .px_1()
                    .rounded(radius)
                    .cursor_pointer()
                    .hover(move |style| style.bg(colors.hover))
                    .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                        let _ = menu_this.update(cx, |this, cx| {
                            this.open_remote_menu(
                                menu_path.clone(),
                                is_dir,
                                is_symlink,
                                event.position,
                                cx,
                            );
                        });
                    })
                    .on_click(move |_, _, cx| {
                        let path = path.clone();
                        let _ = open_this.update(cx, |this, cx| {
                            if is_dir {
                                this.navigate(path, cx);
                            } else {
                                this.open_file(path, cx);
                            }
                        });
                    })
                    .child(
                        Icon::new(if is_dir {
                            IconName::Folder
                        } else {
                            IconName::FileText
                        })
                        .size(IconSize::Sm)
                        .color(if is_dir {
                            colors.accent
                        } else {
                            colors.fg_muted
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(text_sm)
                            .text_color(if is_dir { colors.fg } else { colors.fg_muted })
                            .child(name),
                    )
                    .child(if entry.is_dir {
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("目录")
                            .into_any_element()
                    } else {
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child(format_size(entry.size))
                            .into_any_element()
                    }),
            );
        }
        let empty = if self.entries.is_empty() {
            Some(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_4()
                    .text_size(text_sm)
                    .text_color(colors.fg_subtle)
                    .child(if self.sftp_connected {
                        "目录为空"
                    } else {
                        "SFTP 未连接"
                    }),
            )
        } else {
            None
        };
        let status = div()
            .flex_none()
            .px_2()
            .py_1()
            .text_size(text_xs)
            .text_color(if self.status.error {
                colors.danger
            } else {
                colors.fg_subtle
            })
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(self.status.text.clone());
        let _ = window;
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(background)
            .child(toolbar)
            .child({
                let drop_this = cx.entity();
                let drop_session = self.session.clone();
                let drop_cwd = cwd.clone();
                div()
                    .id("remote-files-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_1()
                    .on_drop(move |paths: &ExternalPaths, _, cx| {
                        if let Some(session) = &drop_session {
                            for path in &paths.0 {
                                let name = path
                                    .file_name()
                                    .map(|name| name.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "upload.bin".to_string());
                                session.upload(path.clone(), join_path(&drop_cwd, &name));
                            }
                            let _ = drop_this.update(cx, |this, cx| {
                                this.set_status("正在上传拖入的文件…", false, cx);
                            });
                        }
                    })
                    .children(rows)
                    .children(empty)
            })
            .child(status)
            .into_any_element()
    }

    fn monitor_controls(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let this = cx.entity();
        let phase = self.monitor.phase();
        let enabled = self.monitor.enabled();
        let can_retry =
            matches!(phase, MonitorPhase::Retrying | MonitorPhase::Failed) && self.sftp_connected;
        let interval = self.monitor.interval_secs().to_string();
        let choices = crate::monitor::MONITOR_INTERVALS
            .iter()
            .map(|secs| {
                let label = match secs {
                    1 => "1 秒（实时）",
                    5 => "5 秒",
                    15 => "15 秒（低频）",
                    30 => "30 秒",
                    60 => "60 秒",
                    _ => "5 秒",
                };
                Choice::new(secs.to_string(), label)
            })
            .collect::<Vec<_>>();
        let interval_select = {
            let this = this.clone();
            Select::new("remote-monitor-interval", choices)
                .label("采样间隔")
                .selected(interval)
                .size(ControlSize::Sm)
                .on_change(move |value, _, cx| {
                    let Ok(secs) = value.parse::<u64>() else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        this.monitor.set_interval(secs, Instant::now());
                        cx.notify();
                    });
                })
        };
        let phase_color = match phase {
            MonitorPhase::Healthy => colors.success,
            MonitorPhase::Starting | MonitorPhase::Retrying => colors.warning,
            MonitorPhase::Stopped | MonitorPhase::NotStarted => colors.fg_subtle,
            MonitorPhase::Failed | MonitorPhase::Disconnected => colors.danger,
            MonitorPhase::Unsupported => colors.warning,
        };
        let retry = can_retry.then(|| {
            let this = this.clone();
            IconButton::new("remote-monitor-retry", IconName::RefreshCw)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("重试")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.retry_monitor(cx));
                })
                .into_any_element()
        });
        let power = {
            let this = this.clone();
            IconButton::new("remote-monitor-power", IconName::Power)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip(if enabled {
                    "停止监控"
                } else {
                    "启动监控"
                })
                .disabled(!self.sftp_connected && !enabled)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.monitor.enabled() {
                            this.request_stop_monitor(cx);
                        } else {
                            this.start_monitor(cx);
                        }
                    });
                })
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().size(px(6.0)).rounded_full().bg(phase_color))
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(phase.short_label()),
            )
            .child(div().w(px(96.0)).child(interval_select))
            .children(retry)
            .child(power)
            .into_any_element()
    }

    fn performance_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let mono = theme.mono_family.clone();
        let now = Instant::now();
        let phase = self.monitor.phase();
        let partial = self.monitor.view().is_some_and(|view| view.partial);
        let stale = self.monitor.is_stale(now);
        let seconds_ago = self.monitor.seconds_since_sample(now);
        let last_error = self.monitor.last_error().map(str::to_string);
        let failures = self.monitor.failures();
        let max_attempts = self.monitor.max_attempts();
        let view = self.monitor.view().cloned();
        let history: Vec<(f64, f64, bool)> = self
            .monitor
            .history()
            .iter()
            .rev()
            .take(CHART_POINTS)
            .rev()
            .map(|point| (point.rx_bps, point.tx_bps, point.break_before))
            .collect();
        let this = cx.entity();
        let process_tab = self.monitor_process_tab;

        let phase_overlay = (phase != MonitorPhase::Healthy).then(|| {
            let retry_this = this.clone();
            let retry = matches!(phase, MonitorPhase::Retrying | MonitorPhase::Failed).then(|| {
                Button::new("remote-monitor-overlay-retry", "重试")
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .on_click(move |_, _, cx| {
                        let _ = retry_this.update(cx, |this, cx| this.retry_monitor(cx));
                    })
                    .into_any_element()
            });
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .p_4()
                .bg(colors.overlay.opacity(0.94))
                .child(
                    div()
                        .text_size(text_sm)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child(phase.label()),
                )
                .child(
                    div()
                        .max_w(px(520.0))
                        .text_size(text_xs)
                        .text_color(if phase == MonitorPhase::Unsupported {
                            colors.fg_subtle
                        } else if last_error.is_some() {
                            colors.danger
                        } else {
                            colors.fg_subtle
                        })
                        .child(if phase == MonitorPhase::Retrying {
                            format!(
                                "已连续失败 {}/{} 次，等待下一次重试。",
                                failures.min(max_attempts),
                                max_attempts
                            )
                        } else if phase == MonitorPhase::Unsupported {
                            last_error
                                .clone()
                                .unwrap_or_else(|| phase.description().to_string())
                        } else {
                            phase.description().to_string()
                        }),
                )
                .children(
                    matches!(
                        phase,
                        MonitorPhase::Retrying | MonitorPhase::Failed | MonitorPhase::Disconnected
                    )
                    .then_some(last_error.clone())
                    .flatten()
                    .map(|error| {
                        div()
                            .max_w(px(420.0))
                            .text_size(text_xs)
                            .text_color(colors.danger)
                            .child(error)
                    }),
                )
                .children(retry)
                .into_any_element()
        });

        let left = if let Some(view) = &view {
            let cpu_share = view.cpu_percent.unwrap_or(0.0) / 100.0;
            let cpu_detail = match view.cpu_percent {
                Some(_) => format!(
                    "{} · {} 核",
                    format_percent(view.cpu_percent),
                    view.cpu_count
                ),
                None if view.partial => format!("不支持 · {} 核", view.cpu_count),
                None => format!("采样中… · {} 核", view.cpu_count),
            };
            let memory_share = view
                .memory
                .as_ref()
                .map(|memory| {
                    if memory.total_kib == 0 {
                        0.0
                    } else {
                        (memory.used_kib as f64 / memory.total_kib as f64) as f32
                    }
                })
                .unwrap_or(0.0);
            let memory_detail = view
                .memory
                .as_ref()
                .map(|memory| {
                    format!(
                        "{} / {}",
                        format_kib(memory.used_kib),
                        format_kib(memory.total_kib)
                    )
                })
                .unwrap_or_else(|| {
                    if view.partial {
                        "不支持".to_string()
                    } else {
                        "—".to_string()
                    }
                });
            let swap_share = view.swap.as_ref().map(|swap| swap.share()).unwrap_or(0.0);
            let swap_detail = view
                .swap
                .as_ref()
                .map(|swap| {
                    format!(
                        "{} / {}",
                        format_kib(swap.used_kib),
                        format_kib(swap.total_kib)
                    )
                })
                .unwrap_or_else(|| "无交换分区".to_string());
            let disk_share = view.disk.as_ref().map(|disk| disk.share()).unwrap_or(0.0);
            let disk_detail = view
                .disk
                .as_ref()
                .map(|disk| {
                    format!(
                        "{} / {} · {}",
                        format_kib(disk.used_kib),
                        format_kib(disk.total_kib),
                        view.disk_mount
                    )
                })
                .unwrap_or_else(|| {
                    if view.partial {
                        "不支持".to_string()
                    } else {
                        "—".to_string()
                    }
                });
            let load = view
                .load
                .map(format_load)
                .unwrap_or_else(|| "—".to_string());
            let uptime = view
                .uptime_secs
                .map(format_uptime)
                .unwrap_or_else(|| "—".to_string());
            let memory_legend = view.memory.as_ref().map(|memory| {
                format!(
                    "应用 {} · 缓存 {} · 内核 {}",
                    format_kib(memory.app_kib),
                    format_kib(memory.cache_kib),
                    format_kib(memory.kernel_kib)
                )
            });
            div()
                .id("remote-monitor-left")
                .w(px(200.0))
                .h_full()
                .min_h_0()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .overflow_y_scroll()
                .child(
                    Meter::new("remote-monitor-cpu", "CPU", cpu_share)
                        .detail(cpu_detail)
                        .thresholds(0.6, 0.85),
                )
                .child(
                    Meter::new("remote-monitor-memory", "内存", memory_share)
                        .detail(memory_detail)
                        .thresholds(0.6, 0.85),
                )
                .children(memory_legend.map(|legend| {
                    div()
                        .text_size(px(9.0))
                        .text_color(colors.fg_subtle)
                        .child(legend)
                }))
                .child(
                    Meter::new("remote-monitor-swap", "交换", swap_share)
                        .detail(swap_detail)
                        .thresholds(0.6, 0.85),
                )
                .child(
                    Meter::new("remote-monitor-disk", "磁盘", disk_share)
                        .detail(disk_detail)
                        .thresholds(0.75, 0.9),
                )
                .child(
                    div()
                        .text_size(px(9.0))
                        .text_color(colors.fg_subtle)
                        .child(format!("运行 {uptime} · 负载 {load}")),
                )
                .into_any_element()
        } else {
            div()
                .w(px(200.0))
                .h_full()
                .min_h_0()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .child(Meter::new("remote-monitor-cpu-empty", "CPU", 0.0).detail("—"))
                .child(Meter::new("remote-monitor-memory-empty", "内存", 0.0).detail("—"))
                .child(Meter::new("remote-monitor-swap-empty", "交换", 0.0).detail("—"))
                .child(Meter::new("remote-monitor-disk-empty", "磁盘", 0.0).detail("—"))
                .into_any_element()
        };

        let history_for_chart = history.clone();
        let rx_color = colors.accent;
        let tx_color = colors.danger;
        let grid_color = colors.border.opacity(0.45);
        let chart_max = history
            .iter()
            .flat_map(|point| [point.0, point.1])
            .fold(0.0_f64, f64::max)
            .max(1.0);
        let chart = div()
            .relative()
            .h(px(66.0))
            .w_full()
            .rounded(theme.radius(Radius::Sm))
            .border_1()
            .border_color(colors.border.opacity(0.6))
            .bg(colors.surface)
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let mut grid = PathBuilder::stroke(px(1.0));
                        for share in [0.25_f32, 0.5, 0.75] {
                            let y = bounds.top() + bounds.size.height * share;
                            grid.move_to(point(bounds.left(), y));
                            grid.line_to(point(bounds.right(), y));
                        }
                        if let Ok(path) = grid.build() {
                            window.paint_path(path, grid_color);
                        }
                        let count = history_for_chart.len();
                        if count < 2 {
                            return;
                        }
                        let y = |value: f64| {
                            bounds.top()
                                + bounds.size.height
                                    * (1.0 - (value / chart_max).clamp(0.0, 1.0) as f32)
                        };
                        for (series, color) in [(0usize, rx_color), (1usize, tx_color)] {
                            let mut path =
                                PathBuilder::stroke(if series == 0 { px(1.8) } else { px(1.4) });
                            let mut open = false;
                            for (ix, sample) in history_for_chart.iter().enumerate() {
                                let value = if series == 0 { sample.0 } else { sample.1 };
                                let x = bounds.left()
                                    + bounds.size.width
                                        * (ix as f32 / (count.saturating_sub(1)) as f32);
                                if sample.2 {
                                    open = false;
                                }
                                if open {
                                    path.line_to(point(x, y(value)));
                                } else {
                                    path.move_to(point(x, y(value)));
                                    open = true;
                                }
                            }
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    },
                )
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .top(px(2.0))
                    .left(px(4.0))
                    .text_size(px(9.0))
                    .text_color(colors.fg_subtle)
                    .child(format_rate(chart_max)),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(2.0))
                    .left(px(4.0))
                    .text_size(px(9.0))
                    .text_color(colors.fg_subtle)
                    .child("0 B/s"),
            )
            .when(history.len() < 2, |chart| {
                chart.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .text_color(colors.fg_subtle)
                        .child("暂无网络数据"),
                )
            });
        let center = div()
            .flex()
            .flex_1()
            .min_w_0()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("网络"),
                    )
                    .child(
                        div()
                            .text_size(px(9.0))
                            .text_color(colors.fg_subtle)
                            .child("总计"),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_size(text_xs)
                    .child(div().text_color(tx_color).child(format!(
                        "↑ {}",
                        format_rate(view.as_ref().map(|view| view.net_tx_bps).unwrap_or(0.0))
                    )))
                    .child(div().text_color(rx_color).child(format!(
                        "↓ {}",
                        format_rate(view.as_ref().map(|view| view.net_rx_bps).unwrap_or(0.0))
                    ))),
            )
            .child(chart)
            .child(
                div()
                    .text_size(px(9.0))
                    .text_color(if stale {
                        colors.warning
                    } else {
                        colors.fg_subtle
                    })
                    .child(match seconds_ago {
                        Some(seconds) => format!("最后更新：{seconds} 秒前"),
                        None => "暂无数据".to_string(),
                    }),
            )
            .children(partial.then(|| {
                div()
                    .text_size(px(9.0))
                    .text_color(colors.warning)
                    .child("部分指标不可用（需要 Linux /proc）")
            }));

        let mut processes = view
            .as_ref()
            .map(|view| view.processes.clone())
            .unwrap_or_default();
        match process_tab {
            ProcessTab::Memory => {
                processes.sort_by(|a, b| b.rss_kib.cmp(&a.rss_kib).then_with(|| a.pid.cmp(&b.pid)))
            }
            ProcessTab::Cpu => processes.sort_by(|a, b| {
                b.cpu_percent
                    .total_cmp(&a.cpu_percent)
                    .then_with(|| a.pid.cmp(&b.pid))
            }),
            ProcessTab::Command => {
                processes.sort_by(|a, b| a.command.to_lowercase().cmp(&b.command.to_lowercase()))
            }
        }
        processes.truncate(4);
        let tab_button =
            |this: Entity<Self>, tab: ProcessTab, label: &'static str, active: bool| {
                div()
                    .id(SharedString::from(format!("remote-process-tab-{label}")))
                    .flex()
                    .flex_1()
                    .h(px(20.0))
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius(Radius::Sm))
                    .text_size(px(9.0))
                    .text_color(if active {
                        colors.accent
                    } else {
                        colors.fg_subtle
                    })
                    .when(active, |item| item.bg(colors.active))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.monitor_process_tab = tab;
                            cx.notify();
                        });
                    })
                    .child(label)
                    .into_any_element()
            };
        let mut process_rows = Vec::new();
        for ix in 0..4 {
            let row = processes.get(ix);
            let value = row.map(|process| match process_tab {
                ProcessTab::Memory => format_kib(process.rss_kib),
                ProcessTab::Cpu => format_percent(Some(process.cpu_percent)),
                ProcessTab::Command => format!("#{}", process.pid),
            });
            process_rows.push(
                div()
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(10.0))
                            .font_family(mono.clone())
                            .text_color(if row.is_some() {
                                colors.fg_muted
                            } else {
                                colors.fg_subtle
                            })
                            .child(
                                row.map(|process| process.command.clone())
                                    .unwrap_or_else(|| "—".to_string()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(58.0))
                            .text_size(px(9.0))
                            .text_color(colors.fg_subtle)
                            .child(value.unwrap_or_else(|| "—".to_string())),
                    )
                    .into_any_element(),
            );
        }
        let process_panel =
            div()
                .w(px(196.0))
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(text_xs)
                                .text_color(colors.fg_muted)
                                .child("进程"),
                        )
                        .child(div().text_size(px(9.0)).text_color(colors.fg_subtle).child(
                            format!(
                                "{} 个",
                                view.as_ref().map(|v| v.processes.len()).unwrap_or(0)
                            ),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(tab_button(
                            this.clone(),
                            ProcessTab::Memory,
                            "内存",
                            process_tab == ProcessTab::Memory,
                        ))
                        .child(tab_button(
                            this.clone(),
                            ProcessTab::Cpu,
                            "CPU",
                            process_tab == ProcessTab::Cpu,
                        ))
                        .child(tab_button(
                            this.clone(),
                            ProcessTab::Command,
                            "命令",
                            process_tab == ProcessTab::Command,
                        )),
                )
                .children(process_rows);

        div()
            .id("remote-monitor-body")
            .relative()
            .flex_1()
            .min_h_0()
            .p_2()
            .overflow_y_scroll()
            .bg(colors.surface)
            .child(
                div()
                    .flex()
                    .gap_2()
                    .h_full()
                    .child(left)
                    .child(center)
                    .child(process_panel),
            )
            .children(phase_overlay)
            .into_any_element()
    }

    fn main_view(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        // 远程窗口右侧的栏头和底部 dock 与主窗口标题栏/状态栏同色。
        let translucent = glass::translucent(cx);
        let panel_bg = if translucent { colors.glass } else { colors.bg };
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let radius = cx.theme().radius(Radius::Sm);
        let this = cx.entity();
        let save = {
            let this = this.clone();
            IconButton::new("remote-save", IconName::Save)
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .tooltip("保存远程文件")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.save_active(cx));
                })
        };
        let mut tabs = Vec::new();
        for (ix, doc) in self.docs.iter().enumerate() {
            let active = self.active == Some(ix);
            let activate_this = this.clone();
            let close_this = this.clone();
            tabs.push(
                div()
                    .id(SharedString::from(format!("remote-doc-{}", doc.path)))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(30.0))
                    .max_w(px(220.0))
                    .px_2()
                    .rounded(radius)
                    .cursor_pointer()
                    .bg(if active { colors.surface } else { colors.bg })
                    .text_color(if active { colors.fg } else { colors.fg_muted })
                    .on_click(move |_, window, cx| {
                        let _ = activate_this.update(cx, |this, cx| {
                            this.active = Some(ix);
                            if let Some(doc) = this.docs.get(ix) {
                                window.focus(&doc.editor.read(cx).focus_handle(cx), cx);
                            }
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(text_sm)
                            .child(doc.title.clone()),
                    )
                    .when(doc.dirty, |tab| {
                        tab.child(div().size(px(5.0)).rounded_full().bg(colors.accent))
                    })
                    .child(
                        IconButton::new(
                            SharedString::from(format!("remote-doc-close-{ix}")),
                            IconName::X,
                        )
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = close_this.update(cx, |this, cx| {
                                this.request_close_doc(ix, cx);
                            });
                        }),
                    )
                    .into_any_element(),
            );
        }
        let header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_1()
            .py_1()
            .border_b_1()
            .border_color(colors.border)
            .bg(panel_bg)
            .children(tabs)
            .child(div().flex_1())
            .child(save);
        let editor = match self.active.and_then(|ix| self.docs.get(ix)) {
            Some(doc) => div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(doc.editor.clone())
                .into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(colors.surface)
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child("未打开远程文件")
                .into_any_element(),
        };
        let terminal_tab = {
            let this = this.clone();
            let active = self.dock_tab == DockTab::Terminal;
            div()
                .id("remote-dock-terminal")
                .flex()
                .items_center()
                .gap_1()
                .h(px(24.0))
                .px_2()
                .rounded(radius)
                .cursor_pointer()
                .text_size(text_xs)
                .text_color(if active {
                    colors.accent
                } else {
                    colors.fg_muted
                })
                .when(active, |tab| tab.bg(colors.active))
                .hover(move |style| style.bg(colors.hover))
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.dock_tab = DockTab::Terminal;
                        if let Some(terminal) = &this.terminal {
                            window.focus(&terminal.read(cx).focus_handle(cx), cx);
                        }
                        cx.notify();
                    });
                })
                .child(Icon::new(IconName::Terminal).size(IconSize::Xs))
                .child("终端")
        };
        let performance_tab = {
            let this = this.clone();
            let active = self.dock_tab == DockTab::Performance;
            div()
                .id("remote-dock-performance")
                .flex()
                .items_center()
                .gap_1()
                .h(px(24.0))
                .px_2()
                .rounded(radius)
                .cursor_pointer()
                .text_size(text_xs)
                .text_color(if active {
                    colors.accent
                } else {
                    colors.fg_muted
                })
                .when(active, |tab| tab.bg(colors.active))
                .hover(move |style| style.bg(colors.hover))
                .on_click(move |_, window, cx| {
                    // 仅在终端持有焦点时释放，避免按键继续写入被隐藏的 SSH 终端。
                    let terminal_focused = this.read_with(cx, |this, cx| {
                        this.terminal.as_ref().is_some_and(|terminal| {
                            terminal.read(cx).focus_handle(cx).is_focused(window)
                        })
                    });
                    if terminal_focused {
                        window.blur(cx);
                    }
                    let _ = this.update(cx, |this, cx| this.open_performance_tab(cx));
                })
                .child(Icon::new(IconName::Activity).size(IconSize::Xs))
                .child("性能")
        };
        let dock_right = match self.dock_tab {
            DockTab::Terminal => div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(text_xs)
                .child(
                    div()
                        .text_color(colors.fg_subtle)
                        .child(self.connection.label()),
                )
                .child(
                    div()
                        .text_color(if self.status.error {
                            colors.danger
                        } else {
                            colors.fg_subtle
                        })
                        .child(self.status.text.clone()),
                )
                .into_any_element(),
            DockTab::Performance => self.monitor_controls(cx),
        };
        let dock_header = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_t_1()
            .border_b_1()
            .border_color(colors.border)
            .bg(panel_bg)
            .child(terminal_tab)
            .child(performance_tab)
            .child(div().flex_1())
            .child(dock_right);
        let terminal = self
            .terminal
            .clone()
            .map(|terminal| div().flex_1().min_h_0().child(terminal).into_any_element())
            .unwrap_or_else(|| {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(colors.surface)
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(
                        self.terminal_error
                            .clone()
                            .unwrap_or_else(|| "终端不可用".into()),
                    )
                    .into_any_element()
            });
        let dock_body = match self.dock_tab {
            DockTab::Terminal => terminal,
            DockTab::Performance => self.performance_view(cx),
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(editor)
            .child(
                div()
                    .flex_none()
                    .h(px(240.0))
                    .flex()
                    .flex_col()
                    .child(dock_header)
                    .child(dock_body),
            )
            .into_any_element()
    }

    fn open_remote_menu(
        &mut self,
        path: String,
        is_dir: bool,
        is_symlink: bool,
        at: gpui::Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.overlay = RemoteOverlay::Menu {
            path,
            is_dir,
            is_symlink,
            at,
        };
        cx.notify();
    }

    fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = RemoteOverlay::None;
        cx.notify();
    }

    fn upload_file(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.live_session(cx) else {
            return;
        };
        let receiver = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("上传到远端".into()),
        });
        let cwd = self.cwd.clone();
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let name = path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| "upload.bin".to_string());
                    let remote = join_path(&cwd, &name);
                    session.upload(path.clone(), remote.clone());
                    let _ = this.update(cx, |this, cx| {
                        this.set_status(format!("正在上传 {name}…"), false, cx);
                    });
                }
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |this, cx| {
                    this.set_status(format!("无法打开文件选择器：{error}"), true, cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    fn download_file(&mut self, remote: String, cx: &mut Context<Self>) {
        let Some(session) = self.live_session(cx) else {
            return;
        };
        let name = remote_name(&remote);
        let directory = self.local_dir.clone();
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(local))) => {
                session.download(remote.clone(), local.clone());
                let _ = this.update(cx, |this, cx| {
                    this.set_status(format!("正在下载 {name}…"), false, cx);
                });
            }
            Ok(Err(error)) => {
                let _ = this.update(cx, |this, cx| {
                    this.set_status(format!("无法打开保存对话框：{error}"), true, cx);
                });
            }
            _ => {}
        })
        .detach();
    }

    fn open_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.live_session(cx).is_none() {
            return;
        }
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder("文件夹名称"));
        self.overlay = RemoteOverlay::NewFolder { input };
        cx.notify();
    }

    fn open_rename(
        &mut self,
        path: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = remote_name(&path);
        let input = cx.new(|cx| {
            let mut input = TextInput::new(window, cx).placeholder("新名称");
            input.set_text(name, cx);
            input
        });
        self.overlay = RemoteOverlay::Rename {
            path,
            is_dir,
            input,
        };
        cx.notify();
    }

    fn remote_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = cx.theme().colors.clone();
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let radius = cx.theme().radius(Radius::Md);
        let shadow = cx.theme().elevation(Elevation::Modal);
        let _ = window;
        match std::mem::replace(&mut self.overlay, RemoteOverlay::None) {
            RemoteOverlay::None => None,
            RemoteOverlay::Menu {
                path,
                is_dir,
                is_symlink,
                at,
            } => {
                self.overlay = RemoteOverlay::Menu {
                    path: path.clone(),
                    is_dir,
                    is_symlink,
                    at,
                };
                let this = cx.entity();
                let mut items = Vec::new();
                let open = {
                    let this = this.clone();
                    let path = path.clone();
                    menu_item(
                        "remote-menu-open",
                        if is_dir {
                            "打开目录"
                        } else {
                            "在编辑器中打开"
                        },
                        IconName::FolderOpen,
                        colors.fg,
                        move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.overlay = RemoteOverlay::None;
                                if is_dir {
                                    this.navigate(path.clone(), cx);
                                } else {
                                    this.open_file(path.clone(), cx);
                                }
                            });
                        },
                    )
                };
                items.push(open);
                if !is_dir {
                    let this = this.clone();
                    let path = path.clone();
                    items.push(menu_item(
                        "remote-menu-download",
                        "下载…",
                        IconName::Download,
                        colors.fg,
                        move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.overlay = RemoteOverlay::None;
                                this.download_file(path.clone(), cx);
                            });
                        },
                    ));
                }
                {
                    let this = this.clone();
                    items.push(menu_item(
                        "remote-menu-new-folder",
                        "新建文件夹…",
                        IconName::FolderPlus,
                        colors.fg,
                        move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.overlay = RemoteOverlay::None;
                                this.open_new_folder(window, cx);
                            });
                        },
                    ));
                }
                {
                    let this = this.clone();
                    let path = path.clone();
                    items.push(menu_item(
                        "remote-menu-rename",
                        "重命名…",
                        IconName::Pencil,
                        colors.fg,
                        move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.open_rename(path.clone(), is_dir, window, cx);
                            });
                        },
                    ));
                }
                {
                    let this = this.clone();
                    let path = path.clone();
                    items.push(menu_item(
                        "remote-menu-delete",
                        "删除",
                        IconName::Trash2,
                        colors.danger,
                        move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.overlay = RemoteOverlay::Delete {
                                    path: path.clone(),
                                    is_dir,
                                    is_symlink,
                                };
                                cx.notify();
                            });
                        },
                    ));
                }
                let card = div()
                    .id("remote-menu-card")
                    .absolute()
                    .left(at.x)
                    .top(at.y)
                    .w(px(220.0))
                    .flex()
                    .flex_col()
                    .p_1()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(items);
                let dismiss = cx.entity();
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
            RemoteOverlay::Rename {
                path,
                is_dir,
                input,
            } => {
                self.overlay = RemoteOverlay::Rename {
                    path: path.clone(),
                    is_dir,
                    input: input.clone(),
                };
                let this = cx.entity();
                let cancel = {
                    let this = this.clone();
                    Button::new("remote-rename-cancel", "取消")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                };
                let confirm = {
                    let this = this.clone();
                    let path = path.clone();
                    let input_for_save = input.clone();
                    Button::new("remote-rename-save", "保存")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, _, cx| {
                            let name = input_for_save.read(cx).text().trim().to_string();
                            let _ = this
                                .update(cx, |this, cx| this.rename_remote(path.clone(), name, cx));
                        })
                };
                let card = div()
                    .w(px(420.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("重命名远端条目"),
                    )
                    .child(div().w_full().child(Input::new(&input)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(cancel)
                            .child(confirm),
                    )
                    .into_any_element();
                let dismiss = cx.entity();
                Some(
                    Backdrop::new("remote-rename-scrim")
                        .on_dismiss(move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
            RemoteOverlay::NewFolder { input } => {
                self.overlay = RemoteOverlay::NewFolder {
                    input: input.clone(),
                };
                let this = cx.entity();
                let cancel = {
                    let this = this.clone();
                    Button::new("remote-folder-cancel", "取消")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                };
                let confirm = {
                    let this = this.clone();
                    let input_for_save = input.clone();
                    Button::new("remote-folder-create", "创建")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, _, cx| {
                            let name = input_for_save.read(cx).text().trim().to_string();
                            let _ = this.update(cx, |this, cx| this.create_remote_folder(name, cx));
                        })
                };
                let card = div()
                    .w(px(420.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("新建远端文件夹"),
                    )
                    .child(div().w_full().child(Input::new(&input)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(cancel)
                            .child(confirm),
                    )
                    .into_any_element();
                let dismiss = cx.entity();
                Some(
                    Backdrop::new("remote-folder-scrim")
                        .on_dismiss(move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
            RemoteOverlay::Delete {
                path,
                is_dir,
                is_symlink,
            } => {
                self.overlay = RemoteOverlay::Delete {
                    path: path.clone(),
                    is_dir,
                    is_symlink,
                };
                let this = cx.entity();
                let cancel = {
                    let this = this.clone();
                    Button::new("remote-delete-cancel", "取消")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                };
                let confirm = {
                    let this = this.clone();
                    let path = path.clone();
                    Button::new("remote-delete-confirm", "删除")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Danger)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                let Some(session) = this.live_session(cx) else {
                                    return;
                                };
                                session.remove(path.clone(), is_dir, is_symlink);
                                this.overlay = RemoteOverlay::None;
                                cx.notify();
                            });
                        })
                };
                let card = div()
                    .w(px(480.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("删除远端条目？"),
                    )
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child(path),
                    )
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.danger)
                            .child("删除后无法恢复。"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(cancel)
                            .child(confirm),
                    )
                    .into_any_element();
                let dismiss = cx.entity();
                Some(
                    Backdrop::new("remote-delete-scrim")
                        .on_dismiss(move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
            RemoteOverlay::StopMonitor => {
                self.overlay = RemoteOverlay::StopMonitor;
                let this = cx.entity();
                let cancel = {
                    let this = this.clone();
                    Button::new("remote-monitor-stop-cancel", "取消")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                };
                let stop = {
                    let this = this.clone();
                    Button::new("remote-monitor-stop-confirm", "停止监控")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Danger)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.monitor.stop(Instant::now());
                                this.overlay = RemoteOverlay::None;
                                cx.notify();
                            });
                        })
                };
                let card = div()
                    .w(px(480.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("停止监控"),
                    )
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("停止当前窗口的性能监控，不会影响 SSH 连接。"),
                    )
                    .child(div().flex().justify_end().gap_1().child(cancel).child(stop))
                    .into_any_element();
                let dismiss = cx.entity();
                Some(
                    Backdrop::new("remote-monitor-stop-scrim")
                        .on_dismiss(move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
            RemoteOverlay::CloseDoc { ix } => {
                self.overlay = RemoteOverlay::CloseDoc { ix };
                let this = cx.entity();
                let cancel = {
                    let this = this.clone();
                    Button::new("remote-doc-cancel", "取消")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Ghost)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                };
                let close = {
                    let this = this.clone();
                    Button::new("remote-doc-discard", "不保存并关闭")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Danger)
                        .on_click(move |_, _, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.close_doc(ix, cx);
                                this.overlay = RemoteOverlay::None;
                            });
                        })
                };
                let card = div()
                    .w(px(480.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded(radius)
                    .bg(colors.overlay)
                    .border_1()
                    .border_color(colors.border)
                    .shadow(shadow)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("文件有未保存的修改"),
                    )
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("关闭后修改将丢失。"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(cancel)
                            .child(close),
                    )
                    .into_any_element();
                let dismiss = cx.entity();
                Some(
                    Backdrop::new("remote-doc-scrim")
                        .on_dismiss(move |_, cx| {
                            let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
                        })
                        .child(card)
                        .into_any_element(),
                )
            }
        }
    }

    fn rename_remote(&mut self, from: String, name: String, cx: &mut Context<Self>) {
        if !valid_remote_name(&name) {
            self.set_status("名称不能包含 /，且不能是 . 或 ..", true, cx);
            return;
        }
        let Some(session) = self.live_session(cx) else {
            return;
        };
        let to = join_path(&parent_path(&from), &name);
        session.rename(from, to);
        self.overlay = RemoteOverlay::None;
        cx.notify();
    }

    fn create_remote_folder(&mut self, name: String, cx: &mut Context<Self>) {
        if !valid_remote_name(&name) {
            self.set_status("文件夹名称不能包含 /，且不能是 . 或 ..", true, cx);
            return;
        }
        let Some(session) = self.live_session(cx) else {
            return;
        };
        session.create_dir(join_path(&self.cwd, &name));
        self.overlay = RemoteOverlay::None;
        cx.notify();
    }
}

impl Render for RemoteWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_window_title(&self.connection.name);
        if self.focus_terminal {
            self.focus_terminal = false;
            if let Some(terminal) = &self.terminal {
                window.focus(&terminal.read(cx).focus_handle(cx), cx);
            }
        }
        // 若首帧前已有远端文件到达，后执行的编辑器聚焦优先于终端。
        self.flush_pending_doc(window, cx);
        glass::apply_tokens(cx);
        let translucent = glass::translucent(cx);
        let colors = cx.theme().colors.clone();
        let files = self.sftp_view(window, cx);
        let main = self.main_view(window, cx);
        let shell = ColumnShell::new("remote-window")
            .column(
                ShellColumn::new("remote-files-column")
                    .width(px(310.0))
                    .title("SFTP")
                    .child(files),
            )
            .column(
                ShellColumn::new("remote-main-column")
                    .title(self.connection.name.clone())
                    .child(main),
            );
        let shell = if translucent {
            // 主窗口的标题栏用 colors.glass；ColumnShell 的栏头没有自己的
            // 背景，只能靠底板。这里把底板保持在内容之下，另铺一条与主窗口
            // 标题栏同色的栏头条，避免栏头直接透出桌面、和下方内容割裂。
            let shell = glass::render_shell(shell.glass(), 0.0, window, cx);
            let header = div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(cx.theme().titlebar_height())
                .bg(colors.glass);
            div()
                .relative()
                .size_full()
                .child(header)
                .child(shell)
                .into_any_element()
        } else {
            shell.into_any_element()
        };
        let mut frame = ResizeBorder::new();
        if translucent {
            frame = frame.glass();
        }
        let frame = frame.child(shell);
        let overlay = self.remote_overlay(window, cx);
        div()
            .size_full()
            .relative()
            .key_context("Remote")
            .on_action(cx.listener(|this, _: &SaveRemoteFile, _, cx| this.save_active(cx)))
            .when(!translucent, |root| root.bg(colors.bg))
            .child(frame)
            .children(overlay)
    }
}

fn menu_item(
    id: &'static str,
    label: &'static str,
    icon: IconName,
    color: gpui::Hsla,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.0))
        .px_2()
        .rounded(cx_radius())
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(color)
        .hover(|style| style.bg(color.opacity(0.1)))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(on_click)
        .child(Icon::new(icon).size(IconSize::Sm).color(color))
        .child(label)
        .into_any_element()
}

fn cx_radius() -> Pixels {
    px(6.0)
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let value = bytes as f64;
    if value >= GB {
        format!("{:.1} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn remote_name(path: &str) -> String {
    path.rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn ssh_args(
    connection: &RemoteConnection,
    key_path: Option<&Path>,
    keepalive: bool,
) -> Vec<String> {
    let mut args = vec![
        "-o".to_string(),
        "ConnectTimeout=20".to_string(),
        "-o".to_string(),
        format!("ServerAliveInterval={}", if keepalive { 30 } else { 0 }),
        "-o".to_string(),
        format!("ServerAliveCountMax={}", if keepalive { 3 } else { 0 }),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
        "-p".to_string(),
        connection.port.to_string(),
    ];
    if let Some(path) = key_path {
        args.push("-i".to_string());
        args.push(path.to_string_lossy().to_string());
        args.push("-o".to_string());
        args.push("IdentitiesOnly=yes".to_string());
    }
    args.push(connection.label());
    args
}

fn ssh_launch(connection: &RemoteConnection, key_path: Option<&Path>, keepalive: bool) -> Launch {
    Launch {
        program: Some((ssh_program(), ssh_args(connection, key_path, keepalive))),
        cwd: None,
        env: Vec::new(),
    }
}

fn ssh_program() -> String {
    #[cfg(windows)]
    {
        for candidate in [
            r"C:\Windows\System32\OpenSSH\ssh.exe",
            r"C:\Program Files\Git\usr\bin\ssh.exe",
        ] {
            if Path::new(candidate).is_file() {
                return candidate.to_string();
            }
        }
    }
    "ssh".to_string()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::ssh_args;
    use crate::remote::{RemoteAuth, RemoteConnection};

    fn connection() -> RemoteConnection {
        RemoteConnection {
            id: "test".into(),
            name: "测试".into(),
            host: "example.com".into(),
            port: 2222,
            username: "root".into(),
            auth: RemoteAuth::Password,
            remote_dir: ".".into(),
        }
    }

    #[test]
    fn keepalive_controls_the_terminal_args() {
        let on = ssh_args(&connection(), None, true);
        assert!(on.iter().any(|arg| arg == "ServerAliveInterval=30"));
        assert!(on.iter().any(|arg| arg == "ServerAliveCountMax=3"));
        let off = ssh_args(&connection(), Some(Path::new("/tmp/key")), false);
        assert!(off.iter().any(|arg| arg == "ServerAliveInterval=0"));
        assert!(off.iter().any(|arg| arg == "ServerAliveCountMax=0"));
        assert!(off.iter().any(|arg| arg == "-i"));
    }
}
