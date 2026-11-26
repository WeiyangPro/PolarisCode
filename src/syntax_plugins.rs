//! 语法高亮插件。
//!
//! 官方插件以 JSON 配置写在 `assets/syntax/official.json`，用户插件保存在
//! 设置文件里。插件只声明语言元数据、扩展名、关键字、常量和注释规则；
//! 具体颜色来自当前主题的 `syntax` 调色板。因此插件可以扩展语言，但不会
//! 破坏主题的一致性。

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    path::Path,
    sync::LazyLock,
};

use ely_gpui_component::forms::{
    CommentStart, Highlight, Syntax, code_highlights_with, json_highlights,
};
use gpui::{App, Global, SharedString};
use serde::{Deserialize, Serialize};

/// 官方插件统一作者。
pub const OFFICIAL_AUTHOR: &str = "未央 Pro.";

/// 高亮器类型。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Highlighter {
    /// Ely 的通用代码高亮：关键字、常量、字符串、数字、函数、类型和注释。
    #[default]
    Generic,
    /// JSON 专用高亮：键、字符串、数字、字面量和标点。
    Json,
    /// 不着色，例如 Markdown 和纯文本。
    None,
}

/// 行注释在什么位置生效。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CommentStyle {
    /// 字符串之外的任何位置。
    #[default]
    Anywhere,
    /// 行首或空白之后，YAML 使用。
    Spaced,
    /// Bash 词法认为可以开始注释的位置。
    Bash,
}

/// 一个语法插件声明。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyntaxPluginSpec {
    /// 唯一 id，例如 `rust`。
    pub id: String,
    /// 显示名称，例如 `Rust`。
    pub name: String,
    /// 作者。
    pub author: String,
    /// 版本，缺省为 1.0.0。
    #[serde(default = "default_version")]
    pub version: String,
    /// 说明，缺省为空。
    #[serde(default)]
    pub description: String,
    /// 扩展名，不带点，例如 `["rs"]`。
    #[serde(default)]
    pub extensions: Vec<String>,
    /// 完整文件名，例如 `Makefile`。
    #[serde(default)]
    pub filenames: Vec<String>,
    /// 行注释标记；为空表示没有行注释。
    #[serde(default)]
    pub line_comment: String,
    /// 行注释位置规则。
    #[serde(default)]
    pub comment_start: CommentStyle,
    /// 关键字。
    #[serde(default)]
    pub keywords: Vec<String>,
    /// 常量或布尔字面量。
    #[serde(default)]
    pub constants: Vec<String>,
    /// 使用哪种高亮器。
    #[serde(default)]
    pub highlighter: Highlighter,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

impl SyntaxPluginSpec {
    /// 去掉空白、重复项和扩展名前导点。
    pub fn normalize(&mut self) {
        self.id = self.id.trim().to_ascii_lowercase();
        self.name = self.name.trim().to_string();
        self.author = self.author.trim().to_string();
        self.version = self.version.trim().to_string();
        if self.version.is_empty() {
            self.version = default_version();
        }
        self.description = self.description.trim().to_string();
        self.line_comment = self.line_comment.trim().to_string();
        normalize_words(&mut self.keywords);
        normalize_words(&mut self.constants);
        normalize_extensions(&mut self.extensions);
        normalize_words(&mut self.filenames);
    }

    /// 是否是一份可加载的插件。
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty()
            || !self
                .id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
        {
            return Err("插件 id 只能包含小写字母、数字、-、_ 和 .".to_string());
        }
        if self.name.is_empty() {
            return Err("插件名称不能为空".to_string());
        }
        if self.author.is_empty() {
            return Err("作者不能为空".to_string());
        }
        if self.extensions.is_empty() && self.filenames.is_empty() {
            return Err("至少需要一个扩展名或完整文件名".to_string());
        }
        for extension in &self.extensions {
            if extension.is_empty()
                || extension.contains(['/', '\\', '.'])
                || extension.chars().any(char::is_whitespace)
            {
                return Err(format!("扩展名 `{extension}` 无效"));
            }
        }
        for filename in &self.filenames {
            if filename.is_empty() || filename.contains(['/', '\\']) {
                return Err(format!("文件名 `{filename}` 无效"));
            }
        }
        Ok(())
    }
}

fn normalize_words(words: &mut Vec<String>) {
    let mut seen = HashSet::new();
    words.retain(|word| {
        let word = word.trim();
        if word.is_empty() || !seen.insert(word.to_ascii_lowercase()) {
            return false;
        }
        true
    });
    for word in words {
        *word = word.trim().to_string();
    }
}

