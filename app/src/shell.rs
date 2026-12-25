//! 画面全体の枠。上の帯、左の生成欄、中央の一覧と編集、下の再生バー。

use crate::editor::{Editor, EditorEvent};
use crate::lang::{tr, trf};
use crate::list::{ListEvent, SongList};
use crate::maker::Maker;
use crate::settings_view::SettingsView;
use crate::studio::{Event, Studio};
use crate::train_view::TrainView;
use crate::transport::Transport;
use crate::{theme, ui};
use gpui::{prelude::*, *};
use kanadeic_core::settings::Settings;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Make,
    Train,
    Settings,
}

pub struct Shell {
    studio: Entity<Studio>,
    maker: Entity<Maker>,
    list: Entity<SongList>,
    editor: Entity<Editor>,
    transport: Entity<Transport>,
    settings: Entity<SettingsView>,
    train: Entity<TrainView>,
    page: Page,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Shell {
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let studio = cx.new(|cx| Studio::new(settings, cx));
        let maker = cx.new(|cx| Maker::new(studio.clone(), window, cx));
        let list = cx.new(|cx| SongList::new(studio.clone(), window, cx));
        let editor = cx.new(|cx| Editor::new(studio.clone(), window, cx));
        let transport = cx.new(|cx| Transport::new(studio.clone(), cx));
        let settings = cx.new(|cx| SettingsView::new(studio.clone(), window, cx));
        let train = cx.new(|cx| TrainView::new(studio.clone(), window, cx));
        let _subs = vec![
            cx.observe(&studio, |_, _, cx| cx.notify()),
            cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| {
                if let Event::Open(id) = e {
                    this.page = Page::Make;
                    this.editor.update(cx, |ed, cx| ed.open(id, cx));
                    cx.notify();
                }
            }),
            cx.subscribe(&list, |this: &mut Self, _, e: &ListEvent, cx| match e {
                ListEvent::Begin(t, id) => this.maker.update(cx, |m, cx| m.begin(*t, id, cx)),
                ListEvent::Reference(id) => this.maker.update(cx, |m, cx| m.add_reference(id.clone(), cx)),
                ListEvent::Restore(id) => this.restore(id, cx),
            }),
            cx.subscribe(&editor, |this: &mut Self, ed, e: &EditorEvent, cx| match e {
                EditorEvent::Live(l) => this.maker.update(cx, |m, cx| m.set_live(l.as_deref().cloned(), cx)),
                EditorEvent::Begin(t, id) => this.maker.update(cx, |m, cx| m.begin(*t, id, cx)),
                EditorEvent::Reference(id) => this.maker.update(cx, |m, cx| m.add_reference(id.clone(), cx)),
                EditorEvent::Restore(id) => this.restore(id, cx),
                EditorEvent::Close => {
                    ed.update(cx, |ed, cx| ed.close(cx));
                    cx.notify();
                }
            }),
        ];
        let page = if studio.read(cx).models().has(kanadeic_core::gpu::Role::Turbo) { Page::Make } else { Page::Settings };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let me = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            me.update(cx, |s, cx| {
                s.list.update(cx, |l, cx| l.finish_rename(cx));
                s.editor.update(cx, |e, cx| e.keep(cx));
                s.studio.update(cx, |s, _| s.settle());
                s.editor.update(cx, |e, cx| e.close(cx));
                s.studio.update(cx, |s, _| s.shutdown());
            })
            .ok();
            true
        });
        Self { studio, maker, list, editor, transport, settings, train, page, focus, _subs }
    }

    fn restore(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.studio.read(cx).song(id).cloned() {
            self.maker.update(cx, |m, cx| m.restore(&s, cx));
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 文字を入れている間は、画面の操作に使わない
        if self.page != Page::Make || window.context_stack().iter().any(|c| c.contains("Input")) {
            return;
        }
        let open = self.editor.read(cx).is_open();
        let k = &e.keystroke;
        let ctrl = k.modifiers.secondary(cx);
        let ed = self.editor.clone();
        match (ctrl, k.key.as_str()) {
            (false, "space") if open => ed.update(cx, |e, cx| e.play(cx)),
            (false, "space") => self.studio.update(cx, |s, cx| {
                s.player.toggle();
                cx.notify();
            }),
            (true, "enter") => self.maker.update(cx, |m, cx| m.make(cx)),
            _ if !open => return,
            (true, "z") if k.modifiers.shift => ed.update(cx, |e, cx| e.redo(cx)),
            (true, "z") => ed.update(cx, |e, cx| e.undo(cx)),
            (true, "y") => ed.update(cx, |e, cx| e.redo(cx)),
            (true, "x") => ed.update(cx, |e, cx| e.cut(cx)),
            (true, "c") => ed.update(cx, |e, cx| {
                e.copy(cx);
            }),
            (true, "v") => ed.update(cx, |e, cx| e.paste(cx)),
            (true, "a") => ed.update(cx, |e, cx| e.select_all(cx)),
            (true, "s") => ed.update(cx, |e, cx| e.save(cx)),
            (false, "delete" | "backspace") => ed.update(cx, |e, cx| e.delete(cx)),
            (false, "l") => ed.update(cx, |e, cx| e.toggle_repeat(cx)),
            (false, "home") => ed.update(cx, |e, cx| e.seek_edge(false, cx)),
            (false, "end") => ed.update(cx, |e, cx| e.seek_edge(true, cx)),
            (false, "escape") => {
                ed.update(cx, |e, cx| e.escape(cx));
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn render_top(&self, cx: &Context<Self>) -> Div {
        let s = self.studio.read(cx);
        let tab = |p: Page, id: &'static str, name: &str, label: &str| {
            let on = self.page == p;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(6.))
                .h_full()
                .px(px(12.))
                .cursor_pointer()
                .border_b_2()
                .border_color(if on { theme::accent() } else { transparent_black() })
                .text_color(if on { theme::ink() } else { theme::muted() })
                .when(on, |d| d.font_weight(FontWeight::BOLD))
                .hover(|s| s.text_color(theme::ink()))
                .child(ui::icon(name, if on { theme::accent() } else { theme::muted() }))
                .child(tr(label))
                .when_some(crate::tips::of(label), |d, t| d.tooltip(ui::balloon(tr(t))))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.page = p;
                    cx.notify();
                }))
        };
        let state = match (&s.gpu, s.engine.is_running()) {
            (Some(g), on) => format!("{}・{}", g.name.trim_start_matches("NVIDIA GeForce "), tr(if on { "準備完了" } else { "待機中" })),
            (None, _) => tr("GPU なし").to_string(),
        };
        div()
            .flex()
            .items_center()
            .h(px(44.))
            .px(px(16.))
            .flex_none()
            .bg(theme::raised())
            .border_b_1()
            .border_color(theme::line())
            .child(svg().path("brand/mark.svg").size(px(20.)).text_color(theme::hot()))
            .child(div().ml(px(8.)).mr(px(18.)).text_size(px(16.)).font_weight(FontWeight::BOLD).child("Kanadeic"))
            .child(tab(Page::Make, "p-make", "audio-lines", "曲づくり"))
            .child(tab(Page::Train, "p-train", "graduation-cap", "学習"))
            .child(tab(Page::Settings, "p-settings", "settings", "設定"))
            .child(div().flex_1())
            .when(!s.jobs.is_empty(), |d| d.child(div().mr(px(16.)).text_size(px(12.5)).text_color(theme::hot()).child(trf("作業中: {}", &[&s.jobs.len().to_string()]))))
            .child(ui::hint(state))
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.editor.read(cx).is_open();
        let toast = self.studio.read(cx).toast.as_ref().map(|t| (t.text.clone(), t.bad));
        let body: AnyElement = match self.page {
            Page::Settings => self.settings.clone().into_any_element(),
            Page::Train => self.train.clone().into_any_element(),
            Page::Make => div()
                .flex()
                .size_full()
                .child(div().w(px(392.)).h_full().flex_none().border_r_1().border_color(theme::line()).child(self.maker.clone()))
                .child(div().flex_1().min_w_0().h_full().child(if open { self.editor.clone().into_any_element() } else { self.list.clone().into_any_element() }))
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(theme::panel())
            .text_color(theme::ink())
            .text_size(px(14.))
            .track_focus(&self.focus)
            .key_context("Kanadeic")
            .on_key_down(cx.listener(Self::key))
            .child(self.render_top(cx))
            .child(div().flex_1().min_h_0().child(body))
            .child(self.transport.clone())
            .children(toast.map(|(text, bad)| {
                div().absolute().bottom(px(74.)).left_0().w_full().flex().justify_center().child(
                    div()
                        .id("toast")
                        .occlude()
                        .max_w(px(720.))
                        .px(px(16.))
                        .py(px(10.))
                        .rounded(px(8.))
                        .shadow_lg()
                        .bg(if bad { theme::danger() } else { theme::ink() })
                        .text_color(theme::raised())
                        .text_size(px(13.))
                        .cursor_pointer()
                        .child(text)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.studio.update(cx, |s, cx| {
                                s.toast = None;
                                cx.notify();
                            })
                        })),
                )
            }))
    }
}
