//! 使用系统 `git` 命令读取仓库状态、暂存、提交、丢弃修改和查看差异。
//!
//! 这里不链接 libgit2，也不要求用户安装额外库：只要 `git` 在 PATH 上即可。
//! 所有命令都使用英文输出、字面量 pathspec 和 NUL 分隔，避免被用户的
//! git 配置或带空格的文件名干扰。

use std::{
    ffi::OsStr,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use anyhow::{Context as _, anyhow, bail, ensure};
use ely_gpui_component::{
    git::{ChangeSection, Commit},
    lists::GitStatus,
};

mod diff;
pub mod panel;

pub use diff::diff;

/// 防止 Windows 为每次 git 调用弹出控制台窗口。
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 把参数拼成一行，用于错误和日志。
fn line<A: AsRef<OsStr>>(args: &[A]) -> String {
    args.iter()
        .map(|arg| arg.as_ref().to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

/// 在 `folder` 中运行 git；`input` 通过 stdin 传入。
fn git<A: AsRef<OsStr>>(folder: &Path, args: &[A], input: &[u8]) -> anyhow::Result<Output> {
    let named = || format!("git：在 {} 运行 `git {}`", folder.display(), line(args));
    let mut command = Command::new("git");
    command.arg("-C").arg(folder);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    let mut child = command
        .args(["--no-optional-locks", "--literal-pathspecs"])
        .args(args)
        .env("LC_ALL", "C")
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("{} 未能启动", named()))?;
    let wrote = child
        .stdin
        .take()
        .map_or(Ok(()), |mut stdin| stdin.write_all(input));
    let output = child
        .wait_with_output()
        .with_context(|| format!("{} 未能结束", named()))?;
    if output.status.success() {
        wrote.with_context(|| format!("{} 没有接收输入", named()))?;
    }
    Ok(output)
}

/// git 的错误，否则输出，否则退出码。
fn said(output: &Output) -> String {
    [&output.stderr, &output.stdout]
        .into_iter()
        .map(|text| String::from_utf8_lossy(text).trim().to_string())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| output.status.to_string())
}

/// git 成功但打出的警告。
fn warnings<A: AsRef<OsStr>>(folder: &Path, args: &[A], output: &Output) {
    let warned = String::from_utf8_lossy(&output.stderr);
    if !warned.trim().is_empty() {
        log::warn!(
            "git：在 {} 运行 `git {}` 警告：{}",
            folder.display(),
            line(args),
            warned.trim()
        );
    }
}

/// 运行 git 并返回 stdout；失败时错误包含 git 的原话。
fn run<A: AsRef<OsStr>>(folder: &Path, args: &[A], input: &[u8]) -> anyhow::Result<Vec<u8>> {
    let output = git(folder, args, input)?;
    ensure!(
        output.status.success(),
        "git：在 {} 运行 `git {}` 失败：{}",
        folder.display(),
        line(args),
        said(&output)
    );
    warnings(folder, args, &output);
    Ok(output.stdout)
}

/// git 输出的路径字节；非 Unix 上按 UTF-8 解析。
fn path_of(bytes: &[u8]) -> anyhow::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let text = std::str::from_utf8(bytes).with_context(|| {
            format!("git：路径 {:?} 不是 UTF-8", String::from_utf8_lossy(bytes))
        })?;
        Ok(PathBuf::from(text))
    }
}

/// 一条 porcelain v2 记录。
struct Record {
    x: u8,
    y: u8,
    path: Vec<u8>,
    from: Option<Vec<u8>>,
}

/// HEAD 的分支与提交。
#[derive(Default)]
struct Head {
    branch: Option<String>,
    commit: Option<String>,
}