fn normalize_extensions(extensions: &mut Vec<String>) {
    let mut seen = HashSet::new();
    extensions.retain(|extension| {
        let extension = extension.trim().trim_start_matches('.');
        if extension.is_empty() {
            return false;
        }
        seen.insert(extension.to_ascii_lowercase())
    });
    for extension in extensions {
        *extension = extension
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
    }
}

/// 已编译、可交给 Ely 编辑器的插件。
pub struct LoadedPlugin {
    /// 原始声明。
    pub spec: SyntaxPluginSpec,
    /// 通用高亮器使用的静态语法；JSON 和不着色插件为 `None`。
    syntax: Option<&'static Syntax>,
}

impl LoadedPlugin {
    fn build(mut spec: SyntaxPluginSpec) -> Result<Self, String> {
        spec.normalize();
        spec.validate()?;
        let syntax = (spec.highlighter == Highlighter::Generic).then(|| {
            let comment = if spec.line_comment.is_empty() {
                "\0"
            } else {
                leak_str(&spec.line_comment)
            };
            let keywords = leak_words(&spec.keywords);
            let constants = leak_words(&spec.constants);
            let comment_start = match spec.comment_start {
                CommentStyle::Anywhere => CommentStart::Anywhere,
                CommentStyle::Spaced => CommentStart::Spaced,
                CommentStyle::Bash => CommentStart::Bash,
            };
            Box::leak(Box::new(Syntax {
                comment,
                comment_start,
                keywords,
                constants,
            })) as &'static Syntax
        });
        Ok(Self { spec, syntax })
    }
}

fn leak_str(text: &str) -> &'static str {
    Box::leak(text.to_string().into_boxed_str())
}

fn leak_words(words: &[String]) -> &'static [&'static str] {
    let leaked: Vec<&'static str> = words.iter().map(|word| leak_str(word)).collect();
    Box::leak(leaked.into_boxed_slice())
}

static OFFICIAL: LazyLock<Vec<SyntaxPluginSpec>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/syntax/official.json"))
        .expect("官方语法插件 JSON 应当是有效的")
});

/// 官方插件声明，供插件窗口展示。
pub fn official_specs() -> &'static [SyntaxPluginSpec] {
    &OFFICIAL
}

/// 运行中的插件注册表。
pub struct SyntaxRegistry {
    plugins: Vec<LoadedPlugin>,
    official_filenames: HashMap<String, usize>,
    official_extensions: HashMap<String, usize>,
    user_filenames: HashMap<String, usize>,
    user_extensions: HashMap<String, usize>,
}

impl Global for SyntaxRegistry {}

impl SyntaxRegistry {
    fn build(user: &[SyntaxPluginSpec]) -> Result<Self, String> {
        let mut ids = HashSet::new();
        let mut registry = Self {
            plugins: Vec::new(),
            official_filenames: HashMap::new(),
            official_extensions: HashMap::new(),
            user_filenames: HashMap::new(),
            user_extensions: HashMap::new(),
        };
        for spec in OFFICIAL.iter().cloned() {
            if !ids.insert(spec.id.clone()) {
                return Err(format!("官方插件 id `{}` 重复", spec.id));
            }
            let plugin = LoadedPlugin::build(spec)?;
            let ix = registry.plugins.len();
            index_plugin(
                &mut registry.official_filenames,
                &mut registry.official_extensions,
                ix,
                &plugin.spec,
            );
            registry.plugins.push(plugin);
        }
        for spec in user.iter().cloned() {
            let mut spec = spec;
            spec.normalize();
            if !ids.insert(spec.id.clone()) {
                return Err(format!("插件 id `{}` 已存在", spec.id));
            }
            let plugin = LoadedPlugin::build(spec)?;
            let ix = registry.plugins.len();
            index_plugin(
                &mut registry.user_filenames,
                &mut registry.user_extensions,
                ix,
                &plugin.spec,
            );
            registry.plugins.push(plugin);
        }
        Ok(registry)
    }

