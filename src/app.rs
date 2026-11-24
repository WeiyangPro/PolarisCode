//! ElyCode's window: the explorer, the documents, the editor tabs and the
//! overlays that tie them together. The shell and the editor surface come from
//! Ely GPUI Component; the file work is plain `std`.

use std::{
    ops::Range,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, IconButton},
    editor::{CodeEditor, EditorEvent, LineNumbers},
    forms::{
        Highlight, InputEvent, TextInput, code_highlights_with, json_highlights, syntax_of,
    },
    motion,
    navigation::{Command, CommandPalette, EditorTab, EditorTabs, QuickOpen},
    primitives::{Backdrop, FocusScope, Icon, IconName, file_icon},
    shell::{ResizeBorder, StatusBar, StatusBarItem, WindowControls, drag_region},
    theme::{
        ActiveTheme, ControlSize, Elevation, IconSize, Mode, Radius, TextSize, Theme,
    },
};
use gpui::{
    Animation, AnimationExt, AnyElement, App, AppContext as _, Context, Entity, FocusHandle,
    Focusable, FontWeight, KeyBinding, MouseButton, Render, SharedString, Subscription, Window,
    WindowBackgroundAppearance, div, prelude::*, px,
};

use crate::{
    files::{self, FileTree},
    settings::{self, Settings, ThemeChoice},
};

/// The app's identity, shared by the macOS bundle and the Linux desktop entry.
pub const APP_ID: &str = "com.elycode.editor";

/// The window's title.
pub const TITLE: &str = "ElyCode";

/// The key context the editor's own shortcuts sit above.
const CONTEXT: &str = "ElyCode";

/// How long a notice stays in the status bar.
const NOTICE: Duration = Duration::from_secs(5);

actions!(
    elycode,
    [
        SaveFile,
        SaveFileAs,
        NewFile,
        OpenFolder,
        CloseTab,
        ToggleSidebar,
        ToggleTheme,
        ToggleGlass,
        OpenSettings,
        QuickOpenPanel,
        CommandPalettePanel,
        QuitApp
    ]
);

/// The one overlay that can be open at a time.
#[derive(Default)]
enum Overlay {
    #[default]
    None,
    QuickOpen,
    Commands,
    Settings,
    Prompt(Prompt),
    CloseTab(usize),
}

/// The overlay in a form that can be read without borrowing the prompt.
#[derive(Clone, Copy)]
enum OverlayKind {
    QuickOpen,
    Commands,
    Settings,
    OpenFolder,
    SaveAs { doc: usize, close_after: bool },
    CloseTab(usize),
}

/// A path asked for in a small card over the window.
struct Prompt {
    kind: PromptKind,
    input: Entity<TextInput>,
    _submit: Subscription,
}

/// What a prompt's path is for.
#[derive(Clone, Copy)]
enum PromptKind {
    OpenFolder,
    SaveAs { doc: usize, close_after: bool },
}

/// One open document and the editor that shows it.
struct Document {
    /// Stable for as long as the document stays open; the tab and the tree use it.
    id: SharedString,
    /// The name the tab shows.
    title: SharedString,
    /// Where it lives, or none until an untitled document is saved.
    path: Option<PathBuf>,
    /// The language the status bar names.
    language: SharedString,
    /// The text surface.
    editor: Entity<CodeEditor>,
    /// The text as last read or written, for the dirty mark.
    saved: String,
    /// Whether the text moved on from `saved`.
    dirty: bool,
    _changed: Subscription,
    _moved: Subscription,
}

/// One status line's notice.
struct Notice {
    text: SharedString,
    error: bool,
}

/// The explorer's width state, kept in the window so it survives a render.
struct Width {
    collapsed: bool,
    generation: u64,
    changed: Instant,
}

/// What the window shows and the files it holds.
pub struct ElyCodeApp {
    focus: FocusHandle,
    settings: Settings,
    workspace: Option<PathBuf>,
    tree: Option<FileTree>,
    /// Every text path under the workspace, relative and sorted, for quick open.
    files: Vec<SharedString>,
    docs: Vec<Document>,
    active: Option<usize>,
    /// The primary cursor of the active document, for the status bar.
    cursor: (usize, usize),
    untitled: usize,
    overlay: Overlay,
    /// Whether the next render should hand focus back to the active editor.
    pending_focus: bool,
    notice: Option<Notice>,
    notice_serial: u64,
    _appearance: Subscription,
}

