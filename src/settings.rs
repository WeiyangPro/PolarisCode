//! PolarisCode 在多次运行之间保留的内容：主题、玻璃效果、最近项目
//! 以及上次关闭时的编辑会话。

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    database::DatabaseConnection,
    remote::{RemoteConnection, RemoteKey},
    syntax_plugins::{SyntaxPluginSpec, official_specs},
    theme_presets::{CustomTheme, ELY_DARK, valid},
};

/// 界面字号档位，单位为 px；与 ELYTerminal 的界面字号范围一致。
pub const UI_FONT_SIZES: [f32; 5] = [12.0, 13.0, 14.0, 15.0, 16.0];
/// 编辑器代码字号档位，单位为 px。
pub const EDITOR_FONT_SIZES: [f32; 10] =
    [10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 18.0, 20.0, 24.0];
/// Ely 的界面基准字号（`TextSize::Base`）。
pub const UI_BASE_PX: f32 = 13.0;
/// Ely 编辑器的代码基准字号（`TextSize::Sm`）。
pub const CODE_BASE_PX: f32 = 12.0;
/// 资源管理器最小宽度，单位 px。
pub const EXPLORER_MIN_PX: f32 = 180.0;
/// 资源管理器最大宽度，单位 px。
pub const EXPLORER_MAX_PX: f32 = 640.0;

/// 取离 `value` 最近的档位，避免手改设置后下拉框没有选中项。
fn nearest(value: f32, choices: &[f32]) -> f32 {
    choices
        .iter()
        .copied()
        .min_by(|a, b| {
            (a - value)
                .abs()
                .partial_cmp(&(b - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(value)
}

/// 编辑器启动时进入的状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupMode {
    /// 打开上次的目录或独立文件，并恢复文件标签。
    #[default]
    #[serde(alias = "last_session")]
    LastWork,
    /// 不打开工作环境和标签，显示首页；资源管理器默认折叠。
    Home,
}

impl StartupMode {
    /// 设置下拉菜单中使用的稳定值。
    pub fn key(self) -> &'static str {
        match self {
            Self::LastWork => "last_work",
            Self::Home => "home",
        }
    }
}

/// 最近打开过的目录或文件，只用于快捷入口，不代表磁盘上的任何所有权。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentProject {
    /// 绝对路径。
    pub path: String,
    /// 是目录还是文件。
    pub is_dir: bool,
    /// 最近打开时间，Unix 秒；旧记录为 0。
    #[serde(default)]
    pub opened_at: u64,
}

/// 上次关闭前的编辑器进度。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorSession {
    /// 按标签页顺序保存的文件路径。
    pub open_files: Vec<String>,
    /// 最后激活的文件路径。
    pub active_file: Option<String>,
}

