//! 画面の共通部品。同じ役割のものを画面ごとに作らず、ここにあるものを使うか広げる。

use crate::{ime, lang::tr, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
    tooltip::Tooltip,
};

pub fn icon(name: &str, color: Hsla) -> Svg {
    svg().path(SharedString::from(format!("icons/{name}.svg"))).size_4().flex_none().text_color(color)
}

/// アイコンだけのボタン。
pub fn icon_button(id: impl Into<ElementId>, name: &str, tip: &str) -> Stateful<Div> {
    tinted_button(id, name, theme::muted(), tip)
}

pub fn tinted_button(id: impl Into<ElementId>, name: &str, color: Hsla, tip: &str) -> Stateful<Div> {
    let tip = tr(tip);
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .size(px(28.))
        .flex_none()
        .rounded(px(5.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::line()))
        .child(icon(name, color))
        .when(!tip.is_empty(), |d| d.tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx)))
}

/// 使えないときは薄くして押せなくする。
pub fn enabled(d: Stateful<Div>, on: bool) -> Stateful<Div> {
    if on { d } else { d.opacity(0.35).cursor_default() }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Quiet,
    Outline,
    Primary,
    Danger,
}

pub fn button(id: impl Into<ElementId>, label: &str, kind: Kind) -> Button {
    let b = Button::new(id).small().label(tr(label));
    match kind {
        Kind::Quiet => b.ghost(),
        Kind::Outline => b.outline(),
        Kind::Primary => b.primary(),
        Kind::Danger => b.danger(),
    }
}

/// 押して切り替える小さな札(タグ、歌声の種類など)。
pub fn chip(id: impl Into<ElementId>, label: &str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(26.))
        .px(px(9.))
        .rounded(px(13.))
        .border_1()
        .text_size(px(12.5))
        .cursor_pointer()
        .map(|d| {
            if on {
                d.bg(theme::picked()).border_color(theme::accent()).text_color(theme::accent()).font_weight(FontWeight::MEDIUM)
            } else {
                d.bg(theme::raised()).border_color(theme::line()).text_color(theme::ink()).hover(|s| s.bg(theme::hover()))
            }
        })
        .child(tr(label))
}

/// 横に並んだ中から 1 つを選ぶ。
pub fn segments<T: Copy + PartialEq + 'static>(
    id: &'static str,
    items: &[(T, &str)],
    now: T,
    pick: impl Fn(T, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    div().flex().w_full().p(px(2.)).gap(px(2.)).rounded(px(7.)).bg(theme::desk()).children(items.iter().enumerate().map(|(i, (v, label))| {
        let (v, pick) = (*v, pick.clone());
        div()
            .id((id, i))
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .text_size(px(12.5))
            .cursor_pointer()
            .map(|d| {
                if v == now {
                    d.bg(theme::raised()).shadow_sm().font_weight(FontWeight::BOLD).text_color(theme::ink())
                } else {
                    d.text_color(theme::muted()).hover(|s| s.text_color(theme::ink()))
                }
            })
            .child(div().truncate().child(tr(label)))
            .on_click(move |_, w, cx| pick(v, w, cx))
    }))
}

/// 見出しつきの 1 項目。
pub fn field(label: &str, child: impl IntoElement) -> Div {
    div().flex().flex_col().gap(px(5.)).w_full().child(caption(label)).child(child)
}

pub fn caption(label: &str) -> Div {
    div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(theme::ink()).child(tr(label))
}

/// 説明の小さな文字。
pub fn hint(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).line_height(px(18.)).text_color(theme::muted()).child(text.into())
}

pub fn toggle(id: impl Into<ElementId>, label: &str, on: bool, f: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .min_h(px(26.))
        .child(div().text_size(px(12.5)).min_w_0().child(tr(label)))
        .child(Switch::new(id).small().checked(on).on_click(f))
}

/// 本文より上に重ねる枠。
pub fn popup() -> Div {
    div().occlude().p(px(6.)).rounded(px(8.)).border_1().border_color(theme::line()).bg(theme::raised()).shadow_lg()
}

pub fn menu_item(id: impl Into<ElementId>, name: &str, label: &str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .px_2()
        .rounded(px(5.))
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .child(icon(name, theme::muted()))
        .child(tr(label))
}

