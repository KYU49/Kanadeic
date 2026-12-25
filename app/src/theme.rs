//! 画面全体で使う色と書体。画面ごとに色を書かず、必ずここから使う。

use gpui::*;
use gpui_component::{Theme, ThemeMode};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

static DARK: AtomicBool = AtomicBool::new(false);

/// 明るい画面と暗い画面の色の組。
fn two(light: u32, dark: u32) -> Hsla {
    rgb(if DARK.load(Ordering::Relaxed) { dark } else { light }).into()
}

/// 一番奥の面(波形や一覧の下地)。
pub fn desk() -> Hsla {
    two(0xeaeeec, 0x14181a)
}
/// 欄の面。
pub fn panel() -> Hsla {
    two(0xf8faf9, 0x1c2123)
}
/// 手前に浮く面(入力欄、行)。
pub fn raised() -> Hsla {
    two(0xffffff, 0x262c2f)
}
pub fn line() -> Hsla {
    two(0xd6dcd9, 0x363e41)
}
pub fn hover() -> Hsla {
    two(0xe9eeeb, 0x2d3437)
}
pub fn ink() -> Hsla {
    two(0x1a2326, 0xe7ecea)
}
pub fn muted() -> Hsla {
    two(0x5d696d, 0x9aa6a8)
}
/// 縹色。選んでいるもの。
pub fn accent() -> Hsla {
    two(0x1d628c, 0x7cbbdf)
}
pub fn picked() -> Hsla {
    two(0xd6e6ef, 0x21414f)
}
/// まだ聴いていない曲。
pub fn fresh() -> Hsla {
    two(0xfcf5e6, 0x2b2820)
}
/// 朱色。「作る」と再生位置だけに使う。
pub fn hot() -> Hsla {
    two(0xcf4420, 0xee6a45)
}
pub fn danger() -> Hsla {
    two(0xb3261e, 0xf0857c)
}
pub fn white() -> Hsla {
    rgb(0xffffff).into()
}

/// 区間の色。
pub fn section(kind: &str) -> Hsla {
    match kind {
        "intro" => two(0x6f93a8, 0x85a9be),
        "verse" => two(0x2f7fb3, 0x5fa9d8),
        "pre" => two(0x7b68b5, 0xa08fd6),
        "chorus" => two(0xd9772b, 0xf09a52),
        "bridge" => two(0x2b9078, 0x4fb89d),
        "inst" => two(0xb28c14, 0xd9b548),
        "outro" => two(0x7d838c, 0x9da3ad),
        _ => two(0x5f7478, 0x8b9ea2),
    }
}

pub fn fonts(cx: &mut App) {
    let fonts: [&'static [u8]; 3] = [
        include_bytes!("../assets/fonts/ZenKakuGothicNew-Regular.ttf"),
        include_bytes!("../assets/fonts/ZenKakuGothicNew-Medium.ttf"),
        include_bytes!("../assets/fonts/ZenKakuGothicNew-Bold.ttf"),
    ];
    // 読み込めなくても、OS の書体で表示できる
    let _ = cx.text_system().add_fonts(fonts.into_iter().map(Cow::Borrowed).collect());
}

pub fn apply(dark: bool, language: &str, cx: &mut App) {
    DARK.store(dark, Ordering::Relaxed);
    Theme::change(if dark { ThemeMode::Dark } else { ThemeMode::Light }, None, cx);
    let t = Theme::global_mut(cx);
    t.background = raised();
    t.foreground = ink();
    t.border = line();
    t.input = line();
    t.muted = desk();
    t.muted_foreground = muted();
    t.link = accent();
    t.primary = hot();
    t.primary_hover = hot().opacity(0.9);
    t.primary_active = hot().opacity(0.8);
    t.primary_foreground = white();
    t.button_primary = t.primary;
    t.button_primary_hover = t.primary_hover;
    t.button_primary_active = t.primary_active;
    t.button_primary_foreground = white();
    t.tokens.button_primary = t.primary.into();
    t.tokens.button_primary_hover = t.primary_hover.into();
    t.tokens.button_primary_active = t.primary_active.into();
    t.list_hover = hover();
    t.list_active = picked();
    t.accent = hover();
    t.accent_foreground = ink();
    t.ring = accent();
    t.caret = ink();
    t.selection = accent().opacity(0.28);
    t.popover = raised();
    t.popover_foreground = ink();
    t.tokens.primary = accent().into();
    t.tokens.slider_bar = accent().into();
    t.tokens.slider_thumb = raised().into();
    t.tokens.switch = two(0xc3ccc9, 0x4a5458).into();
    t.tokens.switch_thumb = white().into();
    t.slider_bar = accent();
    t.slider_thumb = raised();
    t.switch = line();
    t.scrollbar = transparent_black();
    t.scrollbar_thumb = muted().opacity(0.45);
    t.scrollbar_thumb_hover = muted().opacity(0.7);
    t.radius = px(5.);
    // 同梱の書体に無い漢字とハングルは、Windows の書体で出す
    t.font_family = match language {
        "zh" if cfg!(windows) => "Microsoft YaHei UI".into(),
        "ko" if cfg!(windows) => "Malgun Gothic".into(),
        _ => "Zen Kaku Gothic New".into(),
    };
    cx.refresh_windows();
}
