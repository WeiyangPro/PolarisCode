//! 全局玻璃外观状态。
//!
//! 主窗口、设置窗口、语法插件窗口和远程窗口共用同一套主题；玻璃开关、
//! 背景图片和背景不透明度必须由所有窗口按同一份状态应用，不能依赖主窗口
//! 某一帧的渲染副作用。

use std::path::Path;

use ely_gpui_component::theme::Theme;
use gpui::{App, Global, WindowBackgroundAppearance};

use crate::settings::Settings;

/// 当前窗口透明策略的全局快照。
#[derive(Clone, Copy, Debug)]
pub struct GlassState {
    /// 是否开启窗口毛玻璃。
    pub glass: bool,
    /// 是否设置了存在的背景图片。
    pub wallpaper: bool,
    /// 背景不透明度，0.2–1.0。
    pub opacity: f32,
}

impl Default for GlassState {
    fn default() -> Self {
        Self {
            glass: false,
            wallpaper: false,
            opacity: 0.88,
        }
    }
}

impl Global for GlassState {}

fn has_wallpaper(settings: &Settings) -> bool {
    settings
        .background_image
        .as_deref()
        .is_some_and(|path| Path::new(path).is_file())
}

/// 读出当前全局状态；尚未初始化时使用不透明默认值。
pub fn state(cx: &App) -> GlassState {
    cx.try_global::<GlassState>().copied().unwrap_or_default()
}

/// 窗口是否需要透明或模糊。
pub fn translucent(cx: &App) -> bool {
    let state = state(cx);
    state.glass || state.wallpaper
}

/// 窗口背景模式。
pub fn background(cx: &App) -> WindowBackgroundAppearance {
    let state = state(cx);
    if state.glass {
        WindowBackgroundAppearance::Blurred
    } else if state.wallpaper {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    }
}

/// 更新全局快照，并立即把新的 alpha 应用到主题 token。
pub fn set(cx: &mut App, settings: &Settings) {
    cx.set_global(GlassState {
        glass: settings.glass,
        wallpaper: has_wallpaper(settings),
        opacity: settings.background_opacity,
    });
    apply_tokens(cx);
}

/// 让编辑区、标签页、面板和状态栏都参与玻璃效果。
///
/// 这里改的是当前显示的颜色本身；不做乘法，每次都用固定透明度覆盖，
/// 避免在渲染循环里越叠越淡。真正的模糊由窗口背景负责，面板只负责 alpha。
pub fn apply_tokens(cx: &mut App) {
    let state = state(cx);
    let alpha = if state.glass || state.wallpaper {
        (0.52 + 0.34 * state.opacity).clamp(0.55, 0.88)
    } else {
        1.0
    };
    let overlay_alpha = alpha.max(0.94);
    let colors = &mut cx.global_mut::<Theme>().colors;
    colors.bg.a = alpha;
    colors.surface.a = alpha;
    colors.sunken.a = alpha;
    colors.hover.a = alpha;
    colors.active.a = alpha;
    colors.overlay.a = overlay_alpha;
    // 标题栏、活动栏和 ColumnShell 的地板使用 glass token；让这一层保持很轻，
    // 避免它再叠在编辑器的 surface 下方，把远程窗口的玻璃效果重新盖成实色。
    colors.glass.a = if state.glass || state.wallpaper {
        (alpha * 0.45).clamp(0.15, 0.38)
    } else {
        1.0
    };
}
