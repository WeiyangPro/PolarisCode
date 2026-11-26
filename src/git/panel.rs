//! 资源管理器 Git 标签页的面板：仓库状态、变更、提交、最近提交和差异。
//!
//! 面板只负责展示和发起操作，实际 git 命令在父模块中执行。读取和操作都在
//! 后台线程进行，完成后回到主线程更新状态。

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
};

use ely_gpui_component::{
    feedback::Alert,
    forms::TextInput,
    git::{
        ChangeAction, ChangeSection, Changed, ChangesList, Commit, CommitInput, CommitList,
        DiffLayout, DiffViewer, Stretch,
    },
    lists::GitStatus,
    overlays::{ConfirmDialog, Dialog},
    primitives::{Icon, IconName, Severity},
    theme::{ActiveTheme, TextSize},
    typography::{Caption, Ellipsis},
};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, SharedString, Task, Window, div, prelude::*, px,
};

use super::{Change, Repo};

/// 最多显示的最近提交数。
const RECENT: usize = 50;
/// 每个区段最多显示的文件数，避免超长列表阻塞渲染。
const LISTED: usize = 500;

/// 当前仓库读取状态。
enum State {
    Reading,
    Outside,
    Failed(SharedString),
    Read(Repo, Rc<Vec<Commit>>),
}

/// 一个打开的差异。
struct Diff {
    change: Change,
    section: ChangeSection,
    lines: Result<Rc<Vec<Stretch>>, SharedString>,
}

/// 仓库状态变化后通知外部刷新文件树。
pub struct Acted;

pub struct GitPanel {
    folder: PathBuf,
    state: State,
    error: Option<(SharedString, SharedString)>,
    subject: Entity<TextInput>,
    body: Entity<TextInput>,
    amend: bool,
    diff: Option<Diff>,
    layout: DiffLayout,
    discarding: Option<(Change, ChangeSection)>,
    /// 相对仓库顶层的变更标记，使用 `/` 分隔，避免 Windows 路径分隔符差异。
    marks: HashMap<String, GitStatus>,
    /// 未跟踪文件夹，用来给其中的子项也显示 U 标记。
    untracked_dirs: HashSet<String>,
    reading: Task<()>,
    opening: Task<()>,
    acting: Task<()>,
}

impl EventEmitter<Acted> for GitPanel {}

