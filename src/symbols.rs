//! 轻量的符号提取与工作区符号索引。
//!
//! 这里不实现完整的语言服务器，只按行做保守的模式匹配，为符号大纲、跳转到符号
//! 和“转到定义”提供一个不依赖外部进程的兜底。真正的语义信息仍应由 LSP 提供。

use std::{path::Path, sync::OnceLock};

use ely_gpui_component::editor::{Symbol, SymbolKind};
use regex::Regex;

/// 一种语言使用的规则组。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lang {
    Rust,
    Script,
    Python,
    Go,
    CLike,
    Markdown,
    Shell,
    Config,
    Other,
}

/// 文件路径对应的规则组。
fn lang_of(path: &Path) -> Lang {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(
        name.as_str(),
        "makefile" | "gnumakefile" | "dockerfile" | "cmakelists.txt"
    ) {
        return Lang::Config;
    }
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match extension.as_str() {
        "rs" => Lang::Rust,
        "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" | "cts" => Lang::Script,
        "py" | "pyi" | "pyw" => Lang::Python,
        "go" => Lang::Go,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "cs" | "java" | "kt" | "kts"
        | "swift" => Lang::CLike,
        "md" | "markdown" | "mdown" | "mkd" => Lang::Markdown,
        "sh" | "bash" | "zsh" | "fish" | "ps1" => Lang::Shell,
        "toml" | "yaml" | "yml" | "ini" | "cfg" => Lang::Config,
        _ => Lang::Other,
    }
}

/// 一条符号规则：匹配后用第 `capture` 个捕获组作为名字。
struct Rule {
    lang: Lang,
    regex: Regex,
    kind: SymbolKind,
    capture: usize,
}

fn rule(lang: Lang, pattern: &str, kind: SymbolKind, capture: usize) -> Rule {
    Rule {
        lang,
        regex: Regex::new(pattern).expect("符号规则必须是合法正则"),
        kind,
        capture,
    }
}

/// 全局只编译一次的规则表。
fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        vec![
            // Rust
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+([A-Za-z_]\w*)",
                SymbolKind::Function,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_]\w*)",
                SymbolKind::Struct,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+([A-Za-z_]\w*)",
                SymbolKind::Enum,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?trait\s+([A-Za-z_]\w*)",
                SymbolKind::Trait,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:mod|union)\s+([A-Za-z_]\w*)",
                SymbolKind::Module,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?:mut\s+)?([A-Za-z_]\w*)",
                SymbolKind::Constant,
                1,
            ),
            rule(
                Lang::Rust,
                r"^\s*macro_rules!\s*([A-Za-z_]\w*)",
                SymbolKind::Snippet,
                1,
            ),
            // JavaScript / TypeScript
            rule(
                Lang::Script,
                r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+([A-Za-z_$]\w*)",
                SymbolKind::Function,
                1,
            ),
            rule(
                Lang::Script,
                r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+([A-Za-z_$]\w*)",
                SymbolKind::Struct,
                1,
            ),
            rule(
                Lang::Script,
                r"^\s*(?:export\s+)?(?:interface|type|enum)\s+([A-Za-z_$]\w*)",
                SymbolKind::Trait,
                1,
            ),
            rule(
                Lang::Script,
                r"^\s*(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$]\w*)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$]\w*)\s*=>",
                SymbolKind::Function,
                1,
            ),
            // Python
            rule(
                Lang::Python,
                r"^\s*(?:async\s+)?def\s+([A-Za-z_]\w*)",
                SymbolKind::Function,
                1,
            ),
            rule(
                Lang::Python,
                r"^\s*class\s+([A-Za-z_]\w*)",
                SymbolKind::Struct,
                1,
            ),
            // Go
            rule(
                Lang::Go,
                r"^\s*func\s+(?:\([^)]*\)\s*)?([A-Za-z_]\w*)",
                SymbolKind::Function,
                1,
            ),
            rule(
                Lang::Go,
                r"^\s*type\s+([A-Za-z_]\w*)",
                SymbolKind::Struct,
                1,
            ),
            // C / C++ / C# / Java / Kotlin / Swift
            rule(
                Lang::CLike,
                r"^\s*(?:public\s+|private\s+|protected\s+|internal\s+|final\s+|abstract\s+|static\s+|sealed\s+|open\s+)*(?:class|struct|interface|enum|namespace|record)\s+([A-Za-z_]\w*)",
                SymbolKind::Struct,
                1,
            ),
            // Markdown 标题
            rule(
                Lang::Markdown,
                r"^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$",
                SymbolKind::Module,
                2,
            ),
            // Shell 函数
            rule(
                Lang::Shell,
                r"^\s*(?:function\s+)?([A-Za-z_]\w*)\s*\(\)\s*\{?",
                SymbolKind::Function,
                1,
            ),
            // TOML / INI 段
            rule(
                Lang::Config,
                r"^\s*\[([^\]]+)\]\s*$",
                SymbolKind::Module,
                1,
            ),
        ]
    })
}

/// 一个从源码行里读出的符号。
#[derive(Clone, Debug)]
pub struct Definition {
    /// 符号名。
    pub name: String,
    /// 符号种类。
    pub kind: SymbolKind,
    /// 所在行，从 0 开始。
    pub line: usize,
    /// 补充说明，例如 “impl Palette” 或 “H2”。
    pub detail: Option<String>,
}