/// 在多次运行之间保留的所有内容。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 窗口及其部件是否透出桌面。
    pub glass: bool,
    /// 资源管理器栏是否打开。
    pub sidebar: bool,
    /// 资源管理器宽度，单位 px；可通过拖拽右边缘调整。
    pub explorer_width_px: f32,
    /// 启动时打开上次工作，还是停留在首页。
    pub startup: StartupMode,
    /// 最近打开的目录和文件，最新的在前。
    pub recent_projects: Vec<RecentProject>,
    /// 下次“上次工作”启动时要恢复的目录或独立文件；不代表当前已打开环境。
    pub last_project: Option<RecentProject>,
    /// 上次编辑的标签页和活动文件。
    pub session: EditorSession,
    /// 已保存的 SSH 服务器连接。
    #[serde(default)]
    pub remote_connections: Vec<RemoteConnection>,
    /// 保存在本机密钥库中的 SSH 私钥元数据；私钥正文保存在磁盘文件中。
    #[serde(default)]
    pub remote_keys: Vec<RemoteKey>,
    /// 远程连接空闲时发送 SSH 心跳。
    #[serde(default = "default_remote_keepalive")]
    pub remote_keepalive: bool,
    /// 断开后的自动重连次数；0 表示不重连，`u32::MAX` 表示无限。
    #[serde(default)]
    pub remote_reconnect_attempts: u32,
    /// 自动重连的固定等待秒数。
    #[serde(default = "default_remote_reconnect_interval")]
    pub remote_reconnect_interval_secs: u64,
    /// 数据库连接元数据；密码不写入设置。
    #[serde(default)]
    pub database_connections: Vec<DatabaseConnection>,
    /// 编辑器代码字号，单位为 px。
    pub editor_font_px: f32,
    /// 界面字号，单位为 px。
    pub ui_font_px: f32,
    /// 界面字体族；`None` 用 Ely 的 Inter。
    pub ui_font: Option<String>,
    /// 代码字体族；`None` 用 Ely 的 JetBrains Mono。
    pub mono_font: Option<String>,
    /// 背景图片的绝对路径。
    pub background_image: Option<String>,
    /// 背景图片与半透明面板的透明度，0.2–1.0。
    pub background_opacity: f32,
    /// 当前主题 id；主题自身决定明暗。
    pub theme: String,
    /// 用户用 Ely Terminal 方式创建的主题。
    pub custom_themes: Vec<CustomTheme>,
    /// 用户导入的语法插件；官方插件编译在程序里。
    #[serde(default)]
    pub syntax_plugins: Vec<SyntaxPluginSpec>,
    /// 是否启用 LSP。
    pub lsp_enabled: bool,
    /// LSP 服务器命令；空时使用 rust-analyzer。
    pub lsp_command: String,
    /// 是否在光标换行/远距离移动时绘制拖尾。
    pub cursor_trail: bool,
    /// 是否让原生光标以 90ms smoothstep 滑到新位置。
    pub cursor_glide: bool,
    /// 滚轮是否使用缓动滚动。
    pub smooth_scroll: bool,
    /// 上次打开的文件夹，为路径形式。
    pub last_folder: Option<String>,
    /// 最近打开的文件，最新的在前，为绝对路径。
    pub recent_files: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            glass: true,
            sidebar: true,
            explorer_width_px: 240.0,
            startup: StartupMode::LastWork,
            recent_projects: Vec::new(),
            last_project: None,
            session: EditorSession::default(),
            remote_connections: Vec::new(),
            remote_keys: Vec::new(),
            remote_keepalive: true,
            remote_reconnect_attempts: 0,
            remote_reconnect_interval_secs: 5,
            database_connections: Vec::new(),
            editor_font_px: 13.0,
            ui_font_px: 13.0,
            ui_font: None,
            mono_font: None,
            background_image: None,
            background_opacity: 0.88,
            theme: ELY_DARK.to_string(),
            custom_themes: Vec::new(),
            syntax_plugins: Vec::new(),
            lsp_enabled: true,
            lsp_command: "rust-analyzer".to_string(),
            cursor_trail: true,
            cursor_glide: true,
            smooth_scroll: true,
            last_folder: None,
            recent_files: Vec::new(),
        }
    }
}

fn default_remote_keepalive() -> bool {
    true
}

fn default_remote_reconnect_interval() -> u64 {
    5
}

/// 当前平台的 PolarisCode 配置目录。
///
/// Windows 使用 `%APPDATA%\PolarisCode`，macOS 使用
/// `~/Library/Application Support/PolarisCode`，其他系统使用
/// `$XDG_CONFIG_HOME/PolarisCode` 或 `~/.config/PolarisCode`。
fn app_data_base() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))
    }
}

pub fn config_dir() -> Option<PathBuf> {
    app_data_base().map(|base| base.join("PolarisCode"))
}

/// 旧版应用目录，只用于把已有设置和密钥无损迁移到新名字。
fn legacy_config_dir() -> Option<PathBuf> {
    app_data_base().map(|base| base.join("ElyCode"))
}

/// 设置文件所在的位置（前提是平台指定了配置文件夹）。
pub fn config_path() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings.json"))
}

fn legacy_config_path() -> Option<PathBuf> {
    legacy_config_dir().map(|dir| dir.join("settings.json"))
}

/// PolarisCode 自己的 SSH 私钥库目录。
///
/// Windows 优先放在 `%LOCALAPPDATA%`，避免漫游配置把私钥同步到域服务器；
/// 其他平台跟随配置目录。
pub fn keys_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|base| base.join("PolarisCode").join("keys"))
            .or_else(|| config_dir().map(|dir| dir.join("keys")))
    } else {
        config_dir().map(|dir| dir.join("keys"))
    }
}