impl GitPanel {
    /// 创建一个读取 `folder` 的面板。
    pub fn new(folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subject = cx.new(|cx| TextInput::new(window, cx).placeholder("提交说明"));
        let body = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line(3, 6)
                .placeholder("详细说明（可选）")
        });
        let mut panel = Self {
            folder,
            state: State::Reading,
            error: None,
            subject,
            body,
            amend: false,
            diff: None,
            layout: DiffLayout::Unified,
            discarding: None,
            marks: HashMap::new(),
            untracked_dirs: HashSet::new(),
            reading: Task::ready(()),
            opening: Task::ready(()),
            acting: Task::ready(()),
        };
        panel.read(cx);
        panel
    }

    /// 重新读取仓库。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
    }

    /// 仓库顶层的 `path` 变更标记；未跟踪文件夹中的文件也会标为未跟踪。
    pub fn mark(&self, path: &Path) -> Option<GitStatus> {
        let repo = self.current()?;
        let key = crate::files::relative_path(&repo.top, path);
        if let Some(status) = self.marks.get(&key) {
            return Some(*status);
        }
        let mut at = key.as_str();
        while let Some((parent, _)) = at.rsplit_once('/') {
            if self.untracked_dirs.contains(parent) {
                return Some(GitStatus::Untracked);
            }
            at = parent;
        }
        None
    }

    /// 关闭差异/丢弃确认，避免折叠侧栏后浮层仍占着焦点。
    pub fn close_overlays(&mut self, cx: &mut Context<Self>) {
        if self.diff.take().is_some() || self.discarding.take().is_some() {
            cx.notify();
        }
    }

    fn current(&self) -> Option<&Repo> {
        match &self.state {
            State::Read(repo, _) => Some(repo),
            _ => None,
        }
    }

    /// 在后台读取仓库和最近提交。
    fn read(&mut self, cx: &mut Context<Self>) {
        let folder = self.folder.clone();
        let read = cx.background_spawn(async move {
            let Some(repo) = super::repo(&folder)? else {
                return Ok(None);
            };
            let commits = match repo.commit {
                Some(_) => super::log(&repo.top, RECENT)?,
                None => Vec::new(),
            };
            anyhow::Ok(Some((repo, commits)))
        });
        self.reading = cx.spawn(async move |panel, cx| {
            let read = read.await;
            panel.update(cx, |panel, cx| panel.store(read, cx)).ok();
        });
    }

    fn store(&mut self, read: anyhow::Result<Option<(Repo, Vec<Commit>)>>, cx: &mut Context<Self>) {
        let next = match read {
            Ok(Some((repo, commits))) => State::Read(repo, Rc::new(commits)),
            Ok(None) => State::Outside,
            Err(error) => {
                log::error!("Git 面板：{} 读取失败：{error:#}", self.folder.display());
                State::Failed(format!("{error:#}").into())
            }
        };
        self.state = next;
        self.marks.clear();
        self.untracked_dirs.clear();
        if let State::Read(repo, _) = &self.state {
            for (section, changes) in [
                (ChangeSection::Conflicted, &repo.conflicted),
                (ChangeSection::Staged, &repo.staged),
                (ChangeSection::Unstaged, &repo.unstaged),
                (ChangeSection::Untracked, &repo.untracked),
            ] {
                for change in changes {
                    let mut key = change.path.to_string_lossy().replace('\\', "/");
                    let is_dir = key.ends_with('/');
                    key = key.trim_end_matches('/').to_string();
                    if !key.is_empty() {
                        self.marks.insert(key.clone(), change.status);
                        if section == ChangeSection::Untracked && is_dir {
                            self.untracked_dirs.insert(key);
                        }
                    }
                }
            }
        }
        cx.notify();
    }

    /// 在后台执行一个操作，完成后重新读取并通知外部。
    fn act(
        &mut self,
        failure: &'static str,
        top: PathBuf,
        work: impl FnOnce(&Path) -> anyhow::Result<()> + Send + 'static,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        let before = std::mem::replace(&mut self.acting, Task::ready(()));
        self.acting = cx.spawn(async move |panel, cx| {
            before.await;
            let done = cx.background_spawn(async move { work(&top) }).await;
            let done = panel.update(cx, |panel, cx| {
                match done {
                    Ok(()) => then(panel, cx),
                    Err(error) => {
                        log::error!("Git 面板：{failure}：{error:#}");
                        panel.error = Some((failure.into(), format!("{error:#}").into()));
                    }
                }
                panel.read(cx);
                cx.emit(Acted);
                cx.notify();
            });
            let _ = done;
        });
        cx.notify();
    }

    fn listed(repo: &Repo, section: ChangeSection) -> &[Change] {
        match section {
            ChangeSection::Conflicted => &repo.conflicted,
            ChangeSection::Staged => &repo.staged,
            ChangeSection::Unstaged => &repo.unstaged,
            ChangeSection::Untracked => &repo.untracked,
            ChangeSection::Ignored => &[],
        }
    }

    fn row_action(
        &mut self,
        row: &SharedString,
        section: ChangeSection,
        action: ChangeAction,
        cx: &mut Context<Self>,
    ) {
        let Some(repo) = self.current() else {
            return;
        };
        let found = Self::listed(repo, section)
            .iter()
            .find(|change| shown(&change.path) == row.clone())
            .cloned();
        let (Some(change), top) = (found, repo.top.clone()) else {
            log::warn!("Git 面板：{row} 已不在 {section:?} 中");
            return;
        };
        match action {
            ChangeAction::Stage => {
                let changes = vec![change];
                self.act(
                    "无法暂存",
                    top,
                    move |top| super::stage(top, &changes),
                    |_, _| {},
                    cx,
                )
            }
            ChangeAction::Unstage => {
                let changes = vec![change];
                self.act(
                    "无法取消暂存",
                    top,
                    move |top| super::unstage(top, &changes),
                    |_, _| {},
                    cx,
                )
            }
            ChangeAction::Discard => {
                self.diff = None;
                self.discarding = Some((change, section));
                cx.notify();
            }
            ChangeAction::Open => self.open(top, change, section, cx),
        }
    }

    fn all(&mut self, stage: bool, cx: &mut Context<Self>) {
        let Some(repo) = self.current() else {
            return;
        };
        let top = repo.top.clone();
        if stage {
            let changes = repo.unstaged.clone();
            self.act(
                "无法暂存全部",
                top,
                move |top| super::stage(top, &changes),
                |_, _| {},
                cx,
            );
        } else {
            let changes = repo.staged.clone();
            self.act(
                "无法取消暂存全部",
                top,
                move |top| super::unstage(top, &changes),
                |_, _| {},
                cx,
            );
        }
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.current() else {
            return;
        };
        let top = repo.top.clone();
        let subject = self.subject.read(cx).text().to_string();
        let body = self.body.read(cx).text().to_string();
        let message = if body.trim().is_empty() {
            subject.trim().to_string()
        } else {
            format!("{}\n\n{body}", subject.trim())
        };
        let amend = self.amend;
        let committed = top.clone();
        let then = move |panel: &mut Self, cx: &mut Context<Self>| {
            // 只在仍然显示同一个仓库时清空输入，避免覆盖用户新输入。
            if panel.current().is_none_or(|repo| repo.top != committed) {
                return;
            }
            for (input, text) in [(&panel.subject, subject), (&panel.body, body)] {
                if input.read(cx).text() == text {
                    input.update(cx, |input, cx| input.set_text("", cx));
                }
            }
            if panel.amend == amend {
                panel.amend = false;
            }
        };
        self.act(
            "提交失败",
            top,
            move |top| super::commit(top, &message, amend),
            then,
            cx,
        );
    }

    fn discard(&mut self, change: Change, section: ChangeSection, cx: &mut Context<Self>) {
        let Some(repo) = self.current() else {
            return;
        };
        let top = repo.top.clone();
        self.act(
            "丢弃修改失败",
            top,
            move |top| super::discard(top, &change, section),
            |_, _| {},
            cx,
        );
    }

    fn open(
        &mut self,
        top: PathBuf,
        change: Change,
        section: ChangeSection,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.discarding = None;
        if section == ChangeSection::Untracked && is_folder(&change.path) {
            self.opening = Task::ready(());
            self.diff = Some(Diff {
                change,
                section,
                lines: Err("未跟踪文件夹没有行级差异".into()),
            });
            cx.notify();
            return;
        }
        let asked = change.clone();
        let read = cx.background_spawn(async move { super::diff(&top, &asked, section) });
        self.opening = cx.spawn(async move |panel, cx| {
            let read = read.await;
            let shown = panel.update(cx, |panel, cx| {
                let lines = match read {
                    Ok(Some(lines)) if lines.is_empty() => Err("这个文件没有差异行".into()),
                    Ok(Some(lines)) => Ok(Rc::new(lines)),
                    Ok(None) => Err("二进制文件没有可显示的差异".into()),
                    Err(error) => {
                        log::error!("Git 面板：读取差异失败：{error:#}");
                        panel.error = Some(("读取差异失败".into(), format!("{error:#}").into()));
                        cx.notify();
                        return;
                    }
                };
                panel.diff = Some(Diff {
                    change,
                    section,
                    lines,
                });
                cx.notify();
            });
            let _ = shown;
        });
    }
}

