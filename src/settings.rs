//! What ElyCode keeps between runs: its theme, its glass, its last folder and
//! the files it opened most recently.

use std::path::PathBuf;

use ely_gpui_component::theme::Palette;
use gpui::{Hsla, rgb};
use serde::{Deserialize, Serialize};

/// The theme the owner chose. `System` follows the window's appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// Dark text on light grounds.
    Light,
    /// Light text on dark grounds.
    Dark,
    /// Whatever the window's system appearance says.
    #[default]
    System,
}

/// 用户自定义主题里保存的主色。
///
/// 只保存 ThemeEditor 暴露的 12 个颜色；其余语法色、图表色仍取 Ely 对应模式的
/// 调色板。颜色用 `#rrggbb` 保存，便于直接阅读和手工编辑。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomPalette {
    /// 窗口底色。
    pub bg: String,
    /// 卡片、输入框的底色。
    pub surface: String,
    /// 分隔线。
    pub border: String,
    /// 正文颜色。
    pub fg: String,
    /// 次级文字。
    pub fg_muted: String,
    /// 强调色。
    pub accent: String,
    /// 强调色上的文字。
    pub on_accent: String,
    /// 焦点环。
    pub focus: String,
    /// 链接。
    pub link: String,
    /// 成功。
    pub success: String,
    /// 警告。
    pub warning: String,
    /// 危险。
    pub danger: String,
}

impl Default for CustomPalette {
    fn default() -> Self {
        Self::from_palette(&Palette::dark(false))
    }
}

fn hex_of(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u32;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(rgb.r),
        channel(rgb.g),
        channel(rgb.b)
    )
}

fn color_of(hex: &str, fallback: Hsla) -> Hsla {
    let hex = hex.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return fallback;
    }
    let Ok(value) = u32::from_str_radix(hex, 16) else {
        return fallback;
    };
    rgb(value).into()
}

impl CustomPalette {
    /// 从当前调色板取出 ThemeEditor 编辑的那 12 个颜色。
    pub fn from_palette(palette: &Palette) -> Self {
        Self {
            bg: hex_of(palette.bg),
            surface: hex_of(palette.surface),
            border: hex_of(palette.border),
            fg: hex_of(palette.fg),
            fg_muted: hex_of(palette.fg_muted),
            accent: hex_of(palette.accent),
            on_accent: hex_of(palette.on_accent),
            focus: hex_of(palette.focus),
            link: hex_of(palette.link),
            success: hex_of(palette.success),
            warning: hex_of(palette.warning),
            danger: hex_of(palette.danger),
        }
    }

    /// 把保存的颜色覆盖到 `base` 上；无效的十六进制值保留 `base` 的原色。
    pub fn apply(&self, mut base: Palette) -> Palette {
        base.bg = color_of(&self.bg, base.bg);
        base.surface = color_of(&self.surface, base.surface);
        base.border = color_of(&self.border, base.border);
        base.fg = color_of(&self.fg, base.fg);
        base.fg_muted = color_of(&self.fg_muted, base.fg_muted);
        base.accent = color_of(&self.accent, base.accent);
        base.on_accent = color_of(&self.on_accent, base.on_accent);
        base.focus = color_of(&self.focus, base.focus);
        base.link = color_of(&self.link, base.link);
        base.success = color_of(&self.success, base.success);
        base.warning = color_of(&self.warning, base.warning);
        base.danger = color_of(&self.danger, base.danger);
        base
    }
}

/// Everything kept between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The theme chosen in Settings.
    pub theme: ThemeChoice,
    /// Whether the window and its furniture show the desktop through them.
    pub glass: bool,
    /// Whether the explorer column is open.
    pub sidebar: bool,
    /// The editor text size against Ely's base, between 0.8 and 1.6.
    pub editor_scale: f32,
    /// 界面字体族；`None` 用 Ely 的 Inter。
    pub ui_font: Option<String>,
    /// 代码字体族；`None` 用 Ely 的 JetBrains Mono。
    pub mono_font: Option<String>,
    /// 背景图片的绝对路径。
    pub background_image: Option<String>,
    /// 背景图片与半透明面板的透明度，0.2–1.0。
    pub background_opacity: f32,
    /// 浅色模式的自定义主色。
    pub custom_light: Option<CustomPalette>,
    /// 深色模式的自定义主色。
    pub custom_dark: Option<CustomPalette>,
    /// 是否启用 LSP。
    pub lsp_enabled: bool,
    /// LSP 服务器命令；空时使用 rust-analyzer。
    pub lsp_command: String,
    /// The last folder opened, as a path.
    pub last_folder: Option<String>,
    /// Recently opened files, newest first, as absolute paths.
    pub recent_files: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            glass: true,
            sidebar: true,
            editor_scale: 1.0,
            ui_font: None,
            mono_font: None,
            background_image: None,
            background_opacity: 0.88,
            custom_light: None,
            custom_dark: None,
            lsp_enabled: true,
            lsp_command: "rust-analyzer".to_string(),
            last_folder: None,
            recent_files: Vec::new(),
        }
    }
}

