//! 日本語などの変換中に、選ばれている文節を示す。
//!
//! 部品の入力欄は変換中の文字全体に同じ下線を引くだけなので、文節の位置をOSに聞いて重ねて描く。

use gpui::{prelude::*, *};
use gpui_component::{
    ActiveTheme,
    input::{InputState, TextareaState},
};
use std::ops::Range;

/// 変換中の文字を扱える入力欄の状態。
pub trait Composing: EntityInputHandler {
    fn is_composing(&self) -> bool;
    fn text(&self) -> SharedString;
    /// 文字の範囲（バイト）の、画面での位置。
    fn bounds_of(&self, range: &Range<usize>) -> Option<Bounds<Pixels>>;
}

macro_rules! composing {
    ($($t:ty),*) => {$(
        impl Composing for $t {
            fn is_composing(&self) -> bool {
                <$t>::is_composing(self)
            }
            fn text(&self) -> SharedString {
                self.value()
            }
            fn bounds_of(&self, range: &Range<usize>) -> Option<Bounds<Pixels>> {
                self.range_to_bounds(range)
            }
        }
    )*};
}
composing!(InputState, TextareaState);

/// 入力欄に、変換中の文節の印を重ねる。`input` は `state` の入力欄。
pub fn field<T: Composing>(state: &Entity<T>, input: impl IntoElement) -> Div {
    let state = state.clone();
    div().relative().w_full().child(input).child(
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                if !state.read(cx).is_composing() {
                    return;
                }
                // 文節を移しただけでは、入力欄が描き直されないことがある
                window.request_animation_frame();
                let Some(clause) = target_clause(window) else {
                    return;
                };
                let bounds = state.update(cx, |s, cx| {
                    let start = s.marked_text_range(window, cx)?.start;
                    let text = s.text();
                    let byte = |n| byte_offset(&text, start + n);
                    s.bounds_of(&(byte(clause.start)..byte(clause.end)))
                });
                let Some(b) = bounds else { return };
                // 文字の上に重なるので、文字が薄く見えない色にする
                window.paint_quad(fill(b, cx.theme().foreground.opacity(0.12)));
                let line = Bounds::new(
                    point(b.left(), b.bottom() - px(2.)),
                    size(b.size.width, px(2.)),
                );
                window.paint_quad(fill(line, cx.theme().foreground));
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// UTF-16で数えた位置を、バイトの位置に直す。
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut n = 0;
    for (i, c) in text.char_indices() {
        if n >= utf16 {
            return i;
        }
        n += c.len_utf16();
    }
    text.len()
}

/// 変換中の文字ごとの属性から、選ばれている文節を探す。
#[cfg_attr(not(windows), allow(dead_code))]
fn find_target(attributes: &[u8]) -> Option<Range<usize>> {
    // ATTR_TARGET_CONVERTED と ATTR_TARGET_NOTCONVERTED
    let selected = |a: &u8| matches!(a, 1 | 3);
    let start = attributes.iter().position(selected)?;
    let len = attributes[start..]
        .iter()
        .take_while(|a| selected(a))
        .count();
    Some(start..start + len)
}

/// 変換中の文字の中で、選ばれている文節（UTF-16で数えた位置）。
#[cfg(windows)]
fn target_clause(window: &Window) -> Option<Range<usize>> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::{
        Foundation::HWND,
        UI::Input::Ime::{
            GCS_COMPATTR, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
        },
    };
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return None;
    };
    let hwnd = HWND(h.hwnd.get() as *mut _);
    // SAFETY: 描画中なので窓は存在し、窓と同じスレッドで呼んでいる。書き込む長さは確保した分まで。
    unsafe {
        let context = ImmGetContext(hwnd);
        if context.is_invalid() {
            return None;
        }
        let len = ImmGetCompositionStringW(context, GCS_COMPATTR, None, 0).max(0);
        let mut attributes = vec![0u8; len as usize];
        let read = ImmGetCompositionStringW(
            context,
            GCS_COMPATTR,
            Some(attributes.as_mut_ptr().cast()),
            len as u32,
        );
        let _ = ImmReleaseContext(hwnd, context);
        attributes.truncate(read.max(0) as usize);
        find_target(&attributes)
    }
}

#[cfg(not(windows))]
fn target_clause(_: &Window) -> Option<Range<usize>> {
    None
}

#[cfg(test)]
mod tests {
    // `super::*` だと、GPUIの `test` が標準の `#[test]` を隠す
    use super::{byte_offset, find_target};

    #[test]
    fn finds_the_selected_clause() {
        // 入力したままの文字（0）と、変換済みの文節（2）は対象にしない
        assert_eq!(find_target(&[0, 0, 0]), None);
        assert_eq!(find_target(&[2, 2, 1, 1, 2]), Some(2..4));
        assert_eq!(find_target(&[3, 3, 0]), Some(0..2));
    }

    #[test]
    fn converts_utf16_offsets() {
        let text = "a核😀酸";
        assert_eq!(byte_offset(text, 1), 1);
        assert_eq!(byte_offset(text, 2), 4);
        assert_eq!(byte_offset(text, 4), 8);
        assert_eq!(byte_offset(text, 99), text.len());
    }
}
