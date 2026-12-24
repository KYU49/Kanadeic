//! Kanadeic デスクトップ版。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod ime;
mod lang;
mod studio;
mod theme;
mod ui;

use gpui::{prelude::*, *};
use gpui_component::Root;
use kanadeic_core::settings::Settings;
use studio::Studio;

struct Shell {
    studio: Entity<Studio>,
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.studio.read(cx).songs.len();
        div().size_full().bg(theme::panel()).text_color(theme::ink()).child(ui::hint(format!("{n}")))
    }
}

fn main() {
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
            let studio = cx.new(|cx| Studio::new(settings, cx));
            let view = cx.new(|_| Shell { studio });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .detach_and_log_err(cx);
    });
}
