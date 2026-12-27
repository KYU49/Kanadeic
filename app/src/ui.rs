//! 画面の共通部品。同じ役割のものを画面ごとに作らず、ここにあるものを使うか広げる。

use crate::{ime, lang::tr, theme, tips};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, IndexPath, Sizable,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputEvent, InputState},
    searchable_list::{SearchableListItem, SearchableVec},
    select::{Select, SelectEvent, SelectState},
    slider::{Slider, SliderEvent, SliderState, SliderValue, ValueMapping},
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
        .when(!tip.is_empty(), |d| d.tooltip(balloon(tip)))
}

/// 再生と一時停止の丸いボタン。
pub fn play_button(id: impl Into<ElementId>, d: f32, playing: bool) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(d))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::ink())
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(icon(if playing { "pause" } else { "play" }, theme::raised()))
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
    let b = Button::new(id).small().label(tr(label)).when_some(tips::of(label), |b, t| b.tooltip(tr(t)));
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
        .when_some(tips::of(label), |d, t| d.tooltip(balloon(tr(t))))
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

pub fn caption(text: &str) -> Div {
    label(text).text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(theme::ink())
}

/// 見出しの文字。`tips` に説明があれば、ポインターを置いたときだけ見せる。
pub fn label(text: &str) -> Div {
    let d = div().flex();
    match tips::of(text) {
        Some(t) => d.child(div().id(SharedString::from(text.to_string())).min_w_0().child(tr(text)).tooltip(balloon(tr(t)))),
        None => d.child(tr(text)),
    }
}

/// 吹き出し。長い説明は折り返す。
pub fn balloon(text: SharedString) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    move |w, cx| Tooltip::new(text.clone()).when(width(&text) > 56, |t| t.w(px(360.)).py(px(6.))).build(w, cx)
}

/// 文字の幅(全角を 2 と数える)。
fn width(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

/// 1 行に収まらない分は省き、ポインターを置くと全部を見せる文字。
pub fn full(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    let tip = text.clone();
    div().id(id).min_w_0().truncate().child(text).when(!tip.is_empty(), |d| d.tooltip(balloon(tip)))
}

/// つかんで運んでいる曲。
#[derive(Clone)]
pub struct DragSong {
    pub id: String,
    pub title: SharedString,
}

impl DragSong {
    /// これを曲として、つかんで運べるようにする。
    pub fn on(self, d: Stateful<Div>) -> Stateful<Div> {
        d.on_drag(self, |s, at, _, cx| cx.new(|_| Ghost(s.title.clone(), at)))
    }
}

/// 運んでいる間、ポインターのそばに出す札。
struct Ghost(SharedString, Point<Pixels>);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // 札の原点はつかんだ物の左上になるので、つかんだ所までずらす
        div().pl(self.1.x + px(12.)).pt(self.1.y + px(8.)).child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(300.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(6.))
                .shadow_lg()
                .bg(theme::accent())
                .text_color(theme::raised())
                .text_size(px(13.))
                .child(icon("music", theme::raised()))
                .child(div().truncate().child(self.0.clone())),
        )
    }
}

/// 状態を伝える小さな文字。使い方の説明には使わない(`tips` に書く)。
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
        .child(self::label(label).text_size(px(12.5)).min_w_0())
        .child(Switch::new(id).small().checked(on).on_click(f))
}

/// チェックボックス。wide でなければ、名前はマウスを乗せたときに出す。
pub fn check(id: &'static str, label: &str, wide: bool, on: bool, f: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    let b = Checkbox::new(id).small().checked(on).tab_stop(false).on_click(f);
    let name = tr(label);
    let d = div().id((id, 0usize)).flex_none().text_size(px(12.5));
    if wide { d.child(b.label(name)) } else { d.child(b).tooltip(balloon(name)) }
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
        .child(div().min_w_0().truncate().child(tr(label)))
}

/// 押した位置のすぐ下に開くメニュー。
pub fn menu_at(at: Point<Pixels>, menu: impl IntoElement) -> AnyElement {
    deferred(anchored().position(at + point(px(-10.), px(10.))).snap_to_window_with_margin(px(8.)).child(menu)).with_priority(2).into_any_element()
}

/// 部品のすぐ上に開く小窓。
pub fn above(target: Bounds<Pixels>, popup: impl IntoElement) -> AnyElement {
    let at = anchored().anchor(Anchor::BottomCenter).attach(target, Anchor::TopCenter).offset(point(px(0.), px(-6.)));
    deferred(at.snap_to_window_with_margin(px(8.)).child(popup)).with_priority(2).into_any_element()
}