    /// 路径对应的插件：用户文件名 > 用户扩展名 > 官方文件名 > 官方扩展名。
    pub fn for_path(&self, path: &str) -> Option<&LoadedPlugin> {
        let name = Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())?
            .to_ascii_lowercase();
        let extension = extension_key(&name);
        let ix = self
            .user_filenames
            .get(&name)
            .or_else(|| {
                extension
                    .as_ref()
                    .and_then(|ext| self.user_extensions.get(ext))
            })
            .or_else(|| self.official_filenames.get(&name))
            .or_else(|| {
                extension
                    .as_ref()
                    .and_then(|ext| self.official_extensions.get(ext))
            })?;
        self.plugins.get(*ix)
    }

    /// 路径对应的语言名称。
    pub fn language_for_path(&self, path: &str) -> Option<SharedString> {
        self.for_path(path)
            .map(|plugin| SharedString::from(plugin.spec.name.clone()))
    }
}

/// 把一个插件的文件名和扩展名写进索引。
fn index_plugin(
    filenames: &mut HashMap<String, usize>,
    extensions: &mut HashMap<String, usize>,
    ix: usize,
    spec: &SyntaxPluginSpec,
) {
    for filename in &spec.filenames {
        filenames.insert(filename.to_ascii_lowercase(), ix);
    }
    for extension in &spec.extensions {
        extensions.insert(extension.to_ascii_lowercase(), ix);
    }
}

/// 文件名最后一个点之后的部分；`.gitignore` 也视为扩展名 `gitignore`。
fn extension_key(name: &str) -> Option<String> {
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty()).then(|| extension.to_ascii_lowercase())
}

/// 安装/替换全局插件注册表；用户插件无效时返回错误且不改变旧注册表。
pub fn install(cx: &mut App, user: &[SyntaxPluginSpec]) -> Result<(), String> {
    let registry = SyntaxRegistry::build(user)?;
    cx.set_global(registry);
    Ok(())
}

/// 当前注册表。
pub fn registry(cx: &App) -> Option<&SyntaxRegistry> {
    cx.try_global::<SyntaxRegistry>()
}

/// 路径对应的语言名称；没有插件时为 `None`。
pub fn language_for_path(path: &str, cx: &App) -> Option<SharedString> {
    registry(cx)?.language_for_path(path)
}

/// 编辑器每行调用的高亮函数：按路径动态查插件，因此导入插件后已打开的文件也会更新。
pub fn highlight_line(path: &str, line: &str, cx: &App) -> Vec<(Range<usize>, Highlight)> {
    let Some(plugin) = registry(cx).and_then(|registry| registry.for_path(path)) else {
        return Vec::new();
    };
    match plugin.spec.highlighter {
        Highlighter::Json => json_highlights(line, cx),
        Highlighter::None => Vec::new(),
        Highlighter::Generic => plugin
            .syntax
            .map(|syntax| code_highlights_with(line, syntax, cx))
            .unwrap_or_default(),
    }
}

/// 解析并校验一份用户插件 JSON，返回规范化后的插件。
pub fn parse_user_plugin(text: &str) -> Result<SyntaxPluginSpec, String> {
    let mut spec: SyntaxPluginSpec =
        serde_json::from_str(text).map_err(|error| format!("JSON 不是插件格式：{error}"))?;
    spec.normalize();
    spec.validate()?;
    if OFFICIAL.iter().any(|official| official.id == spec.id) {
        return Err(format!("插件 id `{}` 与官方插件冲突", spec.id));
    }
    Ok(spec)
}

/// 用户插件 id 是否与已有用户插件重复。
pub fn user_id_exists(user: &[SyntaxPluginSpec], id: &str) -> bool {
    user.iter().any(|plugin| plugin.id == id)
}