/// 列表里显示的文件名：去掉文件夹尾部斜杠，统一用 `/`。
fn shown(path: &Path) -> SharedString {
    let text = path
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    text.into()
}

fn is_folder(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b"/")
}

fn rows(changes: &[Change]) -> Vec<Changed> {
    changes
        .iter()
        .take(LISTED)
        .map(|change| Changed {
            path: shown(&change.path),
            status: change.status,
            lines: None,
        })
        .collect()
}

fn head(repo: &Repo) -> (IconName, String) {
    match (&repo.branch, &repo.commit) {
        (Some(branch), _) => (IconName::GitBranch, branch.clone()),
        (None, Some(commit)) => (
            IconName::GitCommitHorizontal,
            commit.chars().take(7).collect(),
        ),
        (None, None) => (IconName::GitCommitHorizontal, "HEAD".to_string()),
    }
}

impl GitPanel {
    fn diff_dialog(&self, cx: &Context<Self>) -> Option<Dialog> {
        let diff = self.diff.as_ref()?;
        let path = shown(&diff.change.path);
        let (close, pick) = (cx.entity(), cx.entity());
        let title = match diff.section {
            ChangeSection::Staged => "已暂存的差异",
            ChangeSection::Unstaged => "未暂存的差异",
            ChangeSection::Untracked => "未跟踪文件的差异",
            ChangeSection::Conflicted => "冲突差异",
            ChangeSection::Ignored => "已忽略",
        };
        let dialog = Dialog::new("git-diff", title, move |_, cx| {
            close.update(cx, |panel, cx| {
                panel.diff = None;
                cx.notify();
            })
        })
        .fullscreen();
        Some(match &diff.lines {
            Ok(lines) => dialog.child(
                DiffViewer::from_stretches("git-diff-lines", path, lines.clone())
                    .layout(self.layout)
                    .on_layout(move |layout, _, cx| {
                        pick.update(cx, |panel, cx| {
                            panel.layout = layout;
                            cx.notify();
                        })
                    }),
            ),
            Err(note) => dialog.child(path).child(Caption::new(note.clone())),
        })
    }

