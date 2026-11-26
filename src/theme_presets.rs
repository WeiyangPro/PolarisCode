//! 编辑器与界面的预设主题。
//!
//! 主题色来自 ELYTerminal 使用的 iTerm2-Color-Schemes 配色（MIT，见
//! `assets/themes/LICENSE`），再映射到 Ely 的 `Palette` 与语法色。Ely 本身的
//! 浅色/深色主题始终排在最前，保证没有外部配色时也能完整显示。

use std::sync::LazyLock;

use ely_gpui_component::theme::{Mix, Mode, Palette, Syntax};
use gpui::{Hsla, Rgba};

use crate::settings::CustomPalette;

/// 浅色模式默认主题。
pub const LIGHT_DEFAULT: &str = "ely-light";
/// 深色模式默认主题。
pub const DARK_DEFAULT: &str = "ely-dark";
/// 自定义主题的保留 id。
pub const CUSTOM: &str = "custom";

/// 一套可以直接套到界面上的主题。
#[derive(Clone)]
pub struct ThemePreset {
    /// 稳定 id，写进设置文件。
    pub id: &'static str,
    /// 卡片和菜单里显示的名称。
    pub name: &'static str,
    /// 是否用于深色模式。
    pub dark: bool,
    /// 完整的 Ely 界面与语法调色板。
    pub palette: Palette,
}

/// 主题文件的清单：id、显示名、内嵌文本。
const FILES: [(&str, &str, &str); 12] = [
    (
        "catppuccin-mocha",
        "Catppuccin Mocha",
        include_str!("../assets/themes/catppuccin-mocha"),
    ),
    (
        "catppuccin-macchiato",
        "Catppuccin Macchiato",
        include_str!("../assets/themes/catppuccin-macchiato"),
    ),
    (
        "catppuccin-frappe",
        "Catppuccin Frappé",
        include_str!("../assets/themes/catppuccin-frappe"),
    ),
    (
        "catppuccin-latte",
        "Catppuccin Latte",
        include_str!("../assets/themes/catppuccin-latte"),
    ),
    (
        "tokyo-night",
        "Tokyo Night",
        include_str!("../assets/themes/tokyo-night"),
    ),
    (
        "dracula",
        "Dracula",
        include_str!("../assets/themes/dracula"),
    ),
    ("nord", "Nord", include_str!("../assets/themes/nord")),
    (
        "gruvbox-dark",
        "Gruvbox Dark",
        include_str!("../assets/themes/gruvbox-dark"),
    ),
    (
        "rose-pine",
        "Rosé Pine",
        include_str!("../assets/themes/rose-pine"),
    ),
    (
        "solarized-light",
        "Solarized Light",
        include_str!("../assets/themes/solarized-light"),
    ),
    (
        "one-light",
        "One Light",
        include_str!("../assets/themes/one-light"),
    ),
    (
        "kanagawa-wave",
        "Kanagawa Wave",
        include_str!("../assets/themes/kanagawa-wave"),
    ),
];

static THEMES: LazyLock<Vec<ThemePreset>> = LazyLock::new(|| {
    let mut themes = vec![
        ThemePreset {
            id: LIGHT_DEFAULT,
            name: "Ely Light",
            dark: false,
            palette: Palette::light(false),
        },
        ThemePreset {
            id: DARK_DEFAULT,
            name: "Ely Dark",
            dark: true,
            palette: Palette::dark(false),
        },
    ];
    themes.extend(FILES.iter().map(|(id, name, text)| {
        let colors = parse(text).unwrap_or_else(|error| panic!("内置主题 {id}：{error}"));
        ThemePreset {
            id,
            name,
            dark: colors.background.l < 0.5,
            palette: build_palette(&colors),
        }
    }));
    themes
});

/// 所有预设主题，Ely 的两套在最前。
pub fn all() -> &'static [ThemePreset] {
    &THEMES
}

/// 按 id 找预设主题。
pub fn find(id: &str) -> Option<&'static ThemePreset> {
    all().iter().find(|theme| theme.id == id)
}

