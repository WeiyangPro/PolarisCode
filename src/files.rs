//! 供资源管理器、快速打开索引与编辑器读取文件夹和文件。
//! 这里的一切都是纯 `std`，因此无需 GPUI 即可测试。

use std::{
    collections::{BTreeSet, HashMap},
    path::{Component, Path, PathBuf},
};

/// 编辑器能打开的最大文件大小，单位为字节。
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// 快速打开索引最多保存的路径数量。
const MAX_INDEX: usize = 20_000;

/// 单个文件夹最多列出的条目数量。
const MAX_DIR_ENTRIES: usize = 1_000;

/// 资源管理器展开文件夹时遍历的最大深度。
const MAX_DEPTH: usize = 40;

/// 从磁盘读取的文件夹条目。
#[derive(Clone, Debug)]
pub struct FsEntry {
    /// 它所在的位置。
    pub path: PathBuf,
    /// 仅有它的名称。
    pub name: String,
    /// 是否为文件夹。符号链接算作文件，因此遍历不会形成循环。
    pub is_dir: bool,
}

/// 资源管理器绘制的一行：文件夹或文件、它的深度，以及
/// 其所属文件夹是否展开。
#[derive(Clone, Debug)]
pub struct TreeRow {
    /// 它所在的位置。
    pub path: PathBuf,
    /// 仅有它的名称。
    pub name: String,
    /// 是否为文件夹。
    pub is_dir: bool,
    /// 它在工作区根目录下的深度。
    pub depth: usize,
    /// 其所属文件夹是否展开。
    pub expanded: bool,
}

/// 资源管理器的文件夹：哪些已展开，以及每个文件夹里有什么。
#[derive(Debug)]
pub struct FileTree {
    root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    cache: HashMap<PathBuf, Vec<FsEntry>>,
}

impl FileTree {
    /// 以 `root` 为根的树，所有文件夹都已收起。
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            expanded: BTreeSet::new(),
            cache: HashMap::new(),
        }
    }

    /// 展开原本收起的文件夹，或收起原本展开的文件夹。文件和
    /// 根目录之外的路径不受影响。
    pub fn toggle(&mut self, path: &Path) {
        if !path.starts_with(&self.root) {
            return;
        }
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_path_buf());
        }
    }

    /// 展开一个文件夹；文件、根目录外或已经展开的路径不做变化。
    pub fn expand(&mut self, path: &Path) {
        if path.starts_with(&self.root) && path.is_dir() {
            self.expanded.insert(path.to_path_buf());
        }
    }

    /// 文件夹重命名后，把展开状态里的旧前缀改成新前缀。
    pub fn rename_prefix(&mut self, from: &Path, to: &Path) {
        let mut next = BTreeSet::new();
        for path in std::mem::take(&mut self.expanded) {
            if path == from || path.starts_with(from) {
                let suffix = path.strip_prefix(from).unwrap_or(Path::new(""));
                next.insert(to.join(suffix));
            } else {
                next.insert(path);
            }
        }
        self.expanded = next;
        self.cache.clear();
    }

    /// 下次请求行时重新读取所有文件夹，并保持仍然存在的
    /// 文件夹为展开状态。
    pub fn refresh(&mut self) {
        self.cache.clear();
        self.expanded
            .retain(|path| path.is_dir() && path.starts_with(&self.root));
    }

    /// 所有可见的行，先根目录的子项，然后各展开文件夹的子项，
    /// 深度优先。
    pub fn rows(&mut self) -> Vec<TreeRow> {
        let root = self.root.clone();
        let mut rows = Vec::new();
        self.walk(&root, 0, &mut rows);
        rows
    }

    fn walk(&mut self, dir: &Path, depth: usize, rows: &mut Vec<TreeRow>) {
        if depth > MAX_DEPTH {
            log::warn!("文件树：{} 超过 {MAX_DEPTH} 层", dir.display());
            return;
        }
        for entry in self.children(dir) {
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            rows.push(TreeRow {
                path: entry.path.clone(),
                name: entry.name,
                is_dir: entry.is_dir,
                depth,
                expanded,
            });
            if expanded {
                self.walk(&entry.path, depth + 1, rows);
            }
        }
    }

    fn children(&mut self, dir: &Path) -> Vec<FsEntry> {
        if !self.cache.contains_key(dir) {
            let entries = match read_entries(dir) {
                Ok(entries) => entries,
                Err(error) => {
                    log::warn!("文件树：{} 无法读取：{error}", dir.display());
                    Vec::new()
                }
            };
            self.cache.insert(dir.to_path_buf(), entries);
        }
        self.cache.get(dir).cloned().unwrap_or_default()
    }
}

