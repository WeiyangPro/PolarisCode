//! 全局玻璃外观状态。
//!
//! 主窗口、设置窗口、语法插件窗口和远程窗口共用同一套主题；玻璃开关、
//! 背景图片和背景不透明度必须由所有窗口按同一份状态应用，不能依赖主窗口
//! 某一帧的渲染副作用。

use std::path::Path;

use ely_gpui_component::shell::ColumnShell;
use ely_gpui_component::theme::{ActiveTheme, Theme};
use gpui::{AnyElement, App, Global, IntoElement, RenderOnce, Window, WindowBackgroundAppearance};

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
}

/// 渲染带玻璃效果的 `ColumnShell`。
///
/// `ColumnShell::glass()` 会在整个窗口底部再铺一层 `colors.glass`。这一层
/// 不透明时会和编辑器/面板的 `surface` 叠加，把玻璃区域压成接近实色。这里
/// 只在渲染 shell 的这段时间里把底板降到你指定的透明度；shell 内部各面板
/// 仍使用自己的半透明 token。
///
/// `ground_alpha` 为 0 时底板完全让位给内容（远程编辑器已有 `surface` 铺底）；
/// 设置、语法插件这类以空页面为主的窗口保留少量底色，避免文字直接压在桌面上。
///
/// 覆盖只发生在当前渲染调用内，渲染结束立即恢复，不影响其他窗口。
pub fn render_shell(
    shell: ColumnShell,
    ground_alpha: f32,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if !translucent(cx) {
        return shell.into_any_element();
    }
    let saved = cx.theme().colors.glass;
    cx.global_mut::<Theme>().colors.glass.a = ground_alpha.clamp(0.0, 1.0);
    let rendered = RenderOnce::render(shell, window, cx).into_any_element();
    cx.global_mut::<Theme>().colors.glass = saved;
    rendered
}