/// 某一模式的 Ely 基准调色板。
pub fn base(mode: Mode) -> Palette {
    match mode {
        Mode::Light => Palette::light(false),
        Mode::Dark => Palette::dark(false),
    }
}

/// 解析设置里保存的主题 id，得到当前模式应使用的完整调色板。
///
/// `custom` 只在 id 为 [`CUSTOM`] 时参与；无效 id 回退到 Ely 对应模式。
pub fn resolve(id: &str, mode: Mode, custom: Option<&CustomPalette>) -> Palette {
    if id == CUSTOM {
        let base = base(mode);
        return custom.map_or(base.clone(), |palette| palette.apply(base));
    }
    match find(id) {
        Some(theme) if theme.dark == (mode == Mode::Dark) => theme.palette.clone(),
        _ => base(mode),
    }
}

/// 主题 id 是否可用于某个模式；自定义主题总是允许。
pub fn valid_for(id: &str, dark: bool) -> bool {
    id == CUSTOM || find(id).is_some_and(|theme| theme.dark == dark)
}

struct TerminalColors {
    background: Hsla,
    foreground: Hsla,
    cursor: Hsla,
    selection: Hsla,
    ansi: [Hsla; 16],
}

fn parse(text: &str) -> Result<TerminalColors, String> {
    let mut ansi: [Option<Hsla>; 16] = [None; 16];
    let mut background = None;
    let mut foreground = None;
    let mut cursor = None;
    let mut selection = None;
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("`{line}` 缺少 `=`"))?;
        let (key, value) = (key.trim(), value.trim());
        if key == "palette" {
            let (index, color) = value
                .split_once('=')
                .ok_or_else(|| format!("`{line}` 缺少调色板序号"))?;
            let index: usize = index
                .trim()
                .parse()
                .map_err(|_| format!("`{line}` 的调色板序号无效"))?;
            if index >= 16 {
                return Err(format!("调色板序号 {index} 超过 15"));
            }
            ansi[index] = Some(hex(color)?);
            continue;
        }
        let color = hex(value)?;
        match key {
            "background" => background = Some(color),
            "foreground" => foreground = Some(color),
            "cursor-color" => cursor = Some(color),
            "selection-background" => selection = Some(color),
            _ => {}
        }
    }
    let mut colors = [Hsla::default(); 16];
    for (index, color) in ansi.iter().enumerate() {
        colors[index] = color.ok_or_else(|| format!("缺少调色板 {index}"))?;
    }
    Ok(TerminalColors {
        background: background.ok_or("缺少 background")?,
        foreground: foreground.ok_or("缺少 foreground")?,
        cursor: cursor.ok_or("缺少 cursor-color")?,
        selection: selection.ok_or("缺少 selection-background")?,
        ansi: colors,
    })
}

fn hex(text: &str) -> Result<Hsla, String> {
    let digits = text
        .strip_prefix('#')
        .ok_or_else(|| format!("`{text}` 不是 #rrggbb"))?;
    if digits.len() != 6 {
        return Err(format!("`{text}` 不是 #rrggbb"));
    }
    let value = u32::from_str_radix(digits, 16).map_err(|_| format!("`{text}` 不是十六进制"))?;
    let channel = |shift: u32| ((value >> shift) & 0xff) as f32 / 255.0;
    Ok(Rgba {
        r: channel(16),
        g: channel(8),
        b: channel(0),
        a: 1.0,
    }
    .into())
}