/// 押した位置のすぐ下に開くメニュー。
pub fn menu_at(at: Point<Pixels>, menu: impl IntoElement) -> AnyElement {
    deferred(anchored().position(at + point(px(-10.), px(10.))).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(2).into_any_element()
}

/// 細い進み具合の棒。
pub fn bar(ratio: f32) -> Div {
    div().h(px(4.)).w_full().rounded(px(2.)).bg(theme::line()).child(div().h_full().rounded(px(2.)).bg(theme::hot()).w(relative(ratio.clamp(0.0, 1.0))))
}

pub fn clock(sec: f32) -> String {
    let t = sec.max(0.0);
    format!("{}:{:02}", t as u32 / 60, t as u32 % 60)
}

/// 0.1 秒までの時刻。
pub fn clock1(sec: f32) -> String {
    let t = (sec.max(0.0) * 10.0).round() as u32;
    format!("{}:{:02}.{}", t / 600, t / 10 % 60, t % 10)
}

pub fn bytes(n: u64) -> String {
    let g = n as f64 / 1e9;
    if g >= 1.0 { format!("{g:.1} GB") } else { format!("{:.0} MB", n as f64 / 1e6) }
}

/// つまみと数字の入力欄が連動する 1 項目。
pub struct Num {
    label: &'static str,
    unit: &'static str,
    /// 最小値のときに数字の代わりに出す言葉(「自動」など)
    zero: &'static str,
    min: f32,
    max: f32,
    step: f32,
    pub value: f32,
    slider: Entity<SliderState>,
    input: Entity<InputState>,
    _subs: [Subscription; 2],
}

pub struct Changed<T>(pub T);
impl EventEmitter<Changed<f32>> for Num {}

pub struct NumSpec {
    pub label: &'static str,
    pub unit: &'static str,
    pub zero: &'static str,
    pub range: (f32, f32),
    pub step: f32,
}

pub const fn spec(label: &'static str, range: (f32, f32), step: f32) -> NumSpec {
    NumSpec { label, unit: "", zero: "", range, step }
}

impl NumSpec {
    pub const fn unit(mut self, u: &'static str) -> Self {
        self.unit = u;
        self
    }
    pub const fn zero(mut self, z: &'static str) -> Self {
        self.zero = z;
        self
    }
}

impl Num {
    pub fn new(s: NumSpec, value: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| SliderState::new().min(s.range.0).max(s.range.1).step(s.step).default_value(value));
        let input = cx.new(|cx| InputState::new(window, cx));
        let subs = [
            cx.subscribe_in(&slider, window, |this, _, e: &SliderEvent, window, cx| {
                if let SliderEvent::Change(SliderValue::Single(v)) = e {
                    this.commit(*v, true, window, cx);
                }
            }),
            cx.subscribe_in(&input, window, |this, input, e: &InputEvent, window, cx| match e {
                InputEvent::Blur | InputEvent::PressEnter { .. } => {
                    let t = input.read(cx).value().to_string();
                    match t.trim().parse::<f32>() {
                        Ok(v) => this.commit(v, false, window, cx),
                        Err(_) if t.trim().is_empty() => this.commit(this.min, false, window, cx),
                        Err(_) => this.show(window, cx),
                    }
                }
                _ => {}
            }),
        ];
        let mut me =
            Self { label: s.label, unit: s.unit, zero: s.zero, min: s.range.0, max: s.range.1, step: s.step, value, slider, input, _subs: subs };
        me.show(window, cx);
        me
    }

    fn text(&self) -> String {
        if !self.zero.is_empty() && self.value <= self.min {
            return tr(self.zero).to_string();
        }
        let d = if self.step >= 1.0 { 0 } else if self.step >= 0.1 { 1 } else if self.step >= 0.01 { 2 } else { 3 };
        format!("{:.d$}", self.value)
    }

    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = self.text();
        self.input.update(cx, |i, cx| {
            if i.value() != t {
                i.set_value(t, window, cx)
            }
        });
    }

    fn commit(&mut self, v: f32, from_slider: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 数字で入れた値は、つまみの範囲を超えてもよい上限だけ抑える
        let v = v.max(self.min).min(self.max);
        let changed = v != self.value;
        self.value = v;
        if !from_slider {
            self.slider.update(cx, |s, cx| s.set_value(v, window, cx));
        }
        self.show(window, cx);
        if changed {
            cx.emit(Changed(v));
        }
        cx.notify();
    }

    /// 外から値を入れる(知らせは出さない)。
    pub fn set(&mut self, v: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.value = v.max(self.min);
        let v = self.value;
        self.slider.update(cx, |s, cx| s.set_value(v, window, cx));
        self.show(window, cx);
        cx.notify();
    }

    pub fn set_max(&mut self, max: f32, window: &mut Window, cx: &mut Context<Self>) {
        if (self.max - max).abs() > 0.01 {
            self.max = max;
            let (min, step, v) = (self.min, self.step, self.value.min(max));
            self.slider = cx.new(|_| SliderState::new().min(min).max(max).step(step).default_value(v));
            self._subs[0] = cx.subscribe_in(&self.slider, window, |this, _, e: &SliderEvent, window, cx| {
                if let SliderEvent::Change(SliderValue::Single(v)) = e {
                    this.commit(*v, true, window, cx);
                }
            });
        }
    }
}

