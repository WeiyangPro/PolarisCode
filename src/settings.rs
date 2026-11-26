//! ElyCode 在多次运行之间保留的内容：主题、玻璃效果、上次打开的文件夹
//! 以及最近打开的文件。

use std::path::PathBuf;

use ely_gpui_component::theme::{Density, Palette};
use gpui::{Hsla, rgb};
use serde::{Deserialize, Serialize};

/// 用户选择的主题。`System` 跟随窗口的外观。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// 浅色背景上的深色文字。
    Light,
    /// 深色背景上的浅色文字。
    Dark,
    /// 跟随窗口的系统外观。
    #[default]
    System,
}

/// 保存下来的界面密度；与 Ely 的 `Density` 一一对应。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeDensity {
    /// 控件更紧凑。
    Compact,
    /// Ely 默认密度。
    #[default]
    Standard,
    /// 控件更宽松。
    Comfortable,
}

impl ThemeDensity {
    /// 转成 Ely 主题使用的密度。
    pub fn density(self) -> Density {
        match self {
            Self::Compact => Density::Compact,
            Self::Standard => Density::Standard,
            Self::Comfortable => Density::Comfortable,
        }
    }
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
    /// ThemeEditor 暴露的 12 个主色的中文名，按字段顺序排列。
    pub const SLOT_NAMES: [&'static str; 12] = [
        "背景",
        "卡片",
        "分隔线",
        "正文",
        "次级文字",
        "强调色",
        "强调色文字",
        "焦点",
        "链接",
        "成功",
        "警告",
        "危险",
    ];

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

    /// 第 `slot` 个主色；越界时取强调色。
    pub fn slot(&self, slot: usize) -> Hsla {
        let fallback = color_of(&self.accent, Hsla::white());
        match slot {
            0 => color_of(&self.bg, fallback),
            1 => color_of(&self.surface, fallback),
            2 => color_of(&self.border, fallback),
            3 => color_of(&self.fg, fallback),
            4 => color_of(&self.fg_muted, fallback),
            5 => color_of(&self.accent, fallback),
            6 => color_of(&self.on_accent, fallback),
            7 => color_of(&self.focus, fallback),
            8 => color_of(&self.link, fallback),
            9 => color_of(&self.success, fallback),
            10 => color_of(&self.warning, fallback),
            11 => color_of(&self.danger, fallback),
            _ => fallback,
        }
    }

    /// 改写第 `slot` 个主色；越界时忽略。
    pub fn set_slot(&mut self, slot: usize, color: Hsla) {
        let value = hex_of(color);
        match slot {
            0 => self.bg = value,
            1 => self.surface = value,
            2 => self.border = value,
            3 => self.fg = value,
            4 => self.fg_muted = value,
            5 => self.accent = value,
            6 => self.on_accent = value,
            7 => self.focus = value,
            8 => self.link = value,
            9 => self.success = value,
            10 => self.warning = value,
            11 => self.danger = value,
            _ => {}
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

/// 在多次运行之间保留的所有内容。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 在设置中选择的主题。
    pub theme: ThemeChoice,
    /// 窗口及其部件是否透出桌面。
    pub glass: bool,
    /// 资源管理器栏是否打开。
    pub sidebar: bool,
    /// 相对于 Ely 基准的编辑器文字大小，介于 0.8 和 1.6 之间。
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
    /// 浅色模式选中的预设主题 id；`custom` 使用 `custom_light`。
    pub light_theme: String,
    /// 深色模式选中的预设主题 id；`custom` 使用 `custom_dark`。
    pub dark_theme: String,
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
    /// 主题编辑器的界面密度。
    pub ui_density: ThemeDensity,
    /// 主题编辑器的圆角缩放。
    pub ui_radius_scale: f32,
    /// 主题编辑器的界面字号缩放。
    pub ui_font_scale: f32,
    /// 是否开启高对比度。
    pub ui_high_contrast: bool,
    /// 是否减少动效。
    pub ui_reduced_motion: bool,
    /// 上次打开的文件夹，为路径形式。
    pub last_folder: Option<String>,
    /// 最近打开的文件，最新的在前，为绝对路径。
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
            light_theme: "ely-light".to_string(),
            dark_theme: "ely-dark".to_string(),
            lsp_enabled: true,
            lsp_command: "rust-analyzer".to_string(),
            cursor_trail: true,
            cursor_glide: true,
            smooth_scroll: true,
            ui_density: ThemeDensity::Standard,
            ui_radius_scale: 1.0,
            ui_font_scale: 1.0,
            ui_high_contrast: false,
            ui_reduced_motion: false,
            last_folder: None,
            recent_files: Vec::new(),
        }
    }
}