/// 作業中に回る印。
pub fn spinner(since: std::time::Instant) -> Svg {
    icon("loader-circle", theme::accent()).with_transformation(Transformation::rotate(percentage(since.elapsed().as_secs_f32() % 1.2 / 1.2)))
}

/// 細い進み具合の棒。
pub fn bar(ratio: f32) -> Div {
    div().h(px(4.)).w_full().rounded(px(2.)).bg(theme::line()).child(div().h_full().rounded(px(2.)).bg(theme::accent()).w(relative(ratio.clamp(0.0, 1.0))))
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
    times: bool,
    pub value: f32,
    slider: Entity<SliderState>,
    input: Entity<InputState>,
    _subs: [Subscription; 2],
}

pub struct Changed<T>(pub T);
impl EventEmitter<Changed<f32>> for Num {}

/// 入力欄で Enter を押した。
pub struct Entered;
impl EventEmitter<Entered> for Num {}

/// 倍率を短く書く。1.0 は 1。
pub fn times(v: f32) -> String {
    format!("{v:.1}").trim_end_matches(".0").to_string()
}

#[derive(Clone, Copy)]
pub struct NumSpec {
    pub label: &'static str,
    pub unit: &'static str,
    pub zero: &'static str,
    pub range: (f32, f32),
    pub step: f32,
    /// 倍率。つまみは比で動き、入力欄の下に並ぶ
    pub times: bool,
}

pub const fn spec(label: &'static str, range: (f32, f32), step: f32) -> NumSpec {
    NumSpec { label, unit: "", zero: "", range, step, times: false }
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
    pub const fn times(mut self) -> Self {
        self.times = true;
        self
    }
}

impl Num {
    pub fn new(s: NumSpec, value: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let slider = cx.new(|_| {
            let mapping = if s.times { ValueMapping::Logarithmic } else { ValueMapping::Linear };
            SliderState::new().min(s.range.0).max(s.range.1).step(s.step).mapping(mapping).default_value(value)
        });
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
                    if matches!(e, InputEvent::PressEnter { .. }) {
                        cx.emit(Entered);
                    }
                }
                // 打っている途中でも値は受け取る(欄の見た目は、離れたときに整える)
                InputEvent::Change => {
                    let t = input.read(cx).value().to_string();
                    if let Ok(v) = t.trim().parse::<f32>().map(|v| this.snap(v))
                        && t != this.text()
                        && v != this.value
                        && (this.min..=this.max).contains(&v)
                    {
                        this.value = v;
                        this.slider.update(cx, |s, cx| s.set_value(v, window, cx));
                        cx.emit(Changed(v));
                    }
                }
                _ => {}
            }),
        ];
        let mut me =
            Self { label: s.label, unit: s.unit, zero: s.zero, min: s.range.0, max: s.range.1, step: s.step, times: s.times, value, slider, input, _subs: subs };
        me.show(window, cx);
        me
    }

    fn text(&self) -> String {
        if !self.zero.is_empty() && self.value <= self.min {
            return tr(self.zero).to_string();
        }
        if self.times {
            return times(self.value);
        }
        let d = if self.step >= 1.0 { 0 } else if self.step >= 0.1 { 1 } else if self.step >= 0.01 { 2 } else { 3 };
        format!("{:.d$}", self.value)
    }

    /// 倍率は 0.1 単位にそろえる。
    fn snap(&self, v: f32) -> f32 {
        if self.times { (v * 10.).round() / 10. } else { v }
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
        let v = self.snap(v);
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
}

impl Render for Num {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.times {
            let input = div().w(px(60.)).child(Input::new(&self.input).xsmall());
            return div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .w_full()
                .child(div().flex().items_center().justify_center().gap(px(4.)).text_size(px(12.5)).child(input).child("x"))
                .child(Slider::new(&self.slider));
        }
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(30.))
            .w_full()
            .child(label(self.label).w(px(96.)).flex_none().text_size(px(12.5)).line_height(px(15.)))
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
    fn display_title(&self) -> Option<AnyElement> {
        self.long().then(|| full("chosen", self.label.clone()).into_any_element())
    }
    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        if self.long() { full(self.value.clone(), self.label.clone()).into_any_element() } else { self.label.clone().into_any_element() }
    }
}

impl Opt {
    /// 欄の幅に収まらないかもしれない長さか(全角を 2 と数える)。
    fn long(&self) -> bool {
        width(&self.label) > 24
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
        div().w_full().child(Select::new(&self.state).small().placeholder(tr("選んでください")).search_placeholder(tr("探す")))
    }
}

/// 1 行の入力欄(日本語変換の文節も示す)。
pub fn input(state: &Entity<InputState>) -> Div {
    ime::field(state, Input::new(state).small())
}

pub fn plain_button(b: Button, on: bool) -> Button {
    b.disabled(!on)
}