impl Render for Num {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(30.))
            .w_full()
            .child(div().w(px(96.)).flex_none().text_size(px(12.5)).line_height(px(15.)).child(tr(self.label)))
            .child(div().flex_1().min_w(px(50.)).child(Slider::new(&self.slider)))
            .child(
                div()
                    .w(px(66.))
                    .flex_none()
                    .child(Input::new(&self.input).xsmall().when(!self.unit.is_empty(), |i| i.suffix(div().text_size(px(10.5)).text_color(theme::muted()).child(tr(self.unit))))),
            )
    }
}

/// 選択欄の 1 項目。
#[derive(Clone)]
pub struct Opt {
    value: SharedString,
    label: SharedString,
}

impl SearchableListItem for Opt {
    type Value = SharedString;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &SharedString {
        &self.value
    }
}

/// 一覧から 1 つを選ぶ欄。
pub struct Pick {
    state: Entity<SelectState<SearchableVec<Opt>>>,
    items: Vec<Opt>,
    pub value: String,
    _sub: Subscription,
}

impl EventEmitter<Changed<String>> for Pick {}

impl Pick {
    pub fn new(items: Vec<(String, String)>, value: &str, search: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items: Vec<Opt> = items.into_iter().map(|(v, l)| Opt { value: v.into(), label: l.into() }).collect();
        let at = items.iter().position(|o| o.value == value).map(|i| IndexPath::default().row(i));
        let state = cx.new(|cx| SelectState::new(SearchableVec::new(items.clone()), at, window, cx).searchable(search));
        let _sub = cx.subscribe(&state, |this: &mut Self, _, e: &SelectEvent<SearchableVec<Opt>>, cx| {
            let SelectEvent::Confirm(Some(v)) = e else { return };
            if *v != this.value {
                this.value = v.to_string();
                cx.emit(Changed(this.value.clone()));
                cx.notify();
            }
        });
        Self { state, items, value: value.into(), _sub }
    }

    pub fn set(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.value == value && self.state.read(cx).selected_value().is_some() {
            return;
        }
        self.value = value.into();
        let at = self.items.iter().position(|o| o.value == value).map(|i| IndexPath::default().row(i));
        self.state.update(cx, |s, cx| s.set_selected_index(at, window, cx));
        cx.notify();
    }

    pub fn set_items(&mut self, items: Vec<(String, String)>, window: &mut Window, cx: &mut Context<Self>) {
        self.items = items.into_iter().map(|(v, l)| Opt { value: v.into(), label: l.into() }).collect();
        let v = self.items.clone();
        let at = self.items.iter().position(|o| o.value == self.value).map(|i| IndexPath::default().row(i));
        self.state.update(cx, |s, cx| {
            s.set_items(SearchableVec::new(v), window, cx);
            s.set_selected_index(at, window, cx);
        });
        cx.notify();
    }
}

impl Render for Pick {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w_full().child(Select::new(&self.state).small().placeholder(tr("選んでください")))
    }
}

/// 1 行の入力欄(日本語変換の文節も示す)。
pub fn input(state: &Entity<InputState>) -> Div {
    ime::field(state, Input::new(state).small())
}

pub fn plain_button(b: Button, on: bool) -> Button {
    b.disabled(!on)
}
