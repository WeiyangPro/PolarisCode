//! Reading folders and files for the explorer, the quick-open index and the
//! editor. Everything here is plain `std`, so it is tested without GPUI.

use std::{
    collections::{BTreeSet, HashMap},
    path::{Component, Path, PathBuf},
};

/// The largest file the editor opens, in bytes.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// The most paths the quick-open index holds.
const MAX_INDEX: usize = 20_000;

/// The most entries one folder lists.
const MAX_DIR_ENTRIES: usize = 1_000;

/// The deepest the explorer walks when expanding folders.
const MAX_DEPTH: usize = 40;

/// A folder entry read from disk.
#[derive(Clone, Debug)]
pub struct FsEntry {
    /// Where it lives.
    pub path: PathBuf,
    /// Its name alone.
    pub name: String,
    /// Whether it is a folder. Symlinks count as files, so the walk cannot loop.
    pub is_dir: bool,
}

/// A row the explorer draws: a folder or file, its depth, and whether its
/// folder is open.
#[derive(Clone, Debug)]
pub struct TreeRow {
    /// Where it lives.
    pub path: PathBuf,
    /// Its name alone.
    pub name: String,
    /// Whether it is a folder.
    pub is_dir: bool,
    /// How deep it sits under the workspace root.
    pub depth: usize,
    /// Whether its folder is open.
    pub expanded: bool,
}

/// The explorer's folders: which are open, and what each holds.
#[derive(Debug)]
pub struct FileTree {
    root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    cache: HashMap<PathBuf, Vec<FsEntry>>,
}

impl FileTree {
    /// A tree over `root`, every folder closed.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            expanded: BTreeSet::new(),
            cache: HashMap::new(),
        }
    }

    /// Opens a folder that was closed, or closes one that was open. Files and
    /// paths outside the root do nothing.
    pub fn toggle(&mut self, path: &Path) {
        if !path.starts_with(&self.root) {
            return;
        }
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_path_buf());
        }
    }

    /// Reads every folder again the next time rows are asked for, keeping the
    /// folders that still exist open.
    pub fn refresh(&mut self) {
        self.cache.clear();
        self.expanded
            .retain(|path| path.is_dir() && path.starts_with(&self.root));
    }

    /// Every visible row, the root's children first, then those of each open
    /// folder, depth first.
    pub fn rows(&mut self) -> Vec<TreeRow> {
        let root = self.root.clone();
        let mut rows = Vec::new();
        self.walk(&root, 0, &mut rows);
        rows
    }

    fn walk(&mut self, dir: &Path, depth: usize, rows: &mut Vec<TreeRow>) {
        if depth > MAX_DEPTH {
            log::warn!("explorer: {} is deeper than {MAX_DEPTH}", dir.display());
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
                    log::warn!("explorer: {} does not read: {error}", dir.display());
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
                log::warn!("explorer: an entry of {} does not read: {error}", dir.display());
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().to_string();
        if ignored(&name) {
            continue;
        }
        let path = entry.path();
        let is_dir = match std::fs::symlink_metadata(&path) {
            // A symlink counts as a file, so a link back up cannot loop.
            Ok(meta) => meta.is_dir(),
            Err(error) => {
                log::warn!("explorer: {} does not read: {error}", path.display());
                continue;
            }
        };
        entries.push(FsEntry { path, name, is_dir });
        if entries.len() >= MAX_DIR_ENTRIES {
            log::warn!(
                "explorer: {} holds more than {MAX_DIR_ENTRIES} entries; the rest stay hidden",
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

/// Folders and files the editor keeps out of its way.
fn ignored(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "node_modules"
            | "target"
            | ".venv"
            | "__pycache__"
            | ".DS_Store"
            | "Thumbs.db"
    )
}

/// Every text path under `root`, relative and with `/` separators, sorted.
/// Stops at [`MAX_INDEX`] paths. The walk does not follow symlinks.
pub fn scan_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut capped = false;
    'walk: while let Some(dir) = stack.pop() {
        let reader = match std::fs::read_dir(&dir) {
            Ok(reader) => reader,
            Err(error) => {
                log::warn!("quick open: {} does not read: {error}", dir.display());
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
                    log::warn!("quick open: {} does not read: {error}", path.display());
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
        log::warn!("quick open: more than {MAX_INDEX} files; the index is cut short");
    }
    out.sort();
    out
}

/// `path` under `root`, with `/` separators. A path outside the root is shown
/// whole.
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

/// Reads a text file, refusing binaries, files over [`MAX_FILE_BYTES`] and
/// anything that is not UTF-8. A leading byte-order mark is dropped.
pub fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("{error}"))?;
    if !meta.is_file() {
        return Err("not a file".to_string());
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "the file is {:.1} MB; the editor opens up to {:.0} MB",
            meta.len() as f64 / (1024.0 * 1024.0),
            MAX_FILE_BYTES as f64 / (1024.0 * 1024.0)
        ));
    }
    let bytes = std::fs::read(path).map_err(|error| format!("{error}"))?;
    if bytes.iter().take(8 * 1024).any(|byte| *byte == 0) {
        return Err("this looks like a binary file".to_string());
    }
    let text = String::from_utf8(bytes).map_err(|_| "only UTF-8 text is supported".to_string())?;
    Ok(text
        .strip_prefix('\u{feff}')
        .unwrap_or(&text)
        .to_string())
}

/// The path a prompt's text names. Relative paths resolve from `root`, or from
/// the process's folder when no workspace is open. `~` names the user's home.
pub fn resolve(root: Option<&Path>, input: &str) -> Result<PathBuf, String> {
    let trimmed = input.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return Err("enter a path".to_string());
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .ok_or_else(|| "this system names no home folder".to_string())?;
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
            .map_err(|error| format!("this process has no current folder: {error}")),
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