fn legacy_keys_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|base| base.join("ElyCode").join("keys"))
            .or_else(|| legacy_config_dir().map(|dir| dir.join("keys")))
    } else {
        legacy_config_dir().map(|dir| dir.join("keys"))
    }
}

/// 将旧目录的私钥复制到新密钥库，并把设置里的绝对路径改到新位置。
///
/// 旧目录保留不动，作为回退和备份；只有全部文件都复制成功时才改写路径，
/// 避免出现设置指向一个不存在的密钥。
fn migrate_legacy_keys(settings: &mut Settings) {
    let (Some(old), Some(new)) = (legacy_keys_dir(), keys_dir()) else {
        return;
    };
    if !old.is_dir() {
        return;
    }
    if let Err(error) = std::fs::create_dir_all(&new) {
        log::warn!("设置：无法创建新密钥库 {}：{error}", new.display());
        return;
    }
    let mut copied = true;
    match std::fs::read_dir(&old) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let source = entry.path();
                if !source.is_file() {
                    continue;
                }
                let Some(name) = source.file_name() else {
                    continue;
                };
                let target = new.join(name);
                if target.exists() {
                    continue;
                }
                if let Err(error) = std::fs::copy(&source, &target) {
                    log::warn!("设置：迁移密钥 {} 失败：{error}", source.display());
                    copied = false;
                }
            }
        }
        Err(error) => {
            log::warn!("设置：无法读取旧密钥库 {}：{error}", old.display());
            copied = false;
        }
    }
    if !copied {
        return;
    }
    for key in &mut settings.remote_keys {
        key.path = rewrite_key_path(&key.path, &old, &new);
    }
    log::info!("设置：已把旧密钥库迁移到 {}", new.display());
}

/// 把旧密钥目录前缀替换成新目录，保留其余文件名。
fn rewrite_key_path(path: &str, old: &std::path::Path, new: &std::path::Path) -> String {
    let normalized = path.replace('\\', "/");
    let old = old.to_string_lossy().replace('\\', "/");
    let new = new.to_string_lossy().replace('\\', "/");
    if normalized
        .get(..old.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(&old))
    {
        format!("{new}{}", &normalized[old.len()..])
    } else {
        path.to_string()
    }
}

