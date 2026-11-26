//! 左侧固定活动栏。
//!
//! 活动栏分成两组：
//! - 上方的“板块”按钮决定资源管理器显示哪个板块；
//! - 下方的“功能入口”打开设置、语法插件等独立窗口。
//!
//! 板块可以继续向 [`Panel::ALL`] 添加，功能入口向 [`Utility::ALL`] 添加；
//! 选中指示条会按索引滑动，不需要在每个按钮里重复动画代码。

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use ely_gpui_component::{
    motion,
    primitives::{Icon, IconName, Tooltip},
    theme::{ActiveTheme, Elevation, IconSize, Radius},
};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Background, ClickEvent, Hsla, IntoElement,
    ParentElement, Pixels, Point, RenderOnce, SharedString, Styled, Window, div, linear_color_stop,
    linear_gradient, prelude::*, px, transparent_black,
};

/// 侧栏选中项的柔和渐变，避免整块纯色圆角矩形。
fn selected_fill(accent: Hsla) -> Background {
    linear_gradient(
        90.0,
        linear_color_stop(accent.opacity(0.18), 0.0),
        linear_color_stop(accent.opacity(0.015), 1.0),
    )
}

/// 资源管理器可切换的板块；以后加入“搜索”“源代码管理”等独立板块即可。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    /// 文件树与 Git 标签页。
    Explorer,
}

impl Panel {
    /// 活动栏上方按顺序排列的板块。
    pub const ALL: &'static [Panel] = &[Panel::Explorer];

    /// 返回它的排列下标。
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|panel| *panel == self)
            .unwrap_or(0)
    }

    /// 稳定的元素 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::Explorer => "explorer",
        }
    }

    /// 按钮提示与无障碍名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Explorer => "资源管理器",
        }
    }

    /// 按钮图标。
    pub fn icon(self) -> IconName {
        match self {
            Self::Explorer => IconName::FileText,
        }
    }
}

/// 活动栏下方的应用功能入口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Utility {
    /// 语法插件窗口。
    Plugins,
    /// 设置窗口。
    Settings,
}

impl Utility {
    /// 下方按顺序排列的功能入口。
    pub const ALL: &'static [Utility] = &[Utility::Plugins, Utility::Settings];

    /// 稳定的元素 id 片段。
    pub fn key(self) -> &'static str {
        match self {
            Self::Plugins => "plugins",
            Self::Settings => "settings",
        }
    }

    /// 按钮提示与无障碍名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Plugins => "语法插件",
            Self::Settings => "设置",
        }
    }

    /// 按钮图标。
    pub fn icon(self) -> IconName {
        match self {
            Self::Plugins => IconName::Puzzle,
            Self::Settings => IconName::Settings,
        }
    }
}

type OnProject = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;
type OnPanel = Rc<dyn Fn(Panel, &mut Window, &mut App)>;
type OnUtility = Rc<dyn Fn(Utility, &mut Window, &mut App)>;
type IsActive = Rc<dyn Fn(Utility) -> bool>;

/// 活动栏的选中指示条状态。
#[derive(Clone, Copy)]
struct Indicator {
    selected: Panel,
    from: usize,
    to: usize,
    generation: u64,
    changed: Instant,
}

/// 左侧固定活动栏。
#[derive(IntoElement)]
pub struct SidebarRail {
    selected: Panel,
    open: bool,
    project_active: bool,
    utility_active: IsActive,
    background: Hsla,
    on_project: OnProject,
    on_panel: OnPanel,
    on_utility: OnUtility,
}

impl SidebarRail {
    /// 创建一个活动栏；点击回调由应用根据当前窗口执行。
    pub fn new(
        selected: Panel,
        open: bool,
        background: Hsla,
        on_project: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
        on_panel: impl Fn(Panel, &mut Window, &mut App) + 'static,
        on_utility: impl Fn(Utility, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            selected,
            open,
            project_active: false,
            utility_active: Rc::new(|_| false),
            background,
            on_project: Rc::new(on_project),
            on_panel: Rc::new(on_panel),
            on_utility: Rc::new(on_utility),
        }
    }

    /// 顶部“最近项目”入口是否打开。
    pub fn project_active(mut self, active: bool) -> Self {
        self.project_active = active;
        self
    }

    /// 某个功能窗口是否打开。
    pub fn utility_active(mut self, active: impl Fn(Utility) -> bool + 'static) -> Self {
        self.utility_active = Rc::new(active);
        self
    }

    fn utility_button(&self, utility: Utility, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let active = (self.utility_active)(utility);
        let this = self.on_utility.clone();
        let ink = if active {
            colors.accent
        } else {
            colors.fg_muted
        };
        div()
            .id(SharedString::from(format!(
                "sidebar-function-{}",
                utility.key()
            )))
            .flex()
            .items_center()
            .justify_center()
            .w(px(40.0))
            .h(px(40.0))
            .rounded(theme.radius(Radius::Md))
            .border_1()
            .border_color(transparent_black())
            .when(active, |button| {
                button
                    .bg(selected_fill(colors.accent))
                    .border_color(colors.accent.opacity(0.24))
            })
            .when(!active, |button| {
                button.hover(|style| style.bg(colors.hover))
            })
            .active(|style| style.opacity(0.72))
            .cursor_pointer()
            .tooltip(Tooltip::text(utility.label()))
            .aria_label(utility.label())
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(move |_, window, cx| this(utility, window, cx))
            .child(Icon::new(utility.icon()).size(IconSize::Md).color(ink))
            .into_any_element()
    }