impl ElyCodeApp {
    /// The window's content, optionally on `workspace`, optionally showing
    /// `initial_file`.
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        settings: Settings,
        workspace: Option<PathBuf>,
        initial_file: Option<PathBuf>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.settings.theme == ThemeChoice::System {
                Theme::set_mode(window.appearance().into(), cx);
            }
        });
        if settings.theme == ThemeChoice::System {
            Theme::set_mode_now(window.appearance().into(), cx);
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
            pending_focus: false,
            notice: None,
            notice_serial: 0,
            _appearance: appearance,
        };
        if let Some(root) = workspace {
            app.load_workspace(root, true, cx);
        }
        if let Some(file) = initial_file {
            app.open_path(file, window, cx, true);
        }
        app
    }

    /// Binds the window's commands and the one that quits the app.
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
            KeyBinding::new("cmd-shift-l", ToggleTheme, Some(CONTEXT)),
            KeyBinding::new("cmd-shift-g", ToggleGlass, Some(CONTEXT)),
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
            KeyBinding::new("ctrl-shift-l", ToggleTheme, Some(CONTEXT)),
            KeyBinding::new("ctrl-shift-g", ToggleGlass, Some(CONTEXT)),
            KeyBinding::new("ctrl-q", QuitApp, None),
        ];
        cx.bind_keys(bindings);
        cx.on_action(|_: &QuitApp, cx| cx.quit());
    }

    // ---------------------------------------------------------------------
    // Files and documents
    // ---------------------------------------------------------------------

    fn load_workspace(&mut self, root: PathBuf, quiet: bool, cx: &mut Context<Self>) {
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        if !root.is_dir() {
            log::error!("workspace: {} is not a folder", root.display());
            if !quiet {
                self.set_notice(
                    format!("{} is not a folder", root.display()),
                    true,
                    cx,
                );
            }
            return;
        }
        self.files = files::scan_files(&root)
            .into_iter()
            .map(SharedString::from)
            .collect();
        self.tree = Some(FileTree::new(root.clone()));
        self.settings.last_folder = Some(root.to_string_lossy().to_string());
        let name = folder_name(&root);
        self.workspace = Some(root);
        self.persist();
        if !quiet {
            self.set_notice(format!("Opened {name}"), false, cx);
            cx.notify();
        }
    }

    fn open_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        quiet: bool,
    ) {
        let path = if path.is_absolute() {
            path
        } else if let Some(root) = &self.workspace {
            root.join(path)
        } else {
            match std::env::current_dir() {
                Ok(dir) => dir.join(path),
                Err(error) => {
                    log::error!("editor: no current folder: {error}");
                    if !quiet {
                        self.set_notice(format!("No current folder: {error}"), true, cx);
                    }
                    return;
                }
            }
        };
        let path = std::fs::canonicalize(&path).unwrap_or(path);

        if let Some(ix) = self
            .docs
            .iter()
            .position(|doc| doc.path.as_deref() == Some(path.as_path()))
        {
            self.activate(ix, window, cx);
            cx.notify();
            return;
        }

        let text = match files::read_text(&path) {
            Ok(text) => text,
            Err(error) => {
                log::error!("editor: {}: {error}", path.display());
                if !quiet {
                    self.set_notice(format!("{}: {error}", path.display()), true, cx);
                }
                return;
            }
        };
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string())
            .into();
        let id: SharedString = self.doc_id_for(&path).into();
        let language: SharedString = language_label(&path).into();
        let path_text = path.to_string_lossy().to_string();
        let syntax = syntax_of(&path_text);
        let is_json = extension_is(&path, "json");
        let scale = self.settings.editor_scale;
        let initial = text.clone();
        let label = language.clone();
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(initial, window, cx)
                .language(label)
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .minimap()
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
            _changed: changed,
            _moved: moved,
        });
        let ix = self.docs.len() - 1;
        self.activate(ix, window, cx);
        self.remember_recent(&path);
        self.persist();
        if !quiet {
            self.set_notice(format!("Opened {title}"), false, cx);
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
                this.document_changed(editor, cx);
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
                    let cursor = editor.read(cx).position();
                    if this.cursor != cursor {
                        this.cursor = cursor;
                        cx.notify();
                    }
                }
            }
        });
        (changed, moved)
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
        cx.notify();
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.untitled += 1;
        let n = self.untitled;
        let title: SharedString = format!("Untitled-{n}").into();
        let id: SharedString = format!("untitled-{n}").into();
        let scale = self.settings.editor_scale;
        let editor = cx.new(|cx| {
            let mut editor = CodeEditor::new(String::new(), window, cx)
                .language("Plain Text")
                .line_numbers(LineNumbers::Absolute)
                .tab_size(4)
                .minimap()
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
        self.cursor = self.docs[ix].editor.read(cx).position();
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
        if self.docs[ix].dirty {
            self.overlay = Overlay::CloseTab(ix);
            window.focus(&self.focus, cx);
            cx.notify();
        } else {
            self.close_now(ix, Some(window), cx);
        }
    }

    fn close_now(
        &mut self,
        ix: usize,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if ix >= self.docs.len() {
            return;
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
            None => self.set_notice("No file is open", false, cx),
        }
    }

    fn save_as_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active {
            Some(ix) => self.save_as_prompt(ix, false, window, cx),
            None => self.set_notice("No file is open", false, cx),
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
                self.set_notice(format!("Saved {title}"), false, cx);
                cx.notify();
                true
            }
            Err(error) => {
                self.set_notice(
                    format!("Could not save {}: {error}", path.display()),
                    true,
                    cx,
                );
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
            PromptKind::SaveAs { doc: ix, close_after },
            initial,
            "A file path",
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
            return Err("the tab closed before it could be saved".to_string());
        }
        let text = self.docs[ix].editor.read(cx).text().to_string();
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{} does not make: {error}", parent.display()))?;
        }
        std::fs::write(&path, &text)
            .map_err(|error| format!("{} does not write: {error}", path.display()))?;
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        let title: SharedString = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string())
            .into();
        let id: SharedString = self.doc_id_for(&path).into();
        let language: SharedString = language_label(&path).into();
        {
            let doc = &mut self.docs[ix];
            doc.id = id;
            doc.title = title.clone();
            doc.path = Some(path.clone());
            doc.language = language;
            doc.saved = text;
            doc.dirty = false;
        }
        self.refresh_index();
        self.remember_recent(&path);
        self.persist();
        self.set_notice(format!("Saved {title}"), false, cx);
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
        self.open_prompt(
            PromptKind::OpenFolder,
            initial,
            "Path to a folder",
            window,
            cx,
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
            PromptKind::OpenFolder => {
                self.overlay = Overlay::None;
                match files::resolve(self.workspace.as_deref(), &text) {
                    Ok(path) if path.is_dir() => self.load_workspace(path, false, cx),
                    Ok(path) => self.set_notice(
                        format!("{} is not a folder", path.display()),
                        true,
                        cx,
                    ),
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
        }
        self.pending_focus = true;
        cx.notify();
    }

    fn open_relative(&mut self, path: &SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let path = PathBuf::from(path.to_string());
        if path.is_absolute() {
            self.open_path(path, window, cx, false);
        } else if let Some(root) = &self.workspace {
            self.open_path(root.join(path), window, cx, false);
        } else {
            self.set_notice("Open a folder first", false, cx);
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
            self.open_path(path, window, cx, false);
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
    // Appearance and commands
    // ---------------------------------------------------------------------

    fn background(&self) -> WindowBackgroundAppearance {
        if self.settings.glass {
            WindowBackgroundAppearance::Blurred
        } else {
            WindowBackgroundAppearance::Opaque
        }
    }

    fn set_glass(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.glass = on;
        window.set_background_appearance(self.background());
        self.persist();
        cx.notify();
    }

    fn set_sidebar(&mut self, open: bool, cx: &mut Context<Self>) {
        self.settings.sidebar = open;
        self.persist();
        cx.notify();
    }

    fn set_theme(
        &mut self,
        choice: ThemeChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.theme = choice;
        let mode = match choice {
            ThemeChoice::Light => Mode::Light,
            ThemeChoice::Dark => Mode::Dark,
            ThemeChoice::System => window.appearance().into(),
        };
        Theme::set_mode(mode, cx);
        self.persist();
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next = if cx.theme().mode() == Mode::Dark {
            Mode::Light
        } else {
            Mode::Dark
        };
        self.settings.theme = if next == Mode::Dark {
            ThemeChoice::Dark
        } else {
            ThemeChoice::Light
        };
        Theme::set_mode(next, cx);
        self.persist();
        cx.notify();
    }

    fn change_scale(&mut self, delta: f32, cx: &mut Context<Self>) {
        let next = (self.settings.editor_scale + delta).clamp(0.8, 1.6);
        if (next - self.settings.editor_scale).abs() < f32::EPSILON {
            return;
        }
        self.settings.editor_scale = next;
        for doc in &self.docs {
            doc.editor
                .update(cx, |editor, cx| editor.set_scale(next, cx));
        }
        self.persist();
        cx.notify();
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_focus = false;
        self.overlay = Overlay::Settings;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn open_commands(&mut self, cx: &mut Context<Self>) {
        self.pending_focus = false;
        self.overlay = Overlay::Commands;
        cx.notify();
    }

    fn open_quick_open(&mut self, cx: &mut Context<Self>) {
        if self.workspace.is_none() {
            self.set_notice("Open a folder first", false, cx);
            return;
        }
        self.pending_focus = false;
        self.overlay = Overlay::QuickOpen;
        cx.notify();
    }

    fn run_command(
        &mut self,
        value: &SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
            "view.quick_open" => self.open_quick_open(cx),
            "view.commands" => self.open_commands(cx),
            "view.sidebar" => self.set_sidebar(!self.settings.sidebar, cx),
            "view.theme" => self.toggle_theme(cx),
            "view.glass" => self.set_glass(!self.settings.glass, window, cx),
            "view.settings" => self.open_settings(window, cx),
            "app.quit" => cx.quit(),
            other => log::warn!("commands: nothing runs {other}"),
        }
    }

    fn overlay_kind(&self) -> Option<OverlayKind> {
        match &self.overlay {
            Overlay::None => None,
            Overlay::QuickOpen => Some(OverlayKind::QuickOpen),
            Overlay::Commands => Some(OverlayKind::Commands),
            Overlay::Settings => Some(OverlayKind::Settings),
            Overlay::Prompt(prompt) => Some(match prompt.kind {
                PromptKind::OpenFolder => OverlayKind::OpenFolder,
                PromptKind::SaveAs { doc, close_after } => {
                    OverlayKind::SaveAs { doc, close_after }
                }
            }),
            Overlay::CloseTab(ix) => Some(OverlayKind::CloseTab(*ix)),
        }
    }

    fn dismiss_overlay(&mut self, cx: &mut Context<Self>) {
        self.overlay = Overlay::None;
        self.pending_focus = true;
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
    // Rendering
    // ---------------------------------------------------------------------

    fn title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let titlebar_height = cx.theme().titlebar_height();
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let traffic_inset = cx.theme().traffic_light_inset();
        let glass = self.settings.glass;
        let mode = cx.theme().mode();
        let workspace = self
            .workspace
            .as_ref()
            .map(|root| folder_name(root))
            .unwrap_or_else(|| "No folder".to_string());
        let doc_title = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.title.clone())
            .unwrap_or_default();
        let this = cx.entity();

        let button = |id: &'static str, icon: IconName, tip: &'static str| {
            IconButton::new(id, icon)
                .size(ControlSize::Sm)
                .tooltip(tip)
        };

        let toggle_sidebar = {
            let this = this.clone();
            button("title-sidebar", IconName::PanelLeft, "Toggle sidebar (Ctrl/Cmd+B)")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.set_sidebar(!this.settings.sidebar, cx)
                    });
                })
        };
        let quick_open = {
            let this = this.clone();
            button("title-quick-open", IconName::Search, "Quick open (Ctrl/Cmd+P)")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_quick_open(cx));
                })
        };
        let commands = {
            let this = this.clone();
            button("title-commands", IconName::Command, "Commands (Ctrl/Cmd+Shift+P)")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_commands(cx));
                })
        };
        let theme_button = {
            let this = this.clone();
            let icon = if mode == Mode::Dark {
                IconName::Sun
            } else {
                IconName::Moon
            };
            button("title-theme", icon, "Toggle theme").on_click(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.toggle_theme(cx));
            })
        };
        let glass_button = {
            let this = this.clone();
            button("title-glass", IconName::Layers, "Toggle glass").on_click(
                move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        this.set_glass(!this.settings.glass, window, cx)
                    });
                },
            )
        };
        let settings = {
            let this = this.clone();
            button("title-settings", IconName::Settings, "Settings").on_click(
                move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_settings(window, cx));
                },
            )
        };

        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(Icon::new(IconName::Code).size(IconSize::Sm).color(colors.fg))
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
            .child(toggle_sidebar)
            .child(brand);
        let middle = div()
            .flex_1()
            .min_w_0()
            .flex()
            .justify_center()
            .child(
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
            .child(quick_open)
            .child(commands)
            .child(theme_button)
            .child(glass_button)
            .child(settings)
            .children((!cfg!(target_os = "macos")).then(|| WindowControls::new("window-controls")));

        let background = if glass {
            colors.glass
        } else {
            colors.bg
        };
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
        let background = if self.settings.glass {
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
            .unwrap_or_else(|| "No folder".to_string());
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
                    .child("EXPLORER"),
            )
            .child({
                let new_file = {
                    let this = this.clone();
                    IconButton::new("explorer-new", IconName::FilePlus)
                        .size(ControlSize::Sm)
                        .tooltip("New file")
                        .on_click(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.new_file(window, cx));
                        })
                };
                let open_folder = {
                    let this = this.clone();
                    IconButton::new("explorer-open", IconName::FolderOpen)
                        .size(ControlSize::Sm)
                        .tooltip("Open folder")
                        .on_click(move |_, window, cx| {
                            let _ = this
                                .update(cx, |this, cx| this.open_folder_prompt(window, cx));
                        })
                };
                let refresh = {
                    let this = this.clone();
                    IconButton::new("explorer-refresh", IconName::RefreshCw)
                        .size(ControlSize::Sm)
                        .tooltip("Refresh")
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
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.prevent_default()
                    })
                    .on_click(move |_, window, cx| {
                        let path = path.clone();
                        let _ = this
                            .update(cx, |this, cx| this.tree_click(path, is_dir, window, cx));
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
                        .child("No folder open"),
                )
                .child({
                    let this = this.clone();
                    Button::new("explorer-open-folder", "Open folder")
                        .size(ControlSize::Sm)
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            let _ = this
                                .update(cx, |this, cx| this.open_folder_prompt(window, cx));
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
                .tooltip("Open folder")
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                })
        };
        let search = {
            let this = this.clone();
            IconButton::new("rail-search", IconName::Search)
                .size(ControlSize::Sm)
                .tooltip("Quick open")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.open_quick_open(cx));
                })
        };
        let settings = {
            let this = this.clone();
            IconButton::new("rail-settings", IconName::Settings)
                .size(ControlSize::Sm)
                .tooltip("Settings")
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
            .child(Icon::new(IconName::Code).size(IconSize::Sm).color(colors.accent))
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
            .on_empty(on_empty);
        let editor = self
            .active
            .and_then(|ix| self.docs.get(ix))
            .map(|doc| doc.editor.clone());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(tabs)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .children(editor),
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
            .unwrap_or_else(|| "No folder open".to_string());
        let this = cx.entity();
        let open = {
            let this = this.clone();
            Button::new("welcome-open", "Open folder")
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.open_folder_prompt(window, cx));
                })
        };
        let new_file = {
            let this = this.clone();
            Button::new("welcome-new", "New file")
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.new_file(window, cx));
                })
        };
        let commands = {
            let this = this.clone();
            Button::new("welcome-commands", "Commands")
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
            Button::new("welcome-recent", "Reopen last folder")
                .variant(ButtonVariant::Link)
                .on_click(move |_, _, cx| {
                    let path = path.clone();
                    let folder = folder.clone();
                    let _ = this.update(cx, |this, cx| {
                        this.load_workspace(path.clone(), false, cx);
                        log::info!("workspace: reopened {folder}");
                    });
                })
        });
        let hint_keys = if cfg!(target_os = "macos") {
            "Cmd+P quick open  ·  Cmd+Shift+P commands  ·  Cmd+S save"
        } else {
            "Ctrl+P quick open  ·  Ctrl+Shift+P commands  ·  Ctrl+S save"
        };
        let background = if self.settings.glass {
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
                    .child("A quiet, fast editor for code and text."),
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
            .unwrap_or_else(|| "No folder".to_string());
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
                    .tooltip("Workspace"),
            )
            .left(
                StatusBarItem::new("status-files")
                    .icon(IconName::FileText)
                    .label(format!("{} files", self.files.len()))
                    .tooltip("Files in the workspace"),
            )
            .right(
                StatusBarItem::new("status-language")
                    .icon(IconName::Code)
                    .label(language)
                    .tooltip("Language"),
            )
            .right(
                StatusBarItem::new("status-position")
                    .label(format!("Ln {line}, Col {column}"))
                    .tooltip("Cursor position"),
            )
            .right(
                StatusBarItem::new("status-encoding")
                    .label("UTF-8")
                    .tooltip("Encoding"),
            )
            .right(
                StatusBarItem::new("status-ending")
                    .label("LF")
                    .tooltip("Line ending"),
            );
        if dirty {
            bar = bar.right(
                StatusBarItem::new("status-dirty")
                    .icon(IconName::Circle)
                    .label("Unsaved")
                    .tooltip("Unsaved changes"),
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
            OverlayKind::Settings => self.settings_overlay(cx),
            OverlayKind::OpenFolder | OverlayKind::SaveAs { .. } => self.prompt_overlay(cx),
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
            "File",
            [
                Command::new("file.new", "New file")
                    .icon(IconName::FilePlus)
                    .keys(key("n")),
                Command::new("file.open_folder", "Open folder…")
                    .icon(IconName::FolderOpen)
                    .keys(key("o")),
                Command::new("file.save", "Save")
                    .icon(IconName::Save)
                    .keys(key("s")),
                Command::new("file.save_as", "Save as…")
                    .icon(IconName::Save)
                    .keys(if mac {
                        SharedString::from("cmd-shift-s")
                    } else {
                        SharedString::from("ctrl-shift-s")
                    }),
                Command::new("file.close", "Close tab")
                    .icon(IconName::X)
                    .keys(key("w")),
            ],
        )
        .group(
            "View",
            [
                Command::new("view.quick_open", "Quick open…")
                    .icon(IconName::Search)
                    .keys(key("p")),
                Command::new("view.commands", "Commands…")
                    .icon(IconName::Command)
                    .keys(if mac {
                        SharedString::from("cmd-shift-p")
                    } else {
                        SharedString::from("ctrl-shift-p")
                    }),
                Command::new("view.sidebar", "Toggle sidebar")
                    .icon(IconName::PanelLeft)
                    .keys(key("b")),
                Command::new("view.theme", "Toggle theme")
                    .icon(IconName::Sun)
                    .keys(if mac {
                        SharedString::from("cmd-shift-l")
                    } else {
                        SharedString::from("ctrl-shift-l")
                    }),
                Command::new("view.glass", "Toggle glass")
                    .icon(IconName::Layers)
                    .keys(if mac {
                        SharedString::from("cmd-shift-g")
                    } else {
                        SharedString::from("ctrl-shift-g")
                    }),
                Command::new("view.settings", "Settings")
                    .icon(IconName::Settings)
                    .keys(if mac {
                        SharedString::from("cmd-,")
                    } else {
                        SharedString::from("ctrl-,")
                    }),
            ],
        )
        .group(
            "App",
            [Command::new("app.quit", "Quit ElyCode")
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

    fn settings_overlay(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let shadow = theme.elevation(Elevation::Modal);
        let radius = theme.radius(Radius::Xl);
        let text_xs = theme.text_size(TextSize::Xs);
        let text_sm = theme.text_size(TextSize::Sm);
        let mono = theme.mono_family.clone();
        let this = cx.entity();
        let close = {
            let this = this.clone();
            IconButton::new("settings-close", IconName::X)
                .size(ControlSize::Sm)
                .tooltip("Close")
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let choice = |id: &'static str,
                      label: &'static str,
                      value: ThemeChoice,
                      selected: bool,
                      this: Entity<ElyCodeApp>| {
            Button::new(id, label)
                .size(ControlSize::Sm)
                .variant(if selected {
                    ButtonVariant::Subtle
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, window, cx| {
                    let _ = this
                        .update(cx, |this, cx| this.set_theme(value, window, cx));
                })
        };
        let theme_controls = div()
            .flex()
            .gap_1()
            .child(choice(
                "theme-light",
                "Light",
                ThemeChoice::Light,
                self.settings.theme == ThemeChoice::Light,
                this.clone(),
            ))
            .child(choice(
                "theme-dark",
                "Dark",
                ThemeChoice::Dark,
                self.settings.theme == ThemeChoice::Dark,
                this.clone(),
            ))
            .child(choice(
                "theme-system",
                "System",
                ThemeChoice::System,
                self.settings.theme == ThemeChoice::System,
                this.clone(),
            ));
        let glass_on = {
            let this = this.clone();
            Button::new("glass-on", "On")
                .size(ControlSize::Sm)
                .variant(if self.settings.glass {
                    ButtonVariant::Subtle
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_glass(true, window, cx));
                })
        };
        let glass_off = {
            let this = this.clone();
            Button::new("glass-off", "Off")
                .size(ControlSize::Sm)
                .variant(if self.settings.glass {
                    ButtonVariant::Ghost
                } else {
                    ButtonVariant::Subtle
                })
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.set_glass(false, window, cx));
                })
        };
        let sidebar_on = {
            let this = this.clone();
            Button::new("sidebar-on", "On")
                .size(ControlSize::Sm)
                .variant(if self.settings.sidebar {
                    ButtonVariant::Subtle
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_sidebar(true, cx));
                })
        };
        let sidebar_off = {
            let this = this.clone();
            Button::new("sidebar-off", "Off")
                .size(ControlSize::Sm)
                .variant(if self.settings.sidebar {
                    ButtonVariant::Ghost
                } else {
                    ButtonVariant::Subtle
                })
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.set_sidebar(false, cx));
                })
        };
        let scale_down = {
            let this = this.clone();
            Button::new("scale-down", "−")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.change_scale(-0.1, cx));
                })
        };
        let scale_up = {
            let this = this.clone();
            Button::new("scale-up", "+")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.change_scale(0.1, cx));
                })
        };
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    div()
                        .text_size(text_sm)
                        .text_color(colors.fg_muted)
                        .child(label),
                )
                .child(control)
        };
        let config = settings::config_path()
            .map(|path| path.to_string_lossy().to_string())
            .unwrap_or_else(|| "this platform names no config folder".to_string());
        let card = div()
            .w(px(560.0))
            .flex()
            .flex_col()
            .gap_4()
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
                            .child("Settings"),
                    )
                    .child(close),
            )
            .child(row(
                "Theme",
                div()
                    .flex()
                    .gap_1()
                    .child(theme_controls)
                    .into_any_element(),
            ))
            .child(row(
                "Glass",
                div()
                    .flex()
                    .gap_1()
                    .child(glass_on)
                    .child(glass_off)
                    .into_any_element(),
            ))
            .child(row(
                "Sidebar",
                div()
                    .flex()
                    .gap_1()
                    .child(sidebar_on)
                    .child(sidebar_off)
                    .into_any_element(),
            ))
            .child(row(
                "Editor scale",
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(scale_down)
                    .child(
                        div()
                            .min_w(px(48.0))
                            .text_size(text_sm)
                            .text_color(colors.fg_muted)
                            .child(format!("{:.0}%", self.settings.editor_scale * 100.0)),
                    )
                    .child(scale_up)
                    .into_any_element(),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("Settings file"),
                    )
                    .child(
                        div()
                            .font_family(mono)
                            .text_size(text_xs)
                            .text_color(colors.fg_muted)
                            .child(config),
                    ),
            );
        let dismiss = cx.entity();
        Backdrop::new("settings-scrim")
            .on_dismiss(move |_window, cx| {
                let _ = dismiss.update(cx, |this, cx| this.dismiss_overlay(cx));
            })
            .child(card)
            .into_any_element()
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
            PromptKind::OpenFolder => (
                "Open folder",
                "A path on this machine. Relative paths resolve from the current folder.",
            ),
            PromptKind::SaveAs { .. } => (
                "Save as",
                "Relative paths resolve from the workspace. Missing folders are created.",
            ),
        };
        let this = cx.entity();
        let cancel = {
            let this = this.clone();
            Button::new("prompt-cancel", "Cancel")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |this, cx| this.dismiss_overlay(cx));
                })
        };
        let confirm = {
            let this = this.clone();
            let input = input.clone();
            Button::new("prompt-confirm", "Confirm")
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
            Button::new("close-save", "Save")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.save_then_close(ix, window, cx));
                })
        };
        let discard = {
            let this = this.clone();
            Button::new("close-discard", "Discard")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Danger)
                .on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.close_now(ix, Some(window), cx));
                })
        };
        let cancel = {
            let this = this.clone();
            Button::new("close-cancel", "Cancel")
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
                    .child(format!("Save changes to {title}?")),
            )
            .child(
                div()
                    .text_size(text_sm)
                    .text_color(colors.fg_muted)
                    .child("Your changes will be lost if you close without saving."),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("Untitled documents ask for a path first."),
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
        let colors = cx.theme().colors.clone();
        let font = cx.theme().font_family.clone();
        let base = cx.theme().text_size(TextSize::Base);
        let glass = self.settings.glass;
        let title = match self.active.and_then(|ix| self.docs.get(ix)) {
            Some(doc) if doc.dirty => format!("• {} — {TITLE}", doc.title),
            Some(doc) => format!("{} — {TITLE}", doc.title),
            None => TITLE.to_string(),
        };
        if window.window_title() != title.as_str() {
            window.set_window_title(title.as_str());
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
        if glass {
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
        let overlays = self.overlay_element(cx);

        div()
            .id("elycode-root")
            .relative()
            .size_full()
            .key_context(CONTEXT)
            .font_family(font)
            .text_size(base)
            .text_color(colors.fg)
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                this.save_active(window, cx)
            }))
            .on_action(cx.listener(|this, _: &SaveFileAs, window, cx| {
                this.save_as_active(window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewFile, window, cx| {
                this.new_file(window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| {
                this.open_folder_prompt(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(ix) = this.active {
                    this.request_close(ix, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.set_sidebar(!this.settings.sidebar, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| {
                this.toggle_theme(cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleGlass, window, cx| {
                this.set_glass(!this.settings.glass, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.open_settings(window, cx)
            }))
            .on_action(cx.listener(|this, _: &QuickOpenPanel, _, cx| {
                this.open_quick_open(cx)
            }))
            .on_action(cx.listener(|this, _: &CommandPalettePanel, _, cx| {
                this.open_commands(cx)
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !matches!(&this.overlay, Overlay::None) {
                    this.overlay = Overlay::None;
                    this.pending_focus = true;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(
                FocusScope::new(&self.focus)
                    .root()
                    .size_full()
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .child(frame)
                            .children(overlays),
                    ),
            )
    }
}

/// The name at the end of `path`, or the whole path when it has none.
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

/// The language the status bar names for `path`.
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

/// Colors for text an extension gave no language: none, as prose reads.
fn no_highlights(_: &str, _: &App) -> Vec<(Range<usize>, Highlight)> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{extension_is, language_label};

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
}