/// 解析 `git status --porcelain=v2 --branch -z`。
fn parse(out: &[u8]) -> anyhow::Result<(Head, Vec<Record>)> {
    let mut fields = out
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty());
    let (mut head, mut records) = (Head::default(), Vec::new());
    while let Some(field) = fields.next() {
        let malformed = || {
            anyhow!(
                "git：status 记录 {:?} 格式不正确",
                String::from_utf8_lossy(field)
            )
        };
        let mut words = field.splitn(2, |&byte| byte == b' ');
        let (Some(kind), Some(rest)) = (words.next(), words.next()) else {
            return Err(malformed());
        };
        let count = match kind {
            b"#" => {
                match String::from_utf8_lossy(rest).split_once(' ') {
                    Some(("branch.oid", oid)) => {
                        head.commit = (oid != "(initial)").then(|| oid.into())
                    }
                    Some(("branch.head", name)) => {
                        head.branch = (name != "(detached)").then(|| name.into())
                    }
                    _ => {}
                }
                continue;
            }
            b"?" => 0,
            b"1" => 7,
            b"2" => 8,
            b"u" => 9,
            _ => return Err(malformed()),
        };
        let parts: Vec<&[u8]> = rest.splitn(count + 1, |&byte| byte == b' ').collect();
        let (codes, path) = match (kind, parts.as_slice()) {
            (b"?", [path]) => (b"??".as_slice(), *path),
            (_, [codes, .., path]) if parts.len() == count + 1 => (*codes, *path),
            _ => return Err(malformed()),
        };
        let (&[x, y], false) = (codes, path.is_empty()) else {
            return Err(malformed());
        };
        let from = match kind {
            b"2" => Some(fields.next().ok_or_else(malformed)?.to_vec()),
            _ => None,
        };
        records.push(Record {
            x,
            y,
            path: path.to_vec(),
            from,
        });
    }
    Ok((head, records))
}

/// 从 porcelain 的两个状态字符得出一个展示用状态。
fn kind(x: u8, y: u8) -> Option<GitStatus> {
    Some(match (x, y) {
        (b'?', b'?') => GitStatus::Untracked,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => GitStatus::Conflicted,
        (b'D', _) | (_, b'D') => GitStatus::Deleted,
        (b'R', _) | (_, b'R') => GitStatus::Renamed,
        (b'A' | b'C', _) | (_, b'A' | b'C') => GitStatus::Added,
        (b'M' | b'T', _) | (_, b'M' | b'T') => GitStatus::Modified,
        _ => return None,
    })
}

fn mark(record: &Record, x: u8, y: u8) -> anyhow::Result<GitStatus> {
    kind(x, y).with_context(|| {
        format!(
            "git：{} 的状态码是 {}{}",
            String::from_utf8_lossy(&record.path),
            x as char,
            y as char
        )
    })
}

/// 一个变更文件；路径相对仓库顶层。
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// 新路径。
    pub path: PathBuf,
    /// 重命名/复制前的旧路径。
    pub from: Option<PathBuf>,
    /// 状态。
    pub status: GitStatus,
}

/// Git 面板展示的仓库。
#[derive(Debug, PartialEq)]
pub struct Repo {
    /// 工作树顶层。
    pub top: PathBuf,
    /// 当前分支；分离 HEAD 时为空。
    pub branch: Option<String>,
    /// HEAD 提交；尚无提交时为空。
    pub commit: Option<String>,
    /// 冲突文件。
    pub conflicted: Vec<Change>,
    /// 已暂存文件。
    pub staged: Vec<Change>,
    /// 未暂存文件。
    pub unstaged: Vec<Change>,
    /// 未跟踪文件。
    pub untracked: Vec<Change>,
}