/// 创建并收紧密钥库目录；Unix 上使用 0700。
pub fn ensure_keys_dir() -> Result<PathBuf, String> {
    let dir = keys_dir().ok_or_else(|| "当前平台没有可用的密钥库目录".to_string())?;
    std::fs::create_dir_all(&dir)
        .map_err(|error| format!("无法创建密钥库 {}：{error}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("无法限制密钥库权限 {}：{error}", dir.display()))?;
    }
    Ok(dir)
}

impl Settings {
    /// 修正旧设置或手改设置里的越界值，避免把无效主题/尺寸带进渲染。
    pub fn normalize(&mut self) {
        if self.theme.trim().is_empty() || !valid(&self.theme, &self.custom_themes) {
            self.theme = ELY_DARK.to_string();
        }
        self.editor_font_px = nearest(self.editor_font_px, &EDITOR_FONT_SIZES);
        self.ui_font_px = nearest(self.ui_font_px, &UI_FONT_SIZES);
        self.background_opacity = self.background_opacity.clamp(0.2, 1.0);
        self.explorer_width_px = self
            .explorer_width_px
            .clamp(EXPLORER_MIN_PX, EXPLORER_MAX_PX);
        let mut projects = std::collections::HashSet::new();
        for project in &mut self.recent_projects {
            project.path = project.path.trim().to_string();
        }
        self.recent_projects
            .retain(|project| !project.path.is_empty() && projects.insert(project.path.clone()));
        self.recent_projects
            .sort_by(|a, b| b.opened_at.cmp(&a.opened_at));
        self.recent_projects.truncate(50);
        if let Some(last) = &mut self.last_project {
            last.path = last.path.trim().to_string();
            if last.path.is_empty() {
                self.last_project = None;
            }
        }
        let mut files = std::collections::HashSet::new();
        self.session
            .open_files
            .retain(|path| !path.trim().is_empty() && files.insert(path.trim().to_string()));
        self.session.open_files = self
            .session
            .open_files
            .iter()
            .map(|path| path.trim().to_string())
            .collect();
        if self
            .session
            .active_file
            .as_deref()
            .is_some_and(|active| !self.session.open_files.iter().any(|path| path == active))
        {
            self.session.active_file = None;
        }
        let mut connection_ids = std::collections::HashSet::new();
        self.remote_reconnect_interval_secs = self.remote_reconnect_interval_secs.clamp(1, 300);
        for connection in &mut self.database_connections {
            connection.normalize();
        }
        let mut database_ids = std::collections::HashSet::new();
        for connection in &mut self.database_connections {
            if !database_ids.insert(connection.id.clone()) {
                connection.id = DatabaseConnection::new_id();
                database_ids.insert(connection.id.clone());
            }
        }
        for connection in &mut self.remote_connections {
            connection.normalize();
            if connection.id.is_empty() || !connection_ids.insert(connection.id.clone()) {
                connection.id = RemoteConnection::new_id();
                connection_ids.insert(connection.id.clone());
            }
        }
        let mut key_ids = std::collections::HashSet::new();
        self.remote_keys.retain_mut(|key| {
            key.name = key.name.trim().to_string();
            key.path = key.path.trim().to_string();
            if key.path.is_empty() {
                return false;
            }
            if key.name.is_empty() {
                key.name = PathBuf::from(&key.path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "SSH 私钥".to_string());
            }
            if key.id.is_empty() || !key_ids.insert(key.id.clone()) {
                key.id = RemoteKey::new_id();
                key_ids.insert(key.id.clone());
            }
            true
        });
        let mut user_ids = std::collections::HashSet::new();
        self.syntax_plugins
            .iter_mut()
            .for_each(SyntaxPluginSpec::normalize);
        self.syntax_plugins.retain(|plugin| {
            plugin.validate().is_ok()
                && !official_specs()
                    .iter()
                    .any(|official| official.id == plugin.id)
                && user_ids.insert(plugin.id.clone())
        });
    }
}

/// 读取设置；文件缺失或无法读取时使用 Ely 的默认值。无法解析的设置
/// 文件会原样保留在磁盘上。
pub fn load() -> Settings {
    let Some(path) = config_path() else {
        return Settings::default();
    };
    let (text, legacy) = match std::fs::read_to_string(&path) {
        Ok(text) => (text, false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(old) = legacy_config_path() else {
                return Settings::default();
            };
            match std::fs::read_to_string(&old) {
                Ok(text) => (text, true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Settings::default();
                }
                Err(error) => {
                    log::error!("设置：{} 无法读取：{error}", old.display());
                    return Settings::default();
                }
            }
        }
        Err(error) => {
            log::error!("设置：{} 无法读取：{error}", path.display());
            return Settings::default();
        }
    };
    // PowerShell 的旧版 `-Encoding utf8` 和记事本会写 UTF-8 BOM；serde 不认它。
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<Settings>(text) {
        Ok(mut settings) => {
            settings.normalize();
            if legacy {
                migrate_legacy_keys(&mut settings);
                save(&settings);
                log::info!("设置：已把旧设置迁移到 {}", path.display());
            }
            settings
        }
        Err(error) => {
            log::error!(
                "设置：{} 不是 PolarisCode 写出的 JSON：{error}",
                path.display()
            );
            Settings::default()
        }
    }
}

/// 写入设置，文件夹缺失时予以创建。
pub fn save(settings: &Settings) {
    let Some(path) = config_path() else {
        log::warn!("设置：此平台没有配置目录");
        return;
    };
    if let Some(dir) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(dir) {
            log::error!("设置：无法创建 {}：{error}", dir.display());
            return;
        }
    }
    let text = match serde_json::to_string_pretty(settings) {
        Ok(text) => text,
        Err(error) => {
            log::error!("设置：无法序列化：{error}");
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, text) {
        log::error!("设置：{} 无法写入：{error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EXPLORER_MAX_PX, EditorSession, RecentProject, Settings, StartupMode, rewrite_key_path,
    };
    use crate::{
        database::{DatabaseConnection, DatabaseEngine},
        remote::{RemoteAuth, RemoteConnection, RemoteKey},
    };

    #[test]
    fn legacy_key_paths_move_to_the_new_store() {
        let old = std::path::Path::new("C:/Users/me/AppData/Local/ElyCode/keys");
        let new = std::path::Path::new("C:/Users/me/AppData/Local/PolarisCode/keys");
        assert_eq!(
            rewrite_key_path(
                "C:\\Users\\me\\AppData\\Local\\ElyCode\\keys\\id.key",
                old,
                new
            ),
            "C:/Users/me/AppData/Local/PolarisCode/keys/id.key"
        );
        assert_eq!(
            rewrite_key_path("D:\\elsewhere\\id.key", old, new),
            "D:\\elsewhere\\id.key"
        );
    }

    #[test]
    fn defaults_are_a_dark_ely_theme_with_glass_and_no_folder() {
        let settings = Settings::default();
        assert!(settings.glass);
        assert!(settings.sidebar);
        assert!((settings.explorer_width_px - 240.0).abs() < f32::EPSILON);
        assert_eq!(settings.startup, StartupMode::LastWork);
        assert!((settings.editor_font_px - 13.0).abs() < f32::EPSILON);
        assert!((settings.ui_font_px - 13.0).abs() < f32::EPSILON);
        assert!((settings.background_opacity - 0.88).abs() < f32::EPSILON);
        assert!(settings.background_image.is_none());
        assert!(settings.ui_font.is_none());
        assert!(settings.mono_font.is_none());
        assert_eq!(settings.theme, "ely-dark");
        assert!(settings.custom_themes.is_empty());
        assert!(settings.lsp_enabled);
        assert_eq!(settings.lsp_command, "rust-analyzer");
        assert!(settings.cursor_trail);
        assert!(settings.cursor_glide);
        assert!(settings.smooth_scroll);
        assert!(settings.last_folder.is_none());
        assert!(settings.recent_files.is_empty());
        assert!(settings.recent_projects.is_empty());
        assert!(settings.last_project.is_none());
        assert!(settings.remote_connections.is_empty());
        assert!(settings.remote_keys.is_empty());
        assert!(settings.database_connections.is_empty());
        assert!(settings.remote_keepalive);
        assert_eq!(settings.remote_reconnect_attempts, 0);
        assert_eq!(settings.remote_reconnect_interval_secs, 5);
        assert_eq!(settings.session, EditorSession::default());
    }

    #[test]
    fn a_missing_settings_field_reads_the_default() {
        let settings: Settings = serde_json::from_str(r#"{"glass": false}"#).expect("JSON reads");
        assert!(!settings.glass);
        assert!(settings.sidebar);
        assert!((settings.background_opacity - 0.88).abs() < f32::EPSILON);
        assert!((settings.editor_font_px - 13.0).abs() < f32::EPSILON);
        assert!(settings.remote_keepalive);
        assert_eq!(settings.remote_reconnect_attempts, 0);
        assert_eq!(settings.remote_reconnect_interval_secs, 5);

        // 兼容移除启动项之前的旧值。
        let old: Settings =
            serde_json::from_str(r#"{"startup": "last_session"}"#).expect("旧启动值");
        assert_eq!(old.startup, StartupMode::LastWork);
        let home: Settings = serde_json::from_str(r#"{"startup": "home"}"#).expect("首页启动值");
        assert_eq!(home.startup, StartupMode::Home);
    }

    #[test]
    fn broken_theme_ids_and_font_sizes_are_normalized() {
        let mut settings = Settings {
            theme: "not-a-theme".to_string(),
            editor_font_px: 99.0,
            ui_font_px: 0.1,
            background_opacity: -1.0,
            explorer_width_px: 9999.0,
            remote_reconnect_interval_secs: 0,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.theme, "ely-dark");
        assert!((settings.editor_font_px - 24.0).abs() < f32::EPSILON);
        assert!((settings.ui_font_px - 12.0).abs() < f32::EPSILON);
        assert!((settings.background_opacity - 0.2).abs() < f32::EPSILON);
        assert!((settings.explorer_width_px - EXPLORER_MAX_PX).abs() < f32::EPSILON);
        assert_eq!(settings.remote_reconnect_interval_secs, 1);
    }

    #[test]
    fn font_sizes_round_trip_through_json() {
        let settings = Settings {
            editor_font_px: 16.0,
            ui_font_px: 15.0,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).expect("JSON writes");
        let back: Settings = serde_json::from_str(&text).expect("JSON reads");
        assert_eq!(back.editor_font_px, 16.0);
        assert_eq!(back.ui_font_px, 15.0);
    }

    #[test]
    fn remote_connections_and_keys_round_trip() {
        let mut settings = Settings {
            remote_connections: vec![RemoteConnection {
                id: "connection-1".to_string(),
                name: "  production  ".to_string(),
                host: "  example.com ".to_string(),
                port: 0,
                username: " root ".to_string(),
                auth: RemoteAuth::Key {
                    key_id: "key-1".to_string(),
                },
                remote_dir: String::new(),
            }],
            remote_keys: vec![RemoteKey {
                id: "key-1".to_string(),
                name: " deploy ".to_string(),
                path: " C:/keys/deploy ".to_string(),
                algorithm: "ssh-ed25519".to_string(),
                fingerprint: "SHA256:test".to_string(),
                encrypted: false,
                cipher: None,
                kdf_rounds: None,
                managed: false,
                created_at: 1,
            }],
            remote_keepalive: false,
            remote_reconnect_attempts: u32::MAX,
            remote_reconnect_interval_secs: 9999,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.remote_connections[0].port, 22);
        assert_eq!(settings.remote_connections[0].name, "production");
        assert_eq!(settings.remote_connections[0].remote_dir, ".");
        assert_eq!(settings.remote_connections[0].host, "example.com");
        assert_eq!(settings.remote_keys[0].path, "C:/keys/deploy");
        assert!(!settings.remote_keepalive);
        assert_eq!(settings.remote_reconnect_attempts, u32::MAX);
        assert_eq!(settings.remote_reconnect_interval_secs, 300);
        let text = serde_json::to_string(&settings).expect("JSON writes");
        let back: Settings = serde_json::from_str(&text).expect("JSON reads");
        assert_eq!(back.remote_connections, settings.remote_connections);
        assert_eq!(back.remote_keys, settings.remote_keys);
    }

    #[test]
    fn database_connections_round_trip_without_passwords() {
        let mut settings = Settings {
            database_connections: vec![
                DatabaseConnection {
                    id: "db-1".into(),
                    name: " local ".into(),
                    engine: DatabaseEngine::Sqlite,
                    file_path: " C:/data/app.sqlite ".into(),
                    ..DatabaseConnection::default()
                },
                DatabaseConnection {
                    id: "db-1".into(),
                    name: "server".into(),
                    engine: DatabaseEngine::Postgres,
                    host: " db.example.com ".into(),
                    port: 0,
                    database: " app ".into(),
                    username: " user ".into(),
                    ..DatabaseConnection::default()
                },
            ],
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(
            settings.database_connections[0].file_path,
            "C:/data/app.sqlite"
        );
        assert_eq!(settings.database_connections[1].port, 5432);
        assert_ne!(
            settings.database_connections[0].id,
            settings.database_connections[1].id
        );
        let text = serde_json::to_string(&settings).expect("JSON writes");
        assert!(!text.contains("password"));
        let back: Settings = serde_json::from_str(&text).expect("JSON reads");
        assert_eq!(back.database_connections, settings.database_connections);
    }

    #[test]
    fn recent_history_is_deduped_sorted_and_session_round_trips() {
        let settings = Settings {
            recent_projects: vec![
                RecentProject {
                    path: "C:/one".to_string(),
                    is_dir: true,
                    opened_at: 100,
                },
                RecentProject {
                    path: "C:/one".to_string(),
                    is_dir: true,
                    opened_at: 100,
                },
                RecentProject {
                    path: "C:/file.rs".to_string(),
                    is_dir: false,
                    opened_at: 200,
                },
            ],
            session: EditorSession {
                open_files: vec!["C:/file.rs".to_string(), "C:/file.rs".to_string()],
                active_file: Some("C:/file.rs".to_string()),
            },
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).expect("JSON writes");
        let mut back: Settings = serde_json::from_str(&text).expect("JSON reads");
        back.normalize();
        assert_eq!(back.recent_projects.len(), 2);
        assert_eq!(back.recent_projects[0].path, "C:/file.rs");
        assert_eq!(back.recent_projects[1].path, "C:/one");
        assert_eq!(back.session.open_files, ["C:/file.rs"]);
        assert_eq!(back.session.active_file.as_deref(), Some("C:/file.rs"));
    }
}
