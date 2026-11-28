//! 编辑器与界面的预设主题。
//!
//! 主题色来自 ELYTerminal 使用的 iTerm2-Color-Schemes 配色（MIT，见
//! `assets/themes/LICENSE`），再映射到 Ely 的 `Palette` 与语法色。Ely 本身的
//! 浅色/深色主题始终排在最前，保证没有外部配色时也能完整显示。

use std::sync::LazyLock;

use ely_gpui_component::theme::{Mix, Mode, Palette, Syntax};
use gpui::{Hsla, Rgba, SharedString};
use serde::{Deserialize, Serialize};

/// 自定义主题 id 的前缀。
pub const CUSTOM_PREFIX: &str = "custom-";
/// Ely 浅色主题 id。
pub const ELY_LIGHT: &str = "ely-light";
/// Ely 深色主题 id。
pub const ELY_DARK: &str = "ely-dark";
/// 自定义主题的编辑槽位：5 个语义色 + 16 个 ANSI 色 + 选中文字。
pub const CUSTOM_SLOTS: usize = 22;
/// 选中文字槽位。
pub const CUSTOM_SELECTED_TEXT_SLOT: usize = 21;

/// 一套可以直接套到界面上的主题。
#[derive(Clone)]
pub struct ThemePreset {
    /// 稳定 id，写进设置文件。
    pub id: SharedString,
    /// 卡片和菜单里显示的名称。
    pub name: SharedString,
    /// 是否用于深色界面。
    pub dark: bool,
    /// 完整的 Ely 界面与语法调色板。
    pub palette: Palette,
}

/// 用户创建的主题；保留 ELYTerminal 的 21 个槽位，并增加选中文字色。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomTheme {
    /// `custom-<数字>`。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 背景。
    pub background: String,
    /// 前景。
    pub foreground: String,
    /// 光标。
    pub cursor: String,
    /// 光标上的文字。
    pub cursor_text: String,
    /// 选择背景。
    pub selection: String,
    /// ANSI 0–15。
    pub ansi: [String; 16],
    /// 选中状态的 UI 文字颜色；空时使用自动对比色。
    #[serde(default)]
    pub selected_text: String,
}

impl CustomTheme {
    /// 复制 Ely Dark，生成下一个 `custom-N`；`name` 由调用方给。
    pub fn from_ely_dark(taken: &[Self], name: String) -> Self {
        let base = find("ely-dark").expect("Ely Dark 是内置主题");
        let next = taken
            .iter()
            .filter_map(|theme| theme.id.strip_prefix(CUSTOM_PREFIX)?.parse::<u32>().ok())
            .max()
            .map_or(1, |most| most + 1);
        Self {
            id: format!("{CUSTOM_PREFIX}{next}"),
            name,
            background: text(base.palette.bg),
            foreground: text(base.palette.fg),
            cursor: text(base.palette.focus),
            cursor_text: text(base.palette.bg),
            selection: text(base.palette.selection),
            ansi: base.palette.ansi.map(text),
            // 留空表示根据强调色自动选择黑/白；用户可在自定义主题里覆盖。
            selected_text: String::new(),
        }
    }

    /// 某个槽位的颜色文本。
    pub fn slot(&self, slot: usize) -> &str {
        match slot {
            0 => &self.background,
            1 => &self.foreground,
            2 => &self.cursor,
            3 => &self.cursor_text,
            4 => &self.selection,
            5..=20 => &self.ansi[slot - 5],
            CUSTOM_SELECTED_TEXT_SLOT => &self.selected_text,
            _ => panic!("自定义主题没有槽位 {slot}"),
        }
    }

    /// 某个槽位的颜色；无效时回退到白色。
    pub fn color(&self, slot: usize) -> Hsla {
        if slot == CUSTOM_SELECTED_TEXT_SLOT && self.selected_text.trim().is_empty() {
            return self
                .preset()
                .map_or(Hsla::white(), |theme| theme.palette.on_accent);
        }
        hex(self.slot(slot)).unwrap_or(Hsla::white())
    }