/// 从一段源码里提取符号；只做行级、保守的匹配。
pub fn definitions(text: &str, path: &Path) -> Vec<Definition> {
    let language = lang_of(path);
    let mut found: Vec<Definition> = Vec::new();
    for (line, source) in text.lines().enumerate() {
        for rule in rules()
            .iter()
            .filter(|rule| rule.lang == language || rule.lang == Lang::Other)
        {
            let Some(captures) = rule.regex.captures(source) else {
                continue;
            };
            let Some(name) = captures.get(rule.capture) else {
                continue;
            };
            let name = name.as_str().trim();
            if name.is_empty() {
                continue;
            }
            let detail = if language == Lang::Markdown && rule.capture == 2 {
                captures
                    .get(1)
                    .map(|level| format!("H{}", level.as_str().len()))
            } else {
                None
            };
            let definition = Definition {
                name: name.to_string(),
                kind: rule.kind,
                line,
                detail,
            };
            let repeated = found
                .iter()
                .any(|seen| seen.line == line && seen.name == definition.name);
            if !repeated {
                found.push(definition);
            }
        }
    }
    found.sort_by_key(|definition| definition.line);
    found
}

/// 把定义转成 Ely 的符号大纲条目。
pub fn outline(text: &str, path: &Path) -> Vec<Symbol> {
    definitions(text, path)
        .into_iter()
        .map(|definition| {
            let symbol = Symbol::new(definition.name, definition.kind, definition.line);
            match definition.detail {
                Some(detail) => symbol.detail(detail),
                None => symbol,
            }
        })
        .collect()
}

/// 工作区里的一条符号，连同它所在的相对路径。
#[derive(Clone, Debug)]
pub struct ProjectSymbol {
    /// 相对工作区根目录的路径，使用 `/` 分隔。
    pub path: String,
    /// 符号名。
    pub name: String,
    /// 符号种类。
    pub kind: SymbolKind,
    /// 所在行，从 0 开始。
    pub line: usize,
    /// 补充说明。
    pub detail: Option<String>,
}

/// 扫描工作区里的文件，建立符号索引。
///
/// `max_files` 和 `max_symbols` 是硬上限，避免大型仓库在 UI 线程上长时间阻塞。
pub fn index_workspace(
    root: &Path,
    files: &[String],
    max_files: usize,
    max_symbols: usize,
) -> Vec<ProjectSymbol> {
    let mut symbols = Vec::new();
    for relative in files.iter().take(max_files) {
        if symbols.len() >= max_symbols {
            break;
        }
        let full = root.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !indexable(&full) {
            continue;
        }
        let Ok(text) = crate::files::read_text(&full) else {
            continue;
        };
        for definition in definitions(&text, &full) {
            symbols.push(ProjectSymbol {
                path: relative.clone(),
                name: definition.name,
                kind: definition.kind,
                line: definition.line,
                detail: definition.detail,
            });
            if symbols.len() >= max_symbols {
                break;
            }
        }
    }
    symbols
}

/// 在某一行里找到符号名第一次出现的位置，用于把光标放到定义上。
pub fn name_in_line(line: &str, name: &str) -> Option<std::ops::Range<usize>> {
    line.find(name).map(|at| at..at + name.len())
}

/// 判断一个路径是否值得解析符号。
pub fn indexable(path: &Path) -> bool {
    lang_of(path) != Lang::Other
}

#[cfg(test)]
mod tests {
    use super::{Definition, definitions, indexable, name_in_line, outline};
    use std::path::Path;

    fn names(found: &[Definition]) -> Vec<(&str, usize)> {
        found
            .iter()
            .map(|definition| (definition.name.as_str(), definition.line))
            .collect()
    }

    #[test]
    fn rust_definitions_keep_their_lines() {
        let text = "pub struct Palette {\n}\n\nimpl Palette {\n    pub fn lookup(&self) {}\n}\n";
        let found = definitions(text, Path::new("palette.rs"));
        assert_eq!(names(&found), [("Palette", 0), ("lookup", 4),]);
    }

    #[test]
    fn python_and_markdown_read() {
        let python = definitions(
            "class Palette:\n    def lookup(self):\n        pass\n",
            Path::new("palette.py"),
        );
        assert_eq!(names(&python), [("Palette", 0), ("lookup", 1)]);
        let markdown = definitions("# 标题\n\n## 二级\n", Path::new("README.md"));
        assert_eq!(names(&markdown), [("标题", 0), ("二级", 2)]);
        assert_eq!(markdown[1].detail.as_deref(), Some("H2"));
    }

    #[test]
    fn comments_do_not_become_definitions() {
        let text = "// fn not_a_symbol() {}\n# class NotASymbol:\n";
        let found = definitions(text, Path::new("notes.rs"));
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn outline_is_flat_and_ordered() {
        let text = "fn a() {}\nstruct B;\nfn c() {}\n";
        let symbols = outline(text, Path::new("lib.rs"));
        assert_eq!(symbols.len(), 3);
        assert_eq!(symbols[0].name.as_ref(), "a");
        assert_eq!(symbols[1].name.as_ref(), "B");
    }

    #[test]
    fn name_lookup_points_at_the_word() {
        assert_eq!(
            name_in_line("    pub fn lookup(&self) {}", "lookup"),
            Some(11..17)
        );
        assert_eq!(name_in_line("nothing here", "lookup"), None);
    }

    #[test]
    fn only_known_languages_are_indexed() {
        assert!(indexable(Path::new("main.rs")));
        assert!(indexable(Path::new("README.md")));
        assert!(!indexable(Path::new("photo.png")));
    }

    #[test]
    fn script_and_go_definitions_read() {
        let script = definitions(
            "export class App {}\nfunction run() {}\nconst search = () => 1;\n",
            Path::new("app.ts"),
        );
        assert_eq!(names(&script), [("App", 0), ("run", 1), ("search", 2)]);
        let go = definitions(
            "package main\nfunc main() {}\ntype User struct{}\n",
            Path::new("main.go"),
        );
        assert_eq!(names(&go), [("main", 1), ("User", 2)]);
    }
}