fn build_palette(colors: &TerminalColors) -> Palette {
    let dark = colors.background.l < 0.5;
    let mut palette = if dark {
        Palette::dark(false)
    } else {
        Palette::light(false)
    };
    let (bg, fg) = (colors.background, colors.foreground);
    let tone = |share: f32| bg.mix(&fg, share);
    palette.bg = bg;
    palette.surface = tone(0.055);
    palette.sunken = tone(0.09);
    palette.overlay = tone(0.13);
    palette.hover = fg.opacity(0.08);
    palette.active = fg.opacity(0.14);
    palette.border = tone(0.17);
    palette.border_strong = tone(0.32);
    palette.fg = fg;
    palette.fg_muted = fg.mix(&bg, 0.3);
    palette.fg_subtle = fg.mix(&bg, 0.46);
    palette.fg_disabled = fg.mix(&bg, 0.6);
    let accent = colors.ansi[4];
    palette.accent = accent;
    palette.accent_hover = accent.mix(&fg, 0.16);
    palette.on_accent = if accent.l > 0.55 {
        Hsla::black()
    } else {
        Hsla::white()
    };
    palette.on_media = if dark { Hsla::white() } else { Hsla::black() };
    palette.focus = colors.cursor;
    palette.link = colors.ansi[6];
    palette.selection = colors.selection;
    palette.success = colors.ansi[2];
    palette.warning = colors.ansi[3];
    palette.danger = colors.ansi[1];
    palette.info = colors.ansi[4];
    palette.success_subtle = palette.success.mix(&bg, 0.84);
    palette.warning_subtle = palette.warning.mix(&bg, 0.84);
    palette.danger_subtle = palette.danger.mix(&bg, 0.84);
    palette.info_subtle = palette.info.mix(&bg, 0.84);
    palette.backdrop = bg.opacity(0.64);
    palette.media_backdrop = Hsla::black().opacity(0.82);
    palette.shimmer = fg.opacity(0.055);
    palette.glass = bg.opacity(0.72);
    palette.shadow = Hsla::black().opacity(0.5);
    palette.tooltip_bg = palette.overlay;
    palette.tooltip_fg = fg;
    palette.chart = [
        colors.ansi[4],
        colors.ansi[6],
        colors.ansi[3],
        colors.ansi[5],
        colors.ansi[2],
        colors.ansi[1],
        colors.ansi[9],
        colors.ansi[14],
    ];
    palette.ansi = colors.ansi;
    palette.syntax = Syntax {
        keyword: colors.ansi[5],
        string: colors.ansi[2],
        number: colors.ansi[3],
        comment: colors.ansi[8],
        function: colors.ansi[4],
        type_name: colors.ansi[6],
        constant: colors.ansi[3],
        property: colors.ansi[4],
        tag: colors.ansi[1],
        attribute: colors.ansi[3],
        operator: colors.ansi[7],
        punctuation: palette.fg_muted,
        variable: fg,
    };
    palette
}

#[cfg(test)]
mod tests {
    use super::{CUSTOM, all, base, find, resolve, valid_for};
    use ely_gpui_component::theme::{Mode, Palette};
    use std::collections::BTreeSet;

    #[test]
    fn every_preset_has_a_unique_id_and_a_face() {
        let ids: BTreeSet<_> = all().iter().map(|theme| theme.id).collect();
        assert_eq!(ids.len(), all().len());
        assert!(all().iter().any(|theme| theme.dark));
        assert!(all().iter().any(|theme| !theme.dark));
        for theme in all() {
            assert_ne!(theme.palette.bg, theme.palette.fg, "{}", theme.id);
            assert!(theme.palette.syntax.keyword.a > 0.0);
        }
    }

    #[test]
    fn the_defaults_are_ely() {
        assert!(find(super::LIGHT_DEFAULT).is_some_and(|theme| !theme.dark));
        assert!(find(super::DARK_DEFAULT).is_some_and(|theme| theme.dark));
        assert_eq!(
            resolve(super::LIGHT_DEFAULT, Mode::Light, None).bg,
            Palette::light(false).bg
        );
        assert_eq!(
            resolve(super::DARK_DEFAULT, Mode::Dark, None).bg,
            Palette::dark(false).bg
        );
    }

    #[test]
    fn a_theme_from_the_wrong_mode_falls_back() {
        assert!(!valid_for(super::DARK_DEFAULT, false));
        assert!(valid_for(CUSTOM, false));
        assert_eq!(
            resolve(super::DARK_DEFAULT, Mode::Light, None).bg,
            base(Mode::Light).bg
        );
    }

    #[test]
    fn a_custom_palette_overrides_the_base() {
        let mut custom = crate::settings::CustomPalette::from_palette(&Palette::light(false));
        custom.bg = "#123456".to_string();
        let palette = resolve(CUSTOM, Mode::Light, Some(&custom));
        assert_eq!(palette.bg, super::hex("#123456").expect("颜色可解析"));
    }
}