fn read_entries(dir: &Path) -> std::io::Result<Vec<FsEntry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("文件树：{} 的某个条目无法读取：{error}", dir.display());
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().to_string();
        if ignored(&name) {
            continue;
        }
        let path = entry.path();
        let is_dir = match std::fs::symlink_metadata(&path) {
            // 符号链接算作文件，因此指回上层的链接不会造成循环。
            Ok(meta) => meta.is_dir(),
            Err(error) => {
                log::warn!("文件树：{} 无法读取：{error}", path.display());
                continue;
            }
        };
        entries.push(FsEntry { path, name, is_dir });
        if entries.len() >= MAX_DIR_ENTRIES {
            log::warn!(
                "文件树：{} 的条目超过 {MAX_DIR_ENTRIES} 个，其余不显示",
                dir.display()
            );
            break;
        }
    }
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

/// 编辑器会忽略的文件夹和文件。
fn ignored(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | ".venv" | "__pycache__" | ".DS_Store" | "Thumbs.db"
    )
}

/// `root` 下所有文本文件的路径，使用相对路径和 `/` 分隔符，并已排序。
/// 达到 [`MAX_INDEX`] 条路径时停止。遍历不会跟随符号链接。
pub fn scan_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut capped = false;
    'walk: while let Some(dir) = stack.pop() {
        let reader = match std::fs::read_dir(&dir) {
            Ok(reader) => reader,
            Err(error) => {
                log::warn!("快速打开：{} 无法读取：{error}", dir.display());
                continue;
            }
        };
        for entry in reader.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if ignored(&name) {
                continue;
            }
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    log::warn!("快速打开：{} 无法读取：{error}", path.display());
                    continue;
                }
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() {
                out.push(relative_path(root, &path));
                if out.len() >= MAX_INDEX {
                    capped = true;
                    break 'walk;
                }
            }
        }
    }
    if capped {
        log::warn!("快速打开：文件超过 {MAX_INDEX} 个，索引已截断");
    }
    out.sort();
    out
}

/// `path` 相对 `root` 的路径，使用 `/` 分隔符。根目录之外的路径会
/// 完整显示。
pub fn relative_path(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let mut text = String::new();
    for component in relative.components() {
        if !text.is_empty() {
            text.push('/');
        }
        match component {
            Component::Normal(part) => text.push_str(&part.to_string_lossy()),
            Component::ParentDir => text.push_str(".."),
            Component::CurDir => {}
            Component::RootDir => {}
            Component::Prefix(prefix) => {
                text.push_str(&prefix.as_os_str().to_string_lossy());
            }
        }
    }
    text
}

