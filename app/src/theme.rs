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
    two(0xf1ebeb, 0x1a1415)
}
/// 欄の面。
pub fn panel() -> Hsla {
    two(0xfcf9f9, 0x221b1c)
}
/// 手前に浮く面(入力欄、行)。
pub fn raised() -> Hsla {
    two(0xffffff, 0x2e2627)
}
pub fn line() -> Hsla {
    two(0xe2d8d8, 0x43383a)
}
pub fn hover() -> Hsla {
    two(0xf4ecec, 0x382e2f)
}
pub fn ink() -> Hsla {
    two(0x281a1c, 0xeee7e7)
}
pub fn muted() -> Hsla {
    two(0x6f5e60, 0xab9c9e)
}
/// 基調の赤。選んでいるもの、波形、字。
pub fn accent() -> Hsla {
    two(0xab1c23, 0xf0868b)
}
pub fn picked() -> Hsla {
    two(0xefd6d8, 0x4f2124)
}
/// まだ聴いていない曲。
pub fn fresh() -> Hsla {
    two(0xfcf5e6, 0x332a1c)
}
/// 白い字を載せる、塗りつぶしの赤。
pub fn hot() -> Hsla {
    two(0xab1c23, 0xc93a42)
}
pub fn danger() -> Hsla {
    two(0xb3261e, 0xf0857c)
}
/// 再生位置の線。赤い波形の上でも見える色にする。
pub fn head() -> Hsla {
    ink()
}
/// 良い印。基調の赤とはっきり分ける。
pub fn good() -> Hsla {
    two(0x1c8048, 0x2f9e5f)
}
pub fn white() -> Hsla {
    rgb(0xffffff).into()
}

/// 区間の色。
pub fn section(kind: &str) -> Hsla {
    match kind {
        "intro" => two(0xa98b8b, 0xb79a9a),
        "verse" => two(0xb8474d, 0xd9767b),
        "pre" => two(0x8a63a8, 0xb08fd0),
        "chorus" => two(0xd9772b, 0xf09a52),
        "bridge" => two(0x2b9078, 0x4fb89d),
        "inst" => two(0xb28c14, 0xd9b548),
        "outro" => two(0x8b7f81, 0xa89c9e),
        _ => two(0x776668, 0x9c8c8e),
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
    t.tokens.switch = two(0xcdc2c3, 0x5a4c4e).into();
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
