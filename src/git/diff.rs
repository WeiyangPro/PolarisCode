//! 把一个 Git 变更解析成 Ely 的 diff 行。

use std::{ffi::OsStr, path::Path};

use anyhow::{Context as _, bail, ensure};
use ely_gpui_component::git::{ChangeSection, DiffLine, LineKind, Stretch, mark_words};

use super::{Change, git, line, said, warnings};

/// 读取 `change` 在 `section` 中的差异；二进制文件返回 `None`。
pub fn diff(
    top: &Path,
    change: &Change,
    section: ChangeSection,
) -> anyhow::Result<Option<Vec<Stretch>>> {
    let (path, shown) = (change.path.as_os_str(), change.path.display());
    let flags: &[&str] = match section {
        ChangeSection::Staged => &["--cached", "-M", "--"],
        ChangeSection::Unstaged => &["--"],
        ChangeSection::Conflicted => &["HEAD", "--"],
        ChangeSection::Untracked if path.as_encoded_bytes().ends_with(b"/") => {
            bail!("git：{shown} 是文件夹")
        }
        ChangeSection::Untracked => &["--no-index", "--", "/dev/null"],
        ChangeSection::Ignored => bail!("git：{shown} 被忽略"),
    };
    let mut args: Vec<&OsStr> = ["diff", "--no-color", "--no-ext-diff", "--no-textconv"]
        .into_iter()
        .chain(flags.iter().copied())
        .map(OsStr::new)
        .collect();
    args.push(path);
    args.extend(change.from.as_deref().map(Path::as_os_str));
    let output = git(top, &args, &[])?;
    // 未跟踪文件没有索引时，git 以 1 退出表示有差异。
    let differ = section == ChangeSection::Untracked
        && output.status.code() == Some(1)
        && !output.stdout.is_empty();
    ensure!(
        output.status.success() || differ,
        "git：`git {}` 在 {} 失败：{}",
        line(&args),
        top.display(),
        said(&output)
    );
    warnings(top, &args, &output);
    hunks(&String::from_utf8_lossy(&output.stdout))
}

/// 解析 hunk 头的旧、新起始行。
fn starts(header: &str) -> Option<(usize, usize)> {
    let mut ranges = header.strip_prefix("@@ -")?.split(' ');
    let first = |range: &str| range.split(',').next()?.parse().ok();
    let old = first(ranges.next()?)?;
    let new = first(ranges.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// 把 git 的统一 diff 转成 Ely 的 stretches；二进制文件返回 `None`。
pub(super) fn hunks(text: &str) -> anyhow::Result<Option<Vec<Stretch>>> {
    let (mut stretches, mut at, mut inside) = (Vec::new(), (0, 0), false);
    for line in text.lines() {
        if line.starts_with("diff ") {
            inside = false;
        } else if line.starts_with("@@") {
            at = starts(line).with_context(|| format!("git：hunk 头 {line:?} 无法解析"))?;
            stretches.push(Stretch::Hunk {
                header: line.to_string().into(),
                lines: Vec::new(),
            });
            inside = true;
        } else if !inside {
            if line.starts_with("Binary files ") {
                return Ok(None);
            }
        } else if let Some(Stretch::Hunk { lines, .. }) = stretches.last_mut() {
            let (kind, text) = match line.as_bytes().first() {
                None => (LineKind::Same, ""),
                Some(b' ') => (LineKind::Same, &line[1..]),
                Some(b'-') => (LineKind::Removed, &line[1..]),
                Some(b'+') => (LineKind::Added, &line[1..]),
                Some(b'\\') => continue,
                Some(_) => bail!("git：diff 行 {line:?} 格式不正确"),
            };
            let old = (kind != LineKind::Added).then_some(at.0);
            let new = (kind != LineKind::Removed).then_some(at.1);
            at = (
                at.0 + usize::from(old.is_some()),
                at.1 + usize::from(new.is_some()),
            );
            lines.push(DiffLine {
                kind,
                old,
                new,
                text: text.to_string().into(),
                words: Vec::new(),
            });
        }
    }
    for stretch in &mut stretches {
        if let Stretch::Hunk { lines, .. } = stretch {
            mark_words(lines);
        }
    }
    Ok(Some(stretches))
}

#[cfg(test)]
mod tests {
    use super::starts;

    #[test]
    fn hunk_headers_read_ranges() {
        assert_eq!(starts("@@ -1,3 +2,4 @@ fn"), Some((1, 2)));
        assert_eq!(starts("@@ -0,0 +1 @@"), Some((0, 1)));
        assert_eq!(starts("bad"), None);
    }
}