    fn discard_dialog(&self, cx: &Context<Self>) -> Option<ConfirmDialog> {
        let (change, section) = self.discarding.clone()?;
        let (close, confirm) = (cx.entity(), cx.entity());
        let path = shown(&change.path);
        let title = format!("丢弃对 {path} 的修改？");
        let cost = match (section, change.status) {
            (ChangeSection::Untracked, _) => "这个文件会从磁盘移除。",
            (_, GitStatus::Added | GitStatus::Renamed) => "这个新增文件会从磁盘移除。",
            _ => "这些修改无法恢复。",
        };
        let dialog = ConfirmDialog::new("git-discard", title, cost, move |_, cx| {
            close.update(cx, |panel, cx| {
                panel.discarding = None;
                cx.notify();
            })
        });
        let confirmed = {
            let change = change.clone();
            move |_: &mut Window, cx: &mut App| {
                let change = change.clone();
                confirm.update(cx, |panel, cx| panel.discard(change, section, cx));
            }
        };
        Some(dialog.confirm("丢弃").destructive().on_confirm(confirmed))
    }
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().size_full().flex().flex_col().gap_2().p_2();
        let (repo, commits) = match &self.state {
            State::Reading => {
                return root.child(
                    Caption::new("正在读取 Git 仓库…").text_color(cx.theme().colors.fg_subtle),
                );
            }
            State::Outside => {
                return root.child(Caption::new(
                    "当前文件夹不是 Git 仓库。打开一个仓库后，这里会显示源代码管理。",
                ));
            }
            State::Failed(error) => {
                return root.child(
                    Alert::new("git-state-failed", Severity::Danger, "Git 仓库读取失败")
                        .body(error.clone()),
                );
            }
            State::Read(repo, commits) => (repo, commits.clone()),
        };
        let theme = cx.theme();
        let (icon, branch_name) = head(repo);
        let branch = div()
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .text_size(theme.text_size(TextSize::Sm))
            .font_weight(gpui::FontWeight::MEDIUM)
            .child(Icon::new(icon).color(theme.colors.fg_muted))
            .child(div().min_w_0().child(Ellipsis::new(branch_name.clone())));
        let error = self.error.as_ref().map(|(title, detail)| {
            let dismiss = cx.entity();
            Alert::new("git-error", Severity::Danger, title.clone())
                .body(detail.clone())
                .on_dismiss(move |_, cx| {
                    dismiss.update(cx, |panel, cx| {
                        panel.error = None;
                        cx.notify();
                    })
                })
        });
        let (act, all, flip, commit) = (cx.entity(), cx.entity(), cx.entity(), cx.entity());
        let selected = self
            .diff
            .as_ref()
            .map(|diff| (diff.section, shown(&diff.change.path)));
        let mut changes = ChangesList::new("git-changes", rows(&repo.staged), rows(&repo.unstaged))
            .conflicted(rows(&repo.conflicted))
            .untracked(rows(&repo.untracked))
            .on_action(move |row, section, action, _, cx| {
                act.update(cx, |panel, cx| panel.row_action(row, section, action, cx))
            })
            .on_all(move |stage, _, cx| all.update(cx, |panel, cx| panel.all(stage, cx)));
        if let Some((section, path)) = selected {
            changes = changes.selected(section, path);
        }
        let staged = repo.staged.len();
        let message =
            CommitInput::new("git-commit", &self.subject, &self.body, branch_name, staged)
                .amend(self.amend)
                .on_amend(move |on, _, cx| {
                    flip.update(cx, |panel, cx| {
                        panel.amend = on;
                        cx.notify();
                    })
                })
                .on_commit(move |_, cx| commit.update(cx, |panel, cx| panel.commit(cx)));
        let recent = (!commits.is_empty()).then(|| {
            div()
                .flex_none()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .px_1()
                        .text_size(theme.text_size(TextSize::Xs))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.colors.fg_muted)
                        .child("最近提交"),
                )
                .child(
                    div()
                        .h(px(180.0))
                        .child(CommitList::new("git-commits", commits)),
                )
        });
        root.child(branch)
            .children(error)
            .child(
                div()
                    .id("git-changes-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(changes),
            )
            .child(message)
            .children(recent)
            .children(self.diff_dialog(cx))
            .children(self.discard_dialog(cx))
    }
}