/// Where the settings file lives, if the platform names a config folder.
///
/// Windows keeps it under `%APPDATA%`, macOS under
/// `~/Library/Application Support`, and other systems under
/// `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))
    }?;
    Some(base.join("ElyCode").join("settings.json"))
}

/// Reads the settings, or Ely's defaults when the file is missing or does not
/// read. A settings file that does not parse is left on disk untouched.
pub fn load() -> Settings {
    let Some(path) = config_path() else {
        return Settings::default();
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Settings::default();
        }
        Err(error) => {
            log::error!("settings: {} does not read: {error}", path.display());
            return Settings::default();
        }
    };
    match serde_json::from_str(&text) {
        Ok(settings) => settings,
        Err(error) => {
            log::error!(
                "settings: {} is not the JSON this editor writes: {error}",
                path.display()
            );
            Settings::default()
        }
    }
}

/// Writes the settings, creating their folder when it is missing.
pub fn save(settings: &Settings) {
    let Some(path) = config_path() else {
        log::warn!("settings: this platform names no config folder");
        return;
    };
    if let Some(dir) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(dir) {
            log::error!("settings: {} does not make: {error}", dir.display());
            return;
        }
    }
    let text = match serde_json::to_string_pretty(settings) {
        Ok(text) => text,
        Err(error) => {
            log::error!("settings: the settings do not write: {error}");
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, text) {
        log::error!("settings: {} does not write: {error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{CustomPalette, Settings, ThemeChoice};
    use ely_gpui_component::theme::Palette;
    use gpui::Hsla;

    fn close(a: Hsla, b: Hsla) -> bool {
        let (a, b) = (a.to_rgb(), b.to_rgb());
        (a.r - b.r).abs() < 0.01
            && (a.g - b.g).abs() < 0.01
            && (a.b - b.b).abs() < 0.01
    }

    #[test]
    fn defaults_are_a_system_theme_with_glass_and_no_folder() {
        let settings = Settings::default();
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(settings.glass);
        assert!(settings.sidebar);
        assert!((settings.editor_scale - 1.0).abs() < f32::EPSILON);
        assert!((settings.background_opacity - 0.88).abs() < f32::EPSILON);
        assert!(settings.background_image.is_none());
        assert!(settings.ui_font.is_none());
        assert!(settings.mono_font.is_none());
        assert!(settings.custom_light.is_none());
        assert!(settings.custom_dark.is_none());
        assert!(settings.lsp_enabled);
        assert_eq!(settings.lsp_command, "rust-analyzer");
        assert!(settings.last_folder.is_none());
        assert!(settings.recent_files.is_empty());
    }

    #[test]
    fn a_missing_theme_field_reads_the_default() {
        let settings: Settings = serde_json::from_str(r#"{"glass": false}"#).expect("JSON reads");
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(!settings.glass);
        assert!(settings.sidebar);
        assert!((settings.background_opacity - 0.88).abs() < f32::EPSILON);
    }

    #[test]
    fn every_choice_round_trips_through_json() {
        for choice in [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::System] {
            let settings = Settings {
                theme: choice,
                ..Settings::default()
            };
            let text = serde_json::to_string(&settings).expect("JSON writes");
            let back: Settings = serde_json::from_str(&text).expect("JSON reads");
            assert_eq!(back.theme, choice);
        }
    }

    #[test]
    fn a_custom_palette_keeps_the_main_colors() {
        let palette = Palette::dark(false);
        let saved = CustomPalette::from_palette(&palette);
        let restored = saved.apply(Palette::light(false));
        assert!(close(restored.bg, palette.bg));
        assert!(close(restored.surface, palette.surface));
        assert!(close(restored.accent, palette.accent));
        assert!(close(restored.danger, palette.danger));
    }

    #[test]
    fn a_broken_color_keeps_the_base() {
        let mut saved = CustomPalette::default();
        saved.bg = "not-a-color".into();
        let base = Palette::dark(false);
        let restored = saved.apply(base.clone());
        assert!(close(restored.bg, base.bg));
    }
}
