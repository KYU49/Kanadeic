//! 本体の下の再生バー。

use crate::studio::{Event, Studio};
use crate::lang::tr;
use crate::ui::{Changed, Entered, Num, spec};
use crate::{theme, ui};
use gpui::{prelude::*, *};
use gpui_component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use kanadeic_core::player::SPEED;
use std::cell::Cell;
use std::rc::Rc;

pub struct Transport {
    studio: Entity<Studio>,
    volume: Entity<SliderState>,
    speed: Entity<Num>,
    /// 速さの小窓を開いているか
    tuning: bool,
    /// 速さのボタンの場所
    dial: Rc<Cell<Bounds<Pixels>>>,
    /// 小窓が開いている間のキー操作
    keys: FocusHandle,
    /// 小窓を閉じたら、キー操作をここへ戻す
    home: FocusHandle,
    track: Rc<Cell<Bounds<Pixels>>>,
    seeking: bool,
    _subs: Vec<Subscription>,
}

impl Transport {
    pub fn new(studio: Entity<Studio>, home: FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (v, speed) = (studio.read(cx).settings.volume, studio.read(cx).settings.speed);
        let volume = cx.new(|_| SliderState::new().min(0.).max(1.).step(0.01).default_value(v));
        let speed = cx.new(|cx| Num::new(spec("", SPEED, 0.05).times(), speed, window, cx));
        let _subs = vec![
            cx.subscribe(&speed, |this: &mut Self, _, e: &Changed<f32>, cx| {
                this.studio.update(cx, |s, cx| {
                    s.set_speed(e.0);
                    cx.notify();
                });
            }),
            cx.subscribe_in(&speed, window, |this: &mut Self, _, _: &Entered, window, cx| this.tuned(window, cx)),
            cx.observe(&studio, |_, _, cx| cx.notify()),
            cx.subscribe(&volume, |this: &mut Self, _, e: &SliderEvent, cx| {
                if let SliderEvent::Change(SliderValue::Single(v)) = e {
                    this.studio.update(cx, |s, _| s.set_volume(*v));
                }
            }),
        ];
        Self { studio, volume, speed, tuning: false, dial: Default::default(), keys: cx.focus_handle(), home, track: Default::default(), seeking: false, _subs }
    }

    /// 速さの小窓を閉じる。
    fn tuned(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tuning = false;
        self.home.focus(window, cx);
        cx.notify();
    }

    fn render_speed(&self, cx: &Context<Self>) -> Div {
        let speed = self.studio.read(cx).settings.speed;
        let dial = self.dial.clone();
        let popup = self.tuning.then(|| {
            ui::above(
                self.dial.get(),
                ui::popup()
                    .w(px(200.))
                    .px(px(14.))
                    .py(px(10.))
                    .track_focus(&self.keys)
                    .on_mouse_down_out(cx.listener(|this, e: &MouseDownEvent, window, cx| {
                        // ボタンを押したときは、ボタンの方で閉じる
                        if !this.dial.get().contains(&e.position) {
                            this.tuned(window, cx);
                        }
                    }))
                    .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                        if e.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.tuned(window, cx);
                        }
                    }))
                    .child(self.speed.clone()),
            )
        });
        div()
            .relative()
            .flex_none()
            .child(canvas(move |b, _, _| dial.set(b), |_, _, _, _| ()).absolute().size_full())
            .child(
                ui::chip("speed", &format!("{}x", ui::times(speed)), speed != 1.)
                    .min_w(px(52.))
                    .justify_center()
                    .when(!self.tuning, |d| d.tooltip(ui::balloon(tr("再生速度"))))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.tuning {
                            return this.tuned(window, cx);
                        }
                        this.tuning = true;
                        this.keys.focus(window, cx);
                        cx.notify();
                    })),
            )
            .children(popup)
    }

    fn seek(&self, x: Pixels, cx: &mut Context<Self>) {
        let b = self.track.get();
        let r = ((x - b.left()) / b.size.width.max(px(1.))).clamp(0.0, 1.0);
        self.studio.update(cx, |s, cx| {
            s.player.seek((s.player.len() as f32 * r) as usize);
            cx.notify();
        });
    }
}

impl Render for Transport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.studio.read(cx);
        let song = s.deck.as_ref().and_then(|d| s.song(d));
        let (pos, len) = (s.player.position() as f32 / 48000.0, s.player.len() as f32 / 48000.0);
        let (playing, next) = (s.player.playing(), s.settings.play_next);
        let title = song.map(|s| s.title.clone()).unwrap_or_default();
        let open = s.deck.clone();
        let ratio = if len > 0.0 { pos / len } else { 0.0 };
        let track = self.track.clone();
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(64.))
            .px(px(16.))
            .flex_none()
            .bg(theme::raised())
            .border_t_1()
            .border_color(theme::line())
            .child(ui::icon_button("prev", "skip-back", "新しい方の曲へ").on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.step_song(-1, cx)))))
            .child(
                ui::play_button("play-main", 40., playing)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.studio.update(cx, |s, cx| {
                            if s.deck.is_some() {
                                s.player.toggle()
                            } else {
                                s.step_song(1, cx)
                            }
                            cx.notify();
                        })
                    })),
            )
            .child(ui::icon_button("next", "skip-forward", "次の曲へ").on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.step_song(1, cx)))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(ui::full("now", title).text_size(px(13.)).line_height(px(18.)).font_weight(FontWeight::MEDIUM).cursor_pointer().on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(id) = open.clone() {
                                this.studio.update(cx, |_, cx| cx.emit(Event::Open(id)));
                            }
                        },
                    )))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().w(px(50.)).text_size(px(12.5)).child(ui::clock1(pos)))
                            .child(
                                div()
                                    .id("seek")
                                    .flex_1()
                                    .h(px(24.))
                                    .relative()
                                    .cursor_pointer()
                                    .child(canvas(move |b, _, _| track.set(b), |_, _, _, _| ()).absolute().size_full())
                                    .child(div().absolute().top(px(10.)).w_full().h(px(4.)).rounded(px(2.)).bg(theme::line()))
                                    .child(div().absolute().top(px(10.)).h(px(4.)).rounded(px(2.)).bg(theme::accent()).w(relative(ratio)))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, e: &MouseDownEvent, _, cx| {
                                            this.seeking = true;
                                            this.seek(e.position.x, cx);
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                                        if this.seeking && e.pressed_button == Some(MouseButton::Left) {
                                            this.seek(e.position.x, cx);
                                        }
                                    }))
                                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.seeking = false))
                                    .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.seeking = false)),
                            )
                            .child(div().w(px(50.)).text_size(px(12.5)).text_color(theme::muted()).child(ui::clock1(len))),
                    ),
            )
            .child(self.render_speed(cx))
            .child(
                ui::tinted_button("play-next", "list-music", if next { theme::accent() } else { theme::muted() }, "終わったら次の曲を流す")
                    .when(next, |d| d.bg(theme::picked()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.studio.update(cx, |s, cx| {
                            s.settings.play_next = !s.settings.play_next;
                            s.save_settings();
                            cx.notify();
                        })
                    })),
            )
            .child(ui::icon("volume-2", theme::muted()))
            .child(div().w(px(100.)).child(Slider::new(&self.volume)))
    }
}