    fn panel_button(&self, panel: Panel, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let active = self.selected == panel;
        let this = self.on_panel.clone();
        let ink = if active {
            colors.accent
        } else {
            colors.fg_muted
        };
        div()
            .id(SharedString::from(format!("sidebar-panel-{}", panel.key())))
            .flex()
            .items_center()
            .justify_center()
            .w(px(40.0))
            .h(px(40.0))
            .rounded(theme.radius(Radius::Md))
            .border_1()
            .border_color(transparent_black())
            .when(active, |button| {
                button
                    .bg(selected_fill(colors.accent))
                    .border_color(colors.accent.opacity(0.24))
            })
            .when(!active, |button| {
                button.hover(|style| style.bg(colors.hover))
            })
            .active(|style| style.opacity(0.72))
            .cursor_pointer()
            .tooltip(Tooltip::text(panel.label()))
            .aria_label(panel.label())
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(move |_, window, cx| this(panel, window, cx))
            .child(Icon::new(panel.icon()).size(IconSize::Md).color(ink))
            .into_any_element()
    }
}

impl RenderOnce for SidebarRail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let radius = cx.theme().radius(Radius::Md);
        let shadow = cx.theme().elevation(Elevation::Raised);
        let slide = Duration::from_millis(220);
        let stride = px(44.0);
        let indicator_height = px(24.0);
        let offset = (f32::from(stride) - f32::from(indicator_height)) / 2.0;
        let state = window.use_keyed_state("sidebar-panel-indicator", cx, |_, _| Indicator {
            selected: self.selected,
            from: self.selected.index(),
            to: self.selected.index(),
            generation: 0,
            changed: Instant::now(),
        });
        if state.read(cx).selected != self.selected {
            state.update(cx, |state, _| {
                state.from = state.to;
                state.to = self.selected.index();
                state.selected = self.selected;
                state.generation += 1;
                state.changed = Instant::now();
            });
        }
        let (generation, from, to, changed) = {
            let state = state.read(cx);
            (state.generation, state.from, state.to, state.changed)
        };
        let target_top = to as f32 * f32::from(stride) + offset;
        let start_top = from as f32 * f32::from(stride) + offset;
        let indicator = div()
            .absolute()
            .left(px(0.0))
            .w(px(4.0))
            .h(indicator_height)
            .rounded_full()
            .bg(linear_gradient(
                180.0,
                linear_color_stop(colors.accent, 0.0),
                linear_color_stop(colors.accent.opacity(0.3), 1.0),
            ))
            .shadow(shadow)
            .opacity(if self.open { 1.0 } else { 0.45 });
        let indicator: AnyElement = if generation == 0 || changed.elapsed() >= slide {
            indicator.top(px(target_top)).into_any_element()
        } else {
            indicator
                .with_animation(
                    ("sidebar-panel-indicator", generation),
                    Animation::new(slide).with_easing(motion::ease_in_out_cubic),
                    move |indicator, t| indicator.top(px(start_top + (target_top - start_top) * t)),
                )
                .into_any_element()
        };
        let project = self.on_project.clone();
        let project_active = self.project_active;
        let project_ink = if project_active {
            colors.accent
        } else {
            colors.fg_muted
        };
        let project_button = div()
            .id("sidebar-project")
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .w(px(40.0))
            .h(px(40.0))
            .rounded(radius)
            .border_1()
            .border_color(transparent_black())
            .when(project_active, |button| {
                button
                    .bg(selected_fill(colors.accent))
                    .border_color(colors.accent.opacity(0.24))
            })
            .when(!project_active, |button| {
                button.hover(|style| style.bg(colors.hover))
            })
            .active(|style| style.opacity(0.72))
            .cursor_pointer()
            .tooltip(Tooltip::text("最近项目"))
            .aria_label("最近项目")
            .on_mouse_down(gpui::MouseButton::Left, |_, window, _| {
                window.prevent_default()
            })
            .on_click(move |event: &ClickEvent, window, cx| project(event.position(), window, cx))
            .child(
                Icon::new(IconName::Menu)
                    .size(IconSize::Md)
                    .color(project_ink),
            )
            .child(
                div().absolute().right(px(6.0)).bottom(px(5.0)).child(
                    Icon::new(IconName::ChevronDown)
                        .size(IconSize::Xs)
                        .color(project_ink),
                ),
            );
        let panels = Panel::ALL
            .iter()
            .copied()
            .map(|panel| self.panel_button(panel, cx))
            .collect::<Vec<_>>();
        let utilities = Utility::ALL
            .iter()
            .copied()
            .map(|utility| self.utility_button(utility, cx))
            .collect::<Vec<_>>();
        div()
            .flex_none()
            .w(px(48.0))
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .py_2()
            .border_r_1()
            .border_color(colors.border)
            .bg(self.background)
            .child(project_button)
            .child(div().w(px(24.0)).h(px(1.0)).my_1().bg(colors.border))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .children(panels)
                    .child(indicator),
            )
            .child(div().flex_1())
            .children(utilities)
    }
}