/// 读取 `folder` 所在工作树；不在 Git 仓库里时返回 `None`。
pub fn repo(folder: &Path) -> anyhow::Result<Option<Repo>> {
    let answer = git(folder, &["rev-parse", "--show-toplevel"], &[])?;
    if !answer.status.success() {
        let error = said(&answer);
        if error.contains("not a git repository") || error.contains("must be run in a work tree") {
            return Ok(None);
        }
        bail!("git：在 {} 运行 rev-parse 失败：{error}", folder.display());
    }
    let top = answer.stdout.strip_suffix(b"\n").with_context(|| {
        format!(
            "git：在 {} 运行 rev-parse 输出了 {:?}",
            folder.display(),
            String::from_utf8_lossy(&answer.stdout)
        )
    })?;
    let top = path_of(top)?;
    let (head, records) = parse(&run(
        &top,
        &["status", "--porcelain=v2", "--branch", "-z"],
        &[],
    )?)?;
    let mut repo = Repo {
        top,
        branch: head.branch,
        commit: head.commit,
        conflicted: Vec::new(),
        staged: Vec::new(),
        unstaged: Vec::new(),
        untracked: Vec::new(),
    };
    for record in records {
        let path = path_of(&record.path)?;
        let change = |status, from| Change {
            path: path.clone(),
            from,
            status,
        };
        match mark(&record, record.x, record.y)? {
            GitStatus::Untracked => repo.untracked.push(change(GitStatus::Untracked, None)),
            GitStatus::Conflicted => repo.conflicted.push(change(GitStatus::Conflicted, None)),
            _ => {
                if record.x != b'.' {
                    let from = match (record.x, &record.from) {
                        (b'R', Some(from)) => Some(path_of(from)?),
                        _ => None,
                    };
                    repo.staged
                        .push(change(mark(&record, record.x, b'.')?, from));
                }
                if record.y != b'.' {
                    repo.unstaged
                        .push(change(mark(&record, b'.', record.y)?, None));
                }
            }
        }
    }
    Ok(Some(repo))
}

/// 路径列表，NUL 分隔，供 git 的 `--pathspec-from-file` 使用。
fn pathspecs(changes: &[Change]) -> anyhow::Result<Vec<u8>> {
    ensure!(!changes.is_empty(), "git：没有指定文件");
    let mut out = Vec::new();
    for change in changes {
        for path in std::iter::once(&change.path).chain(&change.from) {
            out.extend_from_slice(path.as_os_str().as_encoded_bytes());
            out.push(0);
        }
    }
    Ok(out)
}

fn names(changes: &[Change]) -> String {
    let mut names: Vec<String> = changes
        .iter()
        .take(5)
        .map(|change| change.path.display().to_string())
        .collect();
    if changes.len() > names.len() {
        names.push(format!("另有 {} 个", changes.len() - names.len()));
    }
    names.join("、")
}

/// 暂存变更。
pub fn stage(top: &Path, changes: &[Change]) -> anyhow::Result<()> {
    run(
        top,
        &["add", "-A", "--pathspec-from-file=-", "--pathspec-file-nul"],
        &pathspecs(changes)?,
    )?;
    log::info!("git：已暂存 {}（{}）", names(changes), top.display());
    Ok(())
}