/// 设置文件所在的位置（前提是平台指定了配置文件夹）。
///
/// Windows 将它保存在 `%APPDATA%` 下，macOS 保存在
/// `~/Library/Application Support` 下，其他系统则保存在
/// `$XDG_CONFIG_HOME` 或 `~/.config` 下。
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

impl Settings {
    /// 修正旧设置或手改设置里的越界值，避免把无效主题/尺寸带进渲染。
    pub fn normalize(&mut self) {
        if self.light_theme.trim().is_empty()
            || (self.light_theme == "custom" && self.custom_light.is_none())
        {
            self.light_theme = "ely-light".to_string();
        }
        if self.dark_theme.trim().is_empty()
            || (self.dark_theme == "custom" && self.custom_dark.is_none())
        {
            self.dark_theme = "ely-dark".to_string();
        }
        self.editor_scale = self.editor_scale.clamp(0.8, 1.6);
        self.background_opacity = self.background_opacity.clamp(0.2, 1.0);
        self.ui_radius_scale = self.ui_radius_scale.clamp(0.0, 2.0);
        self.ui_font_scale = self.ui_font_scale.clamp(0.85, 1.3);
    }
}

/// 读取设置；文件缺失或无法读取时使用 Ely 的默认值。无法解析的设置
/// 文件会原样保留在磁盘上。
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
            log::error!("设置：{} 无法读取：{error}", path.display());
            return Settings::default();
        }
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(mut settings) => {
            settings.normalize();
            settings
        }
        Err(error) => {
            log::error!("设置：{} 不是 ElyCode 写出的 JSON：{error}", path.display());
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
    use super::{CustomPalette, Settings, ThemeChoice};
    use ely_gpui_component::theme::Palette;
    use gpui::Hsla;

    fn close(a: Hsla, b: Hsla) -> bool {
        let (a, b) = (a.to_rgb(), b.to_rgb());
        (a.r - b.r).abs() < 0.01 && (a.g - b.g).abs() < 0.01 && (a.b - b.b).abs() < 0.01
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
        assert!(settings.cursor_trail);
        assert!(settings.cursor_glide);
        assert!(settings.smooth_scroll);
        assert_eq!(settings.light_theme, "ely-light");
        assert_eq!(settings.dark_theme, "ely-dark");
        assert_eq!(settings.ui_density, super::ThemeDensity::Standard);
        assert!((settings.ui_radius_scale - 1.0).abs() < f32::EPSILON);
        assert!((settings.ui_font_scale - 1.0).abs() < f32::EPSILON);
        assert!(!settings.ui_high_contrast);
        assert!(!settings.ui_reduced_motion);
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
    fn broken_theme_slots_and_dimensions_are_normalized() {
        let mut settings = Settings {
            light_theme: "custom".to_string(),
            dark_theme: String::new(),
            editor_scale: 9.0,
            background_opacity: -1.0,
            ui_radius_scale: 5.0,
            ui_font_scale: 0.1,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.light_theme, "ely-light");
        assert_eq!(settings.dark_theme, "ely-dark");
        assert!((settings.editor_scale - 1.6).abs() < f32::EPSILON);
        assert!((settings.background_opacity - 0.2).abs() < f32::EPSILON);
        assert!((settings.ui_radius_scale - 2.0).abs() < f32::EPSILON);
        assert!((settings.ui_font_scale - 0.85).abs() < f32::EPSILON);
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
    fn a_custom_palette_writes_each_slot_back() {
        let mut saved = CustomPalette::from_palette(&Palette::light(false));
        let red = gpui::rgb(0xff0000).into();
        for slot in 0..CustomPalette::SLOT_NAMES.len() {
            saved.set_slot(slot, red);
            assert!(close(saved.slot(slot), red), "slot {slot}");
        }
        assert!(!CustomPalette::SLOT_NAMES[0].is_empty());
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