    /// 改写某个槽位。
    pub fn set(&mut self, slot: usize, color: Hsla) {
        let value = text(color);
        match slot {
            0 => self.background = value,
            1 => self.foreground = value,
            2 => self.cursor = value,
            3 => self.cursor_text = value,
            4 => self.selection = value,
            5..=20 => self.ansi[slot - 5] = value,
            CUSTOM_SELECTED_TEXT_SLOT => self.selected_text = value,
            _ => panic!("自定义主题没有槽位 {slot}"),
        }
    }

    /// 解析成可用于卡片和界面的主题；颜色不合法时返回 `None`。
    pub fn preset(&self) -> Option<ThemePreset> {
        if !self.id.starts_with(CUSTOM_PREFIX) || self.name.trim().is_empty() {
            return None;
        }
        let mut ansi = [Hsla::default(); 16];
        for (index, color) in ansi.iter_mut().enumerate() {
            *color = hex(self.slot(5 + index)).ok()?;
        }
        let colors = TerminalColors {
            background: hex(self.slot(0)).ok()?,
            foreground: hex(self.slot(1)).ok()?,
            cursor: hex(self.slot(2)).ok()?,
            selection: hex(self.slot(4)).ok()?,
            ansi,
        };
        let dark = colors.background.l < 0.5;
        let mut palette = build_palette(&colors);
        if !self.selected_text.trim().is_empty()
            && let Ok(color) = hex(&self.selected_text)
        {
            palette.on_accent = color;
        }
        Some(ThemePreset {
            id: SharedString::from(self.id.clone()),
            name: SharedString::from(self.name.clone()),
            dark,
            palette,
        })
    }
}

