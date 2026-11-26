// A release build on Windows opens no console window.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod files;
mod lsp;
mod search;
mod settings;
mod symbols;

use std::path::PathBuf;

use ely_gpui_component::{
    Assets,
    theme::{ActiveTheme, Mode, Theme},
};
use gpui::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};

use app::{APP_ID, ElyCodeApp, TITLE};
use settings::ThemeChoice;

/// The windowing backend. Linux asks for Wayland, then X11.
#[cfg(target_os = "linux")]
fn application() -> gpui::Application {
    gpui_platform::linux(gpui::WindowingModes::WAYLAND | gpui::WindowingModes::X11)
}

/// The windowing backend.
#[cfg(not(target_os = "linux"))]
fn application() -> gpui::Application {
    gpui_platform::application()
}

fn main() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("elycode=info,ely_gpui_component=warn"),
    )
    .init();

    let mut target: Option<PathBuf> = None;
    for arg in std::env::args_os().skip(1) {
        let text = arg.to_string_lossy();
        if text.as_ref() == "-h" || text.as_ref() == "--help" {
            println!(
                "ElyCode — a quiet, fast editor for code and text.\n\n\
                 Usage: elycode [PATH]\n\n\
                 PATH may be a folder to open, or a file to open inside its folder."
            );
            return;
        }
        if text.as_ref().starts_with('-') {
            log::warn!("app: unknown flag {text}; ignored");
            continue;
        }
        target = Some(PathBuf::from(arg));
        break;
    }

    let settings = settings::load();
    let (workspace, initial_file) = match target {
        Some(path) => {
            let path = std::path::absolute(&path).unwrap_or(path);
            if path.is_dir() {
                (Some(path), None)
            } else if path.is_file() {
                let parent = path.parent().map(|parent| parent.to_path_buf());
                (parent, Some(path))
            } else {
                log::error!("app: {} is neither a file nor a folder", path.display());
                (None, None)
            }
        }
        None => (
            settings
                .last_folder
                .as_ref()
                .map(PathBuf::from)
                .filter(|folder| folder.is_dir()),
            None,
        ),
    };
    let initial_mode = match settings.theme {
        ThemeChoice::Light => Some(Mode::Light),
        ThemeChoice::Dark => Some(Mode::Dark),
        ThemeChoice::System => None,
    };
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

    application()
        .with_assets(Assets)
        .run(move |cx: &mut App| {
            ely_gpui_component::init(cx).expect("Ely failed to start");
            // Ely 内置组件（查找框、命令面板、编辑器输入框等）默认使用简体中文。
            cx.set_global(ely_gpui_component::i18n::I18n::new("zh-CN"));
            if let Some(mode) = initial_mode {
                Theme::set_mode_now(mode, cx);
            }
            ElyCodeApp::bind_keys(cx);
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
                // Ely's columns draw the controls; Linux must not draw its own.
                window_decorations: Some(WindowDecorations::Client),
                window_background: background,
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                window.set_app_id(APP_ID);
                cx.new(|cx| ElyCodeApp::new(window, cx, settings, workspace, initial_file))
            });
            let window = match opened {
                Ok(window) => window,
                Err(error) => {
                    log::error!("app: ElyCode's window did not open: {error:#}");
                    std::process::exit(1);
                }
            };
            let _ = window;
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    log::info!("app: no window left; quitting");
                    cx.quit();
                }
            })
            .detach();
            cx.activate(true);
        });
}
