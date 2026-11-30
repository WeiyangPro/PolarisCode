//! 工作区文件内容搜索。
//!
//! 扫描发生在调用线程；UI 层应把它放到后台线程，并在查询变化时用代号丢弃旧结果。
//! 这里只负责读文件、找匹配、把字节偏移换算成行号和行内范围。

use std::path::Path;

use ely_gpui_component::editor::{FileHits, FindOptions, Hit, find_all};

/// 一次工作区搜索的结果。
#[derive(Clone, Debug, Default)]
pub struct SearchOutcome {
    /// 按文件分组的结果。
    pub files: Vec<FileHits>,
    /// 匹配总数。
    pub hits: usize,
    /// 是否因为达到上限而提前停止。
    pub truncated: bool,
}

/// 每行开头的字节偏移。
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::with_capacity(text.lines().count() + 1);
    starts.push(0);
    for (at, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(at + 1);
        }
    }
    starts
}

/// 在 `text` 里找出 `query`，并整理成按文件分组的结果。
///
/// `max_hits` 限制总匹配数，`max_files` 限制参与搜索的文件数；两者都是硬上限。
pub fn search_workspace(
    root: &Path,
    files: &[String],
    query: &str,
    options: FindOptions,
    max_hits: usize,
    max_files: usize,
) -> SearchOutcome {
    let mut outcome = SearchOutcome::default();
    if query.is_empty() {
        return outcome;
    }
    for relative in files.iter().take(max_files) {
        if outcome.hits >= max_hits {
            outcome.truncated = true;
            break;
        }
        let full = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Ok(text) = crate::files::read_text(&full) else {
            continue;
        };
        let Ok(ranges) = find_all(&text, query, options) else {
            continue;
        };
        if ranges.is_empty() {
            continue;
        }
        let starts = line_starts(&text);
        let mut hits = Vec::new();
        for range in ranges {
            if outcome.hits >= max_hits {
                outcome.truncated = true;
                break;
            }
            // 跨行匹配不放进按行展示的结果里，避免行内范围失真。
            if text[range.clone()].contains('\n') {
                continue;
            }
            let line = starts
                .partition_point(|start| *start <= range.start)
                .saturating_sub(1);
            let line_start = starts[line];
            let line_end = starts.get(line + 1).copied().unwrap_or(text.len());
            let line_text = text[line_start..line_end].trim_end_matches(['\r', '\n']);
            let local = (range.start - line_start)..(range.end - line_start);
            hits.push(Hit {
                line,
                text: line_text.to_string().into(),
                ranges: vec![local],
            });
            outcome.hits += 1;
        }
        if !hits.is_empty() {
            outcome.files.push(FileHits {
                path: relative.clone().into(),
                hits,
            });
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::{line_starts, search_workspace};
    use ely_gpui_component::editor::FindOptions;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("polariscode-search-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("创建临时目录");
        path
    }

    #[test]
    fn line_starts_count_the_first_and_each_new_line() {
        assert_eq!(line_starts("a\nbc\n"), [0, 2, 5]);
        assert_eq!(line_starts(""), [0]);
    }

    #[test]
    fn search_reports_the_line_and_local_range() {
        let dir = scratch("basic");
        std::fs::write(dir.join("a.txt"), "one\ntwo needle\nneedle three\n").expect("写入文件");
        std::fs::write(dir.join("b.txt"), "nothing here\n").expect("写入文件");
        let outcome = search_workspace(
            &dir,
            &["a.txt".to_string(), "b.txt".to_string()],
            "needle",
            FindOptions::default(),
            10,
            10,
        );
        assert_eq!(outcome.files.len(), 1);
        assert_eq!(outcome.files[0].path.as_ref(), "a.txt");
        assert_eq!(outcome.files[0].hits.len(), 2);
        assert_eq!(outcome.files[0].hits[0].line, 1);
        assert_eq!(outcome.files[0].hits[0].ranges[0], 4..10);
        assert_eq!(outcome.files[0].hits[1].line, 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn hits_stop_at_the_cap() {
        let dir = scratch("cap");
        std::fs::write(dir.join("a.txt"), "x\nx\nx\n").expect("写入文件");
        let outcome = search_workspace(
            &dir,
            &["a.txt".to_string()],
            "x",
            FindOptions::default(),
            2,
            10,
        );
        assert_eq!(outcome.hits, 2);
        assert!(outcome.truncated);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn utf8_matches_keep_byte_ranges() {
        let dir = scratch("utf8");
        std::fs::write(dir.join("a.txt"), "你好世界\n").expect("写入文件");
        let outcome = search_workspace(
            &dir,
            &["a.txt".to_string()],
            "世界",
            FindOptions::default(),
            10,
            10,
        );
        assert_eq!(outcome.hits, 1);
        assert_eq!(outcome.files[0].hits[0].ranges[0], 6..12);
        assert_eq!(outcome.files[0].hits[0].text.as_ref(), "你好世界");
        std::fs::remove_dir_all(&dir).ok();
    }
}
