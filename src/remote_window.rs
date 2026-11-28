//! 独立的远程工作窗口：SFTP 文件管理器、远程编辑器与 SSH 终端。

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton},
    editor::{CodeEditor, EditorEvent, LineNumbers},
    forms::{Input, TextInput},
    primitives::{Backdrop, Icon, IconName},
    shell::{ColumnShell, ResizeBorder, ShellColumn},
    terminal::{Launch, Terminal},
    theme::{ActiveTheme, ControlSize, Elevation, IconSize, Radius, TextSize},
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, ExternalPaths, Focusable, FontWeight,
    IntoElement, MouseButton, ParentElement, Pixels, Render, SharedString, Styled, Subscription,
    Window, div, prelude::*, px,
};

use crate::{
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
}

impl RemoteWindow {
    /// 创建远程窗口并启动本地 ssh 终端和后台 SFTP 通道。
    pub fn new(
        connection: RemoteConnection,
        key_path: Option<PathBuf>,
        credentials: RemoteCredentials,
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
        let launch = ssh_launch(&connection, key_path.as_deref());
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
            match RemoteSession::spawn(connection.clone(), key_path, credentials) {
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
                text: "SFTP 通道启动失败".into(),
                error: true,
            },
            (Some(_), _) => RemoteStatus {
                text: "正在连接…".into(),
                error: false,
            },
        };
        let mut this = Self {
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
        };
        let _ = &mut this;
        if let Some(events) = events {
            let entity = cx.entity();
            cx.spawn(async move |_, cx| {
                let events = events;
                while let Some(event) = events.recv().await {
                    entity.update(cx, |this, cx| this.handle_event(event, cx));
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
                self.status = RemoteStatus {
                    text: "已连接".into(),
                    error: false,
                };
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
                self.status = RemoteStatus {
                    text: format!("{context}：{message}").into(),
                    error: true,
                };
            }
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
        match &self.session {
            Some(session) if session.is_alive() => Some(session.clone()),
            Some(_) => {
                self.set_status("SFTP 通道已断开，请关闭窗口后重新连接", true, cx);
                None
            }
            None => {
                self.set_status("SFTP 通道未连接", true, cx);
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

    fn main_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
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
                .text_size(text_sm)
                .text_color(colors.fg_subtle)
                .child("从左侧选择远程文件开始编辑")
                .into_any_element(),
        };
        let terminal_header = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .py_1()
            .border_t_1()
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child(Icon::new(IconName::Terminal).size(IconSize::Xs))
                    .child("终端")
                    .child(
                        div()
                            .text_color(colors.fg_subtle)
                            .child(self.connection.label()),
                    ),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(if self.status.error {
                        colors.danger
                    } else {
                        colors.fg_subtle
                    })
                    .child(self.status.text.clone()),
            );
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
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child(
                        self.terminal_error
                            .clone()
                            .unwrap_or_else(|| "终端不可用".into()),
                    )
                    .into_any_element()
            });
        let _ = window;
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
                    .child(terminal_header)
                    .child(terminal),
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
                            .child("操作立即作用于远端服务器，不会进入本地回收站。"),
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
                            .child("这个远程文件有未保存修改"),
                    )
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child("关闭后修改不会写回远端服务器。"),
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
            self.set_status("请输入不含 / 的有效名称，且不能是 . 或 ..", true, cx);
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
            self.set_status("请输入不含 / 的有效文件夹名称，且不能是 . 或 ..", true, cx);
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
        let colors = cx.theme().colors.clone();
        let files = self.sftp_view(window, cx);
        let main = self.main_view(window, cx);
        let mut shell = ColumnShell::new("remote-window")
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
        if self.settings.glass {
            shell = shell.glass();
        }
        let mut frame = ResizeBorder::new();
        if self.settings.glass {
            frame = frame.glass();
        }
        let frame = frame.child(shell);
        let overlay = self.remote_overlay(window, cx);
        div()
            .size_full()
            .relative()
            .key_context("Remote")
            .on_action(cx.listener(|this, _: &SaveRemoteFile, _, cx| this.save_active(cx)))
            .when(!self.settings.glass, |root| root.bg(colors.bg))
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
        .hover(|style| style.bg(gpui::white().opacity(0.06)))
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

fn ssh_launch(connection: &RemoteConnection, key_path: Option<&Path>) -> Launch {
    let program = ssh_program();
    let mut args = vec![
        "-o".to_string(),
        "ConnectTimeout=20".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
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
    Launch {
        program: Some((program, args)),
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
