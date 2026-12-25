//! Kanadeic デスクトップ版。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod api;
mod assets;
mod editor;
mod ime;
mod lang;
mod list;
mod maker;
mod mcp;
mod settings_view;
mod shell;
mod studio;
mod theme;
mod tips;
mod train_view;
mod transport;
mod ui;

use gpui::*;
use gpui_component::Root;
use kanadeic_core::settings::Settings;
use shell::Shell;

fn main() {
    // AI のアプリから呼ばれたときは画面を出さず、開いている Kanadeic へ取り次ぐ
    if std::env::args().any(|a| a == "--mcp") {
        if let Err(e) = mcp::stdio() {
            eprintln!("{e:#}");
        }
        return;
    }
    let settings = Settings::load();
    lang::set(&settings.language);
    gpui_platform::application().with_assets(assets::Assets).run(move |cx: &mut App| {
        gpui_component::init(cx);
        theme::fonts(cx);
        theme::apply(settings.dark, &settings.language, cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1440.), px(900.)), cx))),
            window_min_size: Some(size(px(1040.), px(640.))),
            titlebar: Some(TitlebarOptions { title: Some("Kanadeic".into()), ..Default::default() }),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| Shell::new(settings, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach_and_log_err(cx);
    });
}
