//! 编辑器与界面的预设主题。
//!
//! 主题色来自 ELYTerminal 使用的 iTerm2-Color-Schemes 配色（MIT，见
//! `assets/themes/LICENSE`），再映射到 Ely 的 `Palette` 与语法色。Ely 本身的
//! 浅色/深色主题始终排在最前，保证没有外部配色时也能完整显示。

use std::sync::LazyLock;

use ely_gpui_component::theme::{Mix, Mode, Palette, Syntax};
use gpui::{Hsla, Rgba};

use crate::settings::CustomPalette;

/// 跟随系统的 Ely 自动主题。
pub const AUTO: &str = "ely-auto";
/// 浅色模式默认主题。
pub const LIGHT_DEFAULT: &str = "ely-light";
/// 深色模式默认主题。
pub const DARK_DEFAULT: &str = "ely-dark";
/// 自定义浅色主题。
pub const CUSTOM_LIGHT: &str = "custom-light";
/// 自定义深色主题。
pub const CUSTOM_DARK: &str = "custom-dark";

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

/// 主题自身的明暗；自动主题取系统外观。
pub fn mode_of(id: &str, system: Mode) -> Mode {
    match id {
        AUTO => system,
        CUSTOM_LIGHT => Mode::Light,
        CUSTOM_DARK => Mode::Dark,
        _ => match find(id) {
            Some(theme) if theme.dark => Mode::Dark,
            Some(_) => Mode::Light,
            None => system,
        },
    }
}

/// 解析设置里保存的主题 id，得到应使用的模式与完整调色板。
///
/// `ely-auto` 跟随系统并使用 Ely 对应浅色/深色调色板；`custom-light` /
/// `custom-dark` 使用保存的自定义主色。无效 id 回退到 Ely 自动主题。
pub fn resolve(
    id: &str,
    system: Mode,
    custom_light: Option<&CustomPalette>,
    custom_dark: Option<&CustomPalette>,
) -> (Mode, Palette) {
    match id {
        AUTO => (system, base(system)),
        CUSTOM_LIGHT => {
            let base = base(Mode::Light);
            let palette = match custom_light {
                Some(custom) => custom.apply(base),
                None => base,
            };
            (Mode::Light, palette)
        }
        CUSTOM_DARK => {
            let base = base(Mode::Dark);
            let palette = match custom_dark {
                Some(custom) => custom.apply(base),
                None => base,
            };
            (Mode::Dark, palette)
        }
        _ => match find(id) {
            Some(theme) => (
                if theme.dark { Mode::Dark } else { Mode::Light },
                theme.palette.clone(),
            ),
            None => (system, base(system)),
        },
    }
}

/// 主题 id 是否有效；自动主题与两个自定义槽总是有效。
pub fn valid(id: &str) -> bool {
    matches!(id, AUTO | CUSTOM_LIGHT | CUSTOM_DARK) || find(id).is_some()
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
    use super::{AUTO, CUSTOM_DARK, CUSTOM_LIGHT, all, base, find, mode_of, resolve, valid};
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
            assert!(valid(theme.id), "{}", theme.id);
        }
    }

    #[test]
    fn the_auto_theme_follows_the_system() {
        assert!(find(super::LIGHT_DEFAULT).is_some_and(|theme| !theme.dark));
        assert!(find(super::DARK_DEFAULT).is_some_and(|theme| theme.dark));
        assert_eq!(mode_of(AUTO, Mode::Light), Mode::Light);
        assert_eq!(mode_of(AUTO, Mode::Dark), Mode::Dark);
        assert_eq!(
            resolve(AUTO, Mode::Dark, None, None),
            (Mode::Dark, Palette::dark(false))
        );
        assert_eq!(
            resolve(AUTO, Mode::Light, None, None),
            (Mode::Light, Palette::light(false))
        );
    }

    #[test]
    fn a_preset_determines_its_own_mode() {
        assert_eq!(mode_of(super::DARK_DEFAULT, Mode::Light), Mode::Dark);
        assert_eq!(mode_of("catppuccin-mocha", Mode::Light), Mode::Dark);
        assert_eq!(mode_of("catppuccin-latte", Mode::Dark), Mode::Light);
        assert!(!valid("not-a-theme"));
        let (mode, palette) = resolve(super::DARK_DEFAULT, Mode::Light, None, None);
        assert_eq!(mode, Mode::Dark);
        assert_eq!(palette.bg, base(Mode::Dark).bg);
    }

    #[test]
    fn a_custom_palette_overrides_its_base() {
        let mut custom = crate::settings::CustomPalette::from_palette(&Palette::light(false));
        custom.bg = "#123456".to_string();
        let (mode, palette) = resolve(CUSTOM_LIGHT, Mode::Dark, Some(&custom), None);
        assert_eq!(mode, Mode::Light);
        assert_eq!(palette.bg, super::hex("#123456").expect("颜色可解析"));
        assert!(valid(CUSTOM_DARK));
        let (mode, palette) = resolve(CUSTOM_DARK, Mode::Light, None, None);
        assert_eq!(mode, Mode::Dark);
        assert_eq!(palette.bg, Palette::dark(false).bg);
    }
}
