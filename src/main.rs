// Windows 上的发布构建不会打开控制台窗口。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod database;
mod database_view;
mod files;
mod git;
mod glass;
mod lsp;
mod monitor;
mod remote;
mod remote_policy;
mod remote_window;
mod search;
mod settings;
mod sidebar;
mod symbols;
mod syntax_plugins;
mod theme_presets;

use std::path::PathBuf;

use ely_gpui_component::{Assets, theme::ActiveTheme};
use gpui::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};

use app::{APP_ID, PolarisCodeApp, TITLE};

/// 窗口后端。Linux 上优先请求 Wayland，其次是 X11。
#[cfg(target_os = "linux")]
fn application() -> gpui::Application {
    gpui_platform::linux(gpui::WindowingModes::WAYLAND | gpui::WindowingModes::X11)
}

/// 窗口后端。
#[cfg(not(target_os = "linux"))]
fn application() -> gpui::Application {
    gpui_platform::application()
}

fn main() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("polariscode=info,ely_gpui_component=warn"),
    )
    .init();

    let mut target: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        let text = arg.to_string_lossy();
        if text.as_ref() == "-h" || text.as_ref() == "--help" {
            println!(
                "PolarisCode — 安静、快速的代码与文本编辑器。\n\n\
                 用法：polariscode [路径]\n\n\
                 路径可以是文件夹，也可以是文件夹里的某个文件。"
            );
            return;
        }
        if text.as_ref().starts_with('-') {
            log::warn!("应用：未知参数 {text}，已忽略");
            continue;
        }
        target = Some(PathBuf::from(arg));
        break;
    }

    let mut settings = settings::load();
    let explicit = target.is_some();
    // “首页”只影响无命令行目标时的启动；显式传入路径仍然打开该路径。
    let home_startup = !explicit && settings.startup == settings::StartupMode::Home;
    let (workspace, initial_file, restore_session) = if home_startup {
        (None, None, false)
    } else {
        match target {
            Some(path) => {
                let path = std::path::absolute(&path).unwrap_or(path);
                if path.is_dir() {
                    (Some(path), None, false)
                } else if path.is_file() {
                    let parent = path.parent().map(|parent| parent.to_path_buf());
                    (parent, Some(path), false)
                } else {
                    log::error!("应用：{} 既不是文件也不是文件夹", path.display());
                    (None, None, false)
                }
            }
            None => {
                // “上次工作”恢复上次的目录或独立文件；目标失效时回到未打开状态。
                match settings
                    .last_project
                    .as_ref()
                    .map(|project| (PathBuf::from(&project.path), project.is_dir))
                {
                    Some((path, true)) if path.is_dir() => (Some(path), None, true),
                    Some((path, false)) if path.is_file() => (None, Some(path), true),
                    Some(_) => (None, None, false),
                    None => {
                        // 兼容旧设置文件：没有 last_project 时沿用 last_folder。
                        let last = settings
                            .last_folder
                            .as_ref()
                            .map(PathBuf::from)
                            .filter(|folder| folder.is_dir());
                        match last {
                            Some(root) => (Some(root), None, true),
                            None => (None, None, false),
                        }
                    }
                }
            }
        }
    };
    // 首页启动折叠资源管理器；其余启动方式保持现有行为，默认显示侧栏。
    settings.sidebar = !home_startup;
    let has_wallpaper = settings
        .background_image
        .as_deref()
        .is_some_and(|path| std::path::Path::new(path).is_file());
    let background = if settings.glass {
        WindowBackgroundAppearance::Blurred
    } else if has_wallpaper {
        WindowBackgroundAppearance::Transparent
    } else {
        WindowBackgroundAppearance::Opaque
    };

    application().with_assets(Assets).run(move |cx: &mut App| {
        ely_gpui_component::init(cx).expect("Ely failed to start");
        // Ely 内置组件（查找框、命令面板、编辑器输入框等）默认使用简体中文。
        cx.set_global(ely_gpui_component::i18n::I18n::new("zh-CN"));
        PolarisCodeApp::bind_keys(cx);
        cx.set_app_identity(APP_ID, TITLE);

        let bounds = Bounds::centered(None, size(px(1280.0), px(820.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(860.0), px(560.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(TITLE.into()),
                appears_transparent: true,
                traffic_light_position: Some(cx.theme().traffic_light_origin()),
            }),
            // Ely 的栏负责绘制控件；Linux 不应再绘制自己的控件。
            window_decorations: Some(WindowDecorations::Client),
            window_background: background,
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            window.set_app_id(APP_ID);
            cx.new(|cx| {
                PolarisCodeApp::new(
                    window,
                    cx,
                    settings,
                    workspace,
                    initial_file,
                    restore_session,
                )
            })
        });
        let window = match opened {
            Ok(window) => window,
            Err(error) => {
                log::error!("应用：PolarisCode 窗口未能打开：{error:#}");
                std::process::exit(1);
            }
        };
        let _ = window;
        let main_window_id = window.window_id();
        cx.on_window_closed(move |cx, closed| {
            if closed == main_window_id {
                // 主窗口关闭后结束设置、语法插件和远程工作等子窗口。
                let others: Vec<_> = cx
                    .windows()
                    .into_iter()
                    .filter(|handle| handle.window_id() != main_window_id)
                    .collect();
                for handle in others {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            }
            if cx.windows().is_empty() {
                log::info!("应用：没有剩余窗口，退出");
                cx.quit();
            }
        })
        .detach();
        cx.activate(true);
    });
}