/// 自定义主题槽位的中文名。
pub const CUSTOM_SLOT_NAMES: [&str; CUSTOM_SLOTS] = [
    "背景",
    "前景",
    "光标",
    "光标文字",
    "选择背景",
    "ANSI 0",
    "ANSI 1",
    "ANSI 2",
    "ANSI 3",
    "ANSI 4",
    "ANSI 5",
    "ANSI 6",
    "ANSI 7",
    "ANSI 8",
    "ANSI 9",
    "ANSI 10",
    "ANSI 11",
    "ANSI 12",
    "ANSI 13",
    "ANSI 14",
    "ANSI 15",
    "选中文字",
];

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
            id: SharedString::new_static(ELY_LIGHT),
            name: "Ely Light".into(),
            dark: false,
            palette: Palette::light(false),
        },
        ThemePreset {
            id: SharedString::new_static(ELY_DARK),
            name: "Ely Dark".into(),
            dark: true,
            palette: Palette::dark(false),
        },
    ];
    themes.extend(FILES.iter().map(|(id, name, text)| {
        let colors = parse(text).unwrap_or_else(|error| panic!("内置主题 {id}：{error}"));
        ThemePreset {
            id: SharedString::new_static(id),
            name: (*name).into(),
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

/// 按 id 找内置主题。
pub fn find(id: &str) -> Option<&'static ThemePreset> {
    all().iter().find(|theme| theme.id.as_ref() == id)
}

/// 按 id 找内置或自定义主题。
pub fn find_any(id: &str, custom: &[CustomTheme]) -> Option<ThemePreset> {
    find(id)
        .cloned()
        .or_else(|| custom.iter().find(|theme| theme.id == id)?.preset())
}

/// 主题自身的明暗。
pub fn mode_of(theme: &ThemePreset) -> Mode {
    if theme.dark { Mode::Dark } else { Mode::Light }
}

/// 主题 id 是否已知且可解析。
pub fn valid(id: &str, custom: &[CustomTheme]) -> bool {
    find(id).is_some()
        || custom
            .iter()
            .any(|theme| theme.id == id && theme.preset().is_some())
}

/// 某一模式的 Ely 基准调色板。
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

fn text(color: Hsla) -> String {
    let rgba = color.to_rgb();
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        byte(rgba.r),
        byte(rgba.g),
        byte(rgba.b)
    )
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
    palette.hover = tone(if dark { 0.07 } else { 0.05 });
    // 选中背景是实色微调，不是半透明浅色叠层，避免浅色文字落在浅色高亮上。
    palette.active = tone(if dark { 0.13 } else { 0.1 });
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
    // UI 焦点描边与编辑器光标共用 Ely 的 focus 令牌。终端光标经常是纯白，
    // 直接把它用于 focus 会让所有主题的输入框/开关/滑块焦点都变成白色；
    // 这里以主题强调色为主、保留少量光标色，让焦点状态也是主题配色的一部分。
    let focus_accent = if colors.ansi[4].s < 0.15 && colors.ansi[4].l > 0.75 {
        colors.ansi[6]
    } else {
        colors.ansi[4]
    };
    palette.focus = focus_accent.mix(&colors.cursor, 0.1);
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
    use super::{
        CUSTOM_SELECTED_TEXT_SLOT, CustomTheme, ELY_DARK, ELY_LIGHT, all, find, find_any, mode_of,
        valid,
    };
    use ely_gpui_component::theme::Mode;
    use std::collections::BTreeSet;

    #[test]
    fn every_preset_has_a_unique_id_and_a_face() {
        let ids: BTreeSet<_> = all().iter().map(|theme| theme.id.to_string()).collect();
        assert_eq!(ids.len(), all().len());
        assert!(all().iter().any(|theme| theme.dark));
        assert!(all().iter().any(|theme| !theme.dark));
        for theme in all() {
            assert_ne!(theme.palette.bg, theme.palette.fg, "{}", theme.id);
            assert!(theme.palette.syntax.keyword.a > 0.0);
            assert!(valid(theme.id.as_ref(), &[]), "{}", theme.id);
        }
    }

    #[test]
    fn each_theme_names_its_own_mode() {
        assert!(find(ELY_LIGHT).is_some_and(|theme| !theme.dark));
        assert!(find(ELY_DARK).is_some_and(|theme| theme.dark));
        assert_eq!(mode_of(find(ELY_DARK).expect("深色")), Mode::Dark);
        assert_eq!(mode_of(find(ELY_LIGHT).expect("浅色")), Mode::Light);
    }

    #[test]
    fn a_custom_theme_has_all_of_ely_terminal_s_slots() {
        let mut custom = CustomTheme::from_ely_dark(&[], "自定义主题 1".to_string());
        assert_eq!(custom.id, "custom-1");
        assert_eq!(custom.slot(0), custom.background.as_str());
        assert_eq!(custom.slot(20), custom.ansi[15].as_str());
        assert_eq!(
            custom.slot(CUSTOM_SELECTED_TEXT_SLOT),
            custom.selected_text.as_str()
        );
        custom.set(0, super::hex("#123456").expect("颜色"));
        assert_eq!(custom.slot(0), "#123456");
        let preset = custom.preset().expect("主题可解析");
        assert_eq!(preset.name.as_ref(), "自定义主题 1");
        assert!(valid(&custom.id, std::slice::from_ref(&custom)));
        assert_eq!(
            find_any(&custom.id, std::slice::from_ref(&custom))
                .expect("找得到")
                .palette
                .bg,
            super::hex("#123456").expect("颜色")
        );
        let next = CustomTheme::from_ely_dark(std::slice::from_ref(&custom), "二".to_string());
        assert_eq!(next.id, "custom-2");
    }

    #[test]
    fn focus_state_uses_theme_color_not_a_white_cursor() {
        let theme = find("catppuccin-mocha").expect("内置主题");
        let focus = theme.palette.focus;
        assert_ne!(focus, gpui::Hsla::white());
        assert!(focus.l < 0.9, "焦点色不应接近纯白：{focus:?}");
        assert!(focus.s > 0.1, "焦点色应保留主题的色相：{focus:?}");
        assert_ne!(focus, theme.palette.fg);
    }

    #[test]
    fn selected_text_reaches_the_on_accent_color() {
        let mut custom = CustomTheme::from_ely_dark(&[], "对比度".to_string());
        let chosen = super::hex("#123456").expect("颜色");
        custom.set(CUSTOM_SELECTED_TEXT_SLOT, chosen);
        let preset = custom.preset().expect("主题可解析");
        assert_eq!(preset.palette.on_accent, chosen);
        assert_eq!(custom.color(CUSTOM_SELECTED_TEXT_SLOT), chosen);
        custom.selected_text.clear();
        let fallback = custom.preset().expect("主题仍可解析");
        assert_ne!(fallback.palette.on_accent, chosen);
    }
}