/// 取消暂存。
pub fn unstage(top: &Path, changes: &[Change]) -> anyhow::Result<()> {
    run(
        top,
        &[
            "reset",
            "-q",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        &pathspecs(changes)?,
    )?;
    log::info!("git：已取消暂存 {}（{}）", names(changes), top.display());
    Ok(())
}

/// 提交已暂存的内容。
pub fn commit(top: &Path, message: &str, amend: bool) -> anyhow::Result<()> {
    let args: &[&str] = if amend {
        &["commit", "-q", "--amend", "-F", "-"]
    } else {
        &["commit", "-q", "-F", "-"]
    };
    run(top, args, message.as_bytes())?;
    log::info!(
        "git：已{}提交（{}）",
        if amend { "修正" } else { "" },
        top.display()
    );
    Ok(())
}

/// 丢弃一个变更。
pub fn discard(top: &Path, change: &Change, section: ChangeSection) -> anyhow::Result<()> {
    let shown = change.path.display();
    let one = || pathspecs(std::slice::from_ref(change));
    match (section, change.status) {
        (ChangeSection::Untracked, _) => {
            let flags = ["clean", "-f", "-d", "--"].map(OsStr::new);
            let args: Vec<&OsStr> = flags.into_iter().chain([change.path.as_os_str()]).collect();
            let removed = run(top, &args, &[])?;
            ensure!(!removed.is_empty(), "git：没有删除 {shown}");
        }
        (ChangeSection::Unstaged, GitStatus::Added | GitStatus::Renamed) => {
            run(
                top,
                &[
                    "rm",
                    "-f",
                    "-q",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &one()?,
            )?;
        }
        (ChangeSection::Unstaged, _) => {
            run(
                top,
                &[
                    "restore",
                    "--worktree",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                &one()?,
            )?;
        }
        _ => bail!("git：{shown} 在 {section:?} 没有可丢弃的修改"),
    }
    log::info!("git：已丢弃 {shown}（{}）", top.display());
    Ok(())
}

/// 从 HEAD 读取最近 `count` 个提交。
pub fn log(top: &Path, count: usize) -> anyhow::Result<Vec<Commit>> {
    let count = format!("-n{count}");
    let format = "--format=%H%x00%P%x00%s%x00%an%x00%ad%x00%D";
    let args = [
        "log",
        count.as_str(),
        "-z",
        "--no-show-signature",
        "--date=short",
        format,
    ];
    let out = String::from_utf8_lossy(&run(top, &args, &[])?).to_string();
    let fields: Vec<&str> = out.split_terminator('\0').collect();
    ensure!(
        fields.len().is_multiple_of(6),
        "git：log 在 {} 输出了 {} 个字段，不是每个提交 6 个",
        top.display(),
        fields.len()
    );
    let listed = |text: &str, by: &str| -> Vec<_> {
        text.split(by)
            .filter(|part| !part.is_empty())
            .map(|part| part.to_string().into())
            .collect()
    };
    Ok(fields
        .chunks(6)
        .map(|commit| Commit {
            id: commit[0].to_string().into(),
            parents: listed(commit[1], " "),
            subject: commit[2].to_string().into(),
            author: commit[3].to_string().into(),
            when: commit[4].to_string().into(),
            refs: listed(commit[5], ", "),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::{commit, discard, kind, log, path_of, repo, stage};
    use ely_gpui_component::{git::ChangeSection, lists::GitStatus};
    use std::{
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[test]
    fn status_codes_map_to_marks() {
        assert_eq!(kind(b'?', b'?'), Some(GitStatus::Untracked));
        assert_eq!(kind(b'M', b'.'), Some(GitStatus::Modified));
        assert_eq!(kind(b'.', b'M'), Some(GitStatus::Modified));
        assert_eq!(kind(b'R', b'.'), Some(GitStatus::Renamed));
        assert_eq!(kind(b'U', b'U'), Some(GitStatus::Conflicted));
        assert_eq!(kind(b'.', b'.'), None);
    }

    #[test]
    fn paths_round_trip_utf8() {
        assert_eq!(
            path_of("src/main.rs".as_bytes()).expect("path"),
            std::path::Path::new("src/main.rs")
        );
    }

    #[test]
    fn a_repository_stages_commits_and_discards() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("polariscode-git-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("repo folder");
        let git = |args: &[&str]| {
            let done = Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .expect("git runs");
            assert!(done.success(), "git {args:?} failed");
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "user.name", "PolarisCode Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(dir.join("a.txt"), "one\n").expect("a file");

        let empty = repo(&dir).expect("a repository").expect("inside");
        assert_eq!(empty.untracked.len(), 1);
        stage(&empty.top, &empty.untracked).expect("stage");
        let staged = repo(&dir).expect("re-read").expect("inside");
        assert_eq!(staged.staged.len(), 1);
        assert_eq!(staged.staged[0].status, GitStatus::Added);
        commit(&staged.top, "first", false).expect("commit");
        let committed = repo(&dir).expect("after commit").expect("inside");
        assert!(committed.staged.is_empty() && committed.untracked.is_empty());
        assert!(!log(&committed.top, 5).expect("log").is_empty());

        std::fs::write(dir.join("a.txt"), "two\n").expect("modify");
        let changed = repo(&dir).expect("modified").expect("inside");
        assert_eq!(changed.unstaged.len(), 1);
        discard(&changed.top, &changed.unstaged[0], ChangeSection::Unstaged).expect("discard");
        assert_eq!(
            std::fs::read_to_string(dir.join("a.txt")).expect("read"),
            "one\n"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