/// 新用户插件与已有用户插件重叠的扩展名/文件名。
pub fn user_key_conflicts(candidate: &SyntaxPluginSpec, user: &[SyntaxPluginSpec]) -> Vec<String> {
    let mut conflicts = Vec::new();
    for existing in user {
        for extension in &candidate.extensions {
            if existing
                .extensions
                .iter()
                .any(|known| known.eq_ignore_ascii_case(extension))
            {
                conflicts.push(format!(
                    "扩展名 .{extension} 已被用户插件 `{}` 使用",
                    existing.name
                ));
            }
        }
        for filename in &candidate.filenames {
            if existing
                .filenames
                .iter()
                .any(|known| known.eq_ignore_ascii_case(filename))
            {
                conflicts.push(format!(
                    "文件名 {filename} 已被用户插件 `{}` 使用",
                    existing.name
                ));
            }
        }
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::{
        Highlighter, OFFICIAL_AUTHOR, SyntaxPluginSpec, SyntaxRegistry, official_specs,
        parse_user_plugin,
    };
    use std::collections::HashSet;

    #[test]
    fn official_plugins_are_valid_and_unique() {
        assert!(official_specs().len() >= 30);
        let mut ids = HashSet::new();
        for spec in official_specs() {
            assert!(
                spec.validate().is_ok(),
                "{}: {:?}",
                spec.id,
                spec.validate()
            );
            assert!(ids.insert(spec.id.clone()), "duplicate id {}", spec.id);
            assert_eq!(spec.author, OFFICIAL_AUTHOR);
        }
    }

    #[test]
    fn paths_find_the_expected_official_plugin() {
        let registry = SyntaxRegistry::build(&[]).expect("官方插件可加载");
        assert_eq!(
            registry.language_for_path("src/main.rs").as_deref(),
            Some("Rust")
        );
        assert_eq!(
            registry.language_for_path("web/app.tsx").as_deref(),
            Some("TSX")
        );
        assert_eq!(
            registry.language_for_path("Makefile").as_deref(),
            Some("Makefile")
        );
        assert_eq!(
            registry.language_for_path("build/foo.mk").as_deref(),
            Some("Makefile")
        );
        assert_eq!(
            registry.language_for_path("CMakeLists.txt").as_deref(),
            Some("CMake"),
            "完整文件名优先于 .txt 扩展名"
        );
        assert_eq!(
            registry.language_for_path(".gitignore").as_deref(),
            Some("配置文件")
        );
        assert_eq!(
            registry.language_for_path(".env").as_deref(),
            Some("配置文件")
        );
        assert_eq!(
            registry.language_for_path("data.json").as_deref(),
            Some("JSON")
        );
        assert_eq!(registry.language_for_path("README.unknown"), None);
    }

    #[test]
    fn official_extension_and_filename_keys_do_not_collide() {
        let mut filenames = HashSet::new();
        let mut extensions = HashSet::new();
        for spec in official_specs() {
            for filename in &spec.filenames {
                assert!(
                    filenames.insert(filename.to_ascii_lowercase()),
                    "official filename duplicate: {filename}"
                );
            }
            for extension in &spec.extensions {
                assert!(
                    extensions.insert(extension.to_ascii_lowercase()),
                    "official extension duplicate: {extension}"
                );
            }
        }
    }

    #[test]
    fn official_highlighter_modes_are_split() {
        let registry = SyntaxRegistry::build(&[]).expect("官方插件可加载");
        let json = registry.for_path("data.json").expect("JSON");
        assert_eq!(json.spec.highlighter, Highlighter::Json);
        let markdown = registry.for_path("README.md").expect("Markdown");
        assert_eq!(markdown.spec.highlighter, Highlighter::None);
        let rust = registry.for_path("main.rs").expect("Rust");
        assert_eq!(rust.spec.highlighter, Highlighter::Generic);
    }

    #[test]
    fn user_plugins_normalize_and_reject_bad_json() {
        let spec = parse_user_plugin(
            r#"{
                "id": "mini-lang",
                "name": "Mini Lang",
                "author": "某位用户",
                "extensions": [".mini", "MINI"],
                "line_comment": "//",
                "keywords": ["let", "let", "if"],
                "constants": ["true"]
            }"#,
        )
        .expect("用户插件可解析");
        assert_eq!(spec.extensions, ["mini"]);
        assert_eq!(spec.keywords, ["let", "if"]);
        assert!(parse_user_plugin(r#"{"id": "rust", "name": "Rust", "author": "x"}"#).is_err());
        assert!(parse_user_plugin("not json").is_err());
    }

    #[test]
    fn a_user_plugin_can_be_loaded_and_win_the_extension() {
        let user = SyntaxPluginSpec {
            id: "mini".to_string(),
            name: "Mini".to_string(),
            author: "User".to_string(),
            version: "1".to_string(),
            description: String::new(),
            extensions: vec!["rs".to_string()],
            filenames: Vec::new(),
            line_comment: "//".to_string(),
            comment_start: super::CommentStyle::Anywhere,
            keywords: vec!["let".to_string()],
            constants: Vec::new(),
            highlighter: Highlighter::Generic,
        };
        let registry = SyntaxRegistry::build(&[user]).expect("用户插件可加载");
        assert_eq!(
            registry.language_for_path("main.rs").as_deref(),
            Some("Mini")
        );
    }
}