/// 读取文本文件，拒绝二进制文件、超过 [`MAX_FILE_BYTES`] 的文件以及
/// 不是 UTF-8 的内容。开头的字节序标记会被丢弃。
pub fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("{error}"))?;
    if !meta.is_file() {
        return Err("不是文件".to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "文件为 {:.1} MB；编辑器最多打开 {:.0} MB",
            meta.len() as f64 / (1024.0 * 1024.0),
            MAX_FILE_BYTES as f64 / (1024.0 * 1024.0)
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{error}"))?;
    if bytes.iter().take(8 * 1024).any(|byte| *byte == 0) {
        return Err("这看起来是二进制文件".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "目前只支持 UTF-8 文本".to_string())?;
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// 提示文本所指的路径。相对路径从 `root` 解析；未打开工作区时从
/// 进程所在文件夹解析。`~` 表示用户主目录。
pub fn resolve(root: Option<&Path>, input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err("请输入路径".to_string());
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| "此系统没有主目录".to_string())?;
        return Ok(home.join(rest));
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        return Ok(path);
    }
    match root {
        Some(root) => Ok(root.join(path)),
        None => std::env::current_dir()
            .map(|dir| dir.join(path))
            .map_err(|error| format!("当前进程没有工作目录：{error}")),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{FileTree, read_text, relative_path, resolve, scan_files};

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("elycode-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("a scratch folder");
        path
    }

    #[test]
    fn a_path_below_the_root_reads_relative_with_slashes() {
        let root = Path::new("workspace");
        let path = root.join("src").join("main.rs");
        assert_eq!(relative_path(root, &path), "src/main.rs");
    }

    #[test]
    fn a_path_outside_the_root_is_shown_whole() {
        let root = Path::new("workspace");
        let path = Path::new("elsewhere").join("notes.txt");
        let shown = relative_path(root, &path);
        assert!(!shown.starts_with("workspace"));
        assert!(shown.contains("notes.txt"));
    }

    #[test]
    fn a_relative_prompt_resolves_from_the_workspace() {
        let root = Path::new("workspace");
        assert_eq!(
            resolve(Some(root), "src/lib.rs").expect("a path"),
            root.join("src").join("lib.rs")
        );
        assert_eq!(
            resolve(Some(root), "  \"src/lib.rs\"  ").expect("a path"),
            root.join("src").join("lib.rs")
        );
    }

    #[test]
    fn an_empty_prompt_names_no_path() {
        assert!(resolve(Some(Path::new("workspace")), "   ").is_err());
    }

    #[test]
    fn text_reads_and_a_byte_order_mark_goes() {
        let dir = scratch("read-text");
        let file = dir.join("note.txt");
        std::fs::write(&file, "\u{feff}hello\n").expect("the file writes");
        assert_eq!(read_text(&file).expect("the file reads"), "hello\n");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn binary_and_invalid_text_are_refused() {
        let dir = scratch("read-binary");
        let binary = dir.join("image.bin");
        std::fs::write(&binary, [0u8, 1, 2, 3]).expect("the file writes");
        assert!(read_text(&binary).is_err());
        let invalid = dir.join("invalid.txt");
        std::fs::write(&invalid, [0xffu8, 0xfe, 0xfd]).expect("the file writes");
        assert!(read_text(&invalid).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_index_walks_sources_and_skips_heavy_folders() {
        let dir = scratch("index");
        std::fs::create_dir_all(dir.join("src").join("nested")).expect("folders");
        std::fs::create_dir_all(dir.join("target")).expect("a target folder");
        std::fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").expect("a source");
        std::fs::write(dir.join("src").join("nested").join("lib.rs"), "").expect("a source");
        std::fs::write(dir.join("README.md"), "# readme\n").expect("a readme");
        std::fs::write(dir.join("target").join("built.rs"), "").expect("a built file");
        let files = scan_files(&dir);
        assert!(files.contains(&"src/main.rs".to_string()));
        assert!(files.contains(&"src/nested/lib.rs".to_string()));
        assert!(files.contains(&"README.md".to_string()));
        assert!(!files.iter().any(|file| file.starts_with("target/")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_renamed_folder_keeps_its_expansion() {
        let dir = scratch("tree-rename");
        std::fs::create_dir_all(dir.join("src")).expect("a folder");
        let mut tree = FileTree::new(dir.clone());
        tree.expand(&dir.join("src"));
        tree.rename_prefix(&dir.join("src"), &dir.join("code"));
        assert!(!tree.expanded.contains(&dir.join("src")));
        assert!(tree.expanded.contains(&dir.join("code")));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_tree_opens_and_closes_a_folder() {
        let dir = scratch("tree");
        std::fs::create_dir_all(dir.join("src")).expect("a folder");
        std::fs::write(dir.join("src").join("main.rs"), "").expect("a file");
        std::fs::write(dir.join("README.md"), "").expect("a file");
        let mut tree = FileTree::new(dir.clone());
        let root_rows = tree.rows();
        assert!(root_rows.iter().any(|row| row.name == "src"));
        assert!(root_rows.iter().all(|row| row.name != "main.rs"));
        tree.toggle(&dir.join("src"));
        let open_rows = tree.rows();
        assert!(open_rows.iter().any(|row| row.name == "main.rs"));
        tree.toggle(&dir.join("src"));
        assert!(!tree.rows().iter().any(|row| row.name == "main.rs"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
