//! 画面全体の枠。上の帯、左の生成欄、中央の一覧と編集、下の再生バー。

use crate::editor::{Editor, EditorEvent};
use crate::lang::{tr, trf};
use crate::list::{ListEvent, SongList};
use crate::maker::Maker;
use crate::settings_view::SettingsView;
use crate::studio::{Event, Side, Studio, Update};
use crate::train_view::TrainView;
use crate::transport::Transport;
use crate::ui::{self, Kind};
use crate::theme;
use gpui::{prelude::*, *};
use kanadeic_core::form::Task;
use kanadeic_core::settings::Settings;

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
enum Page {
    #[default]
    Make,
    Edit,
    Train,
    Settings,
}

pub struct Shell {
    studio: Entity<Studio>,
    /// 「曲づくり」の左の欄
    maker: Entity<Maker>,
    /// 「編集」の左の欄
    fixer: Entity<Maker>,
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
        let maker = cx.new(|cx| Maker::new(studio.clone(), Side::Make, window, cx));
        let fixer = cx.new(|cx| Maker::new(studio.clone(), Side::Fix, window, cx));
        let list = cx.new(|cx| SongList::new(studio.clone(), window, cx));
        let editor = cx.new(|cx| Editor::new(studio.clone(), window, cx));
        let focus = cx.focus_handle();
        let transport = cx.new(|cx| Transport::new(studio.clone(), focus.clone(), window, cx));
        let settings = cx.new(|cx| SettingsView::new(studio.clone(), window, cx));
        let train = cx.new(|cx| TrainView::new(studio.clone(), window, cx));
        let _subs = vec![
            cx.observe(&studio, |_, _, cx| cx.notify()),
            cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| match e {
                Event::Open(id) => {
                    this.editor.update(cx, |ed, cx| ed.open(id, cx));
                    this.go(Page::Edit, cx);
                }
                Event::Restart(exe) => {
                    this.leave(cx);
                    if let Err(e) = std::process::Command::new(exe).spawn() {
                        eprintln!("{e}");
                    }
                    cx.quit();
                }
                _ => {}
            }),
            cx.subscribe_in(&list, window, |this: &mut Self, _, e: &ListEvent, window, cx| match e {
                ListEvent::Typed => this.focus.focus(window, cx),
                ListEvent::Begin(t, id) => this.begin(*t, id, cx),
                ListEvent::Reference(id) => this.maker.update(cx, |m, cx| m.add_reference(id.clone(), cx)),
                ListEvent::Restore(id) => this.restore(id, cx),
            }),
            cx.subscribe_in(&editor, window, |this: &mut Self, _, e: &EditorEvent, window, cx| match e {
                EditorEvent::Typed => this.focus.focus(window, cx),
                EditorEvent::Live(l) => {
                    for m in [&this.maker, &this.fixer] {
                        m.update(cx, |m, cx| m.set_live(l.as_deref().cloned(), cx));
                    }
                }
                EditorEvent::Begin(t, id) => this.begin(*t, id, cx),
                EditorEvent::Reference(id) => this.fixer.update(cx, |m, cx| m.add_reference(id.clone(), cx)),
                EditorEvent::Restore(id) => this.restore(id, cx),
                EditorEvent::Rework => this.fixer.update(cx, |m, cx| m.rework(cx)),
                EditorEvent::Leave => this.go(Page::Make, cx),
            }),
        ];
        let page = if studio.read(cx).models().has(kanadeic_core::gpu::Role::Turbo) { studio.read(cx).kept("page") } else { Page::Settings };
        let s = studio.read(cx);
        s.player.set_back(page == Page::Edit && s.settings.play_back);
        focus.focus(window, cx);
        let me = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            me.update(cx, |s, cx| s.leave(cx)).ok();
            true
        });
        Self { studio, maker, fixer, list, editor, transport, settings, train, page, focus, _subs }
    }

    /// 閉じる前に、続きを保存して片付ける。
    fn leave(&mut self, cx: &mut Context<Self>) {
        self.list.update(cx, |l, cx| l.finish_rename(cx));
        self.editor.update(cx, |e, cx| e.keep(cx));
        self.studio.update(cx, |s, _| s.settle());
        self.editor.update(cx, |e, cx| e.close(cx));
        self.studio.update(cx, |s, _| s.shutdown());
    }

    fn go(&mut self, p: Page, cx: &mut Context<Self>) {
        if self.page == Page::Edit && p != Page::Edit {
            // 一覧でも直した後の音が鳴るように、離れるときに保存する
            self.editor.update(cx, |ed, cx| ed.save(cx));
        }
        self.page = p;
        self.studio.update(cx, |s, _| {
            s.keep("page", p);
            s.player.set_back(p == Page::Edit && s.settings.play_back);
        });
        cx.notify();
    }

    /// 曲を指定して、この作業を始められる画面にする。
    fn begin(&mut self, t: Task, id: &str, cx: &mut Context<Self>) {
        if Side::of(t) == Side::Fix {
            self.fixer.update(cx, |m, cx| m.set_task(t, cx));
            self.editor.update(cx, |ed, cx| ed.open(id, cx));
            self.go(Page::Edit, cx);
        } else {
            self.maker.update(cx, |m, cx| m.begin(t, id, cx));
            self.go(Page::Make, cx);
        }
    }

    fn restore(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(s) = self.studio.read(cx).song(id).cloned() {
            self.maker.update(cx, |m, cx| m.restore(&s, cx));
            self.go(Page::Make, cx);
        }
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 文字を入れている間は、画面の操作に使わない
        if !matches!(self.page, Page::Make | Page::Edit) || window.context_stack().iter().any(|c| c.contains("Input")) {
            return;
        }
        let open = self.page == Page::Edit && self.editor.read(cx).is_open();
        let k = &e.keystroke;
        let ctrl = k.modifiers.secondary(cx);
        let ed = self.editor.clone();
        match (ctrl, k.key.as_str()) {
            (false, "space") if open && k.modifiers.shift => ed.update(cx, |e, cx| e.play_sel(cx)),
            (false, "space") if open => ed.update(cx, |e, cx| e.play(cx)),
            (false, "space") => self.studio.update(cx, |s, cx| {
                s.player.toggle();
                cx.notify();
            }),
            (true, "enter") if open => self.fixer.update(cx, |m, cx| m.make(cx)),
            (true, "enter") if self.page == Page::Make => self.maker.update(cx, |m, cx| m.make(cx)),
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
                    this.go(p, cx);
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
            .child(svg().path("brand/mark.svg").size(px(20.)).text_color(theme::accent()))
            .child(div().ml(px(8.)).mr(px(18.)).text_size(px(16.)).font_weight(FontWeight::BOLD).child("Kanadeic"))
            .child(tab(Page::Make, "p-make", "audio-lines", "曲づくり"))
            .child(tab(Page::Edit, "p-edit", "scissors", "編集"))
            .child(tab(Page::Train, "p-train", "graduation-cap", "学習"))
            .child(tab(Page::Settings, "p-settings", "settings", "設定"))
            .child(div().flex_1())
            .when(!s.jobs.is_empty(), |d| d.child(div().mr(px(16.)).text_size(px(12.5)).text_color(theme::accent()).child(trf("作業中: {}", &[&s.jobs.len().to_string()]))))
            .child(ui::hint(state))
    }
}

/// 新しいバージョンの知らせ。
fn render_update(studio: &Entity<Studio>, cx: &App) -> Option<Div> {
    let act = |id: &'static str, label: &str, kind: Kind, f: fn(&mut Studio)| {
        let s = studio.clone();
        ui::button(id, label, kind).on_click(move |_, _, cx| {
            s.update(cx, |s, cx| {
                f(s);
                cx.notify();
            })
        })
    };
    let bar = div().flex().flex_none().items_center().gap(px(10.)).h(px(40.)).px(px(16.)).bg(theme::picked()).text_size(px(13.));
    Some(match studio.read(cx).update.clone() {
        Update::None => return None,
        Update::Found(r) => bar
            .child(div().flex_1().child(trf("新しいバージョン {} があります", &[&r.version])))
            .child(ui::button("up-page", "変更点", Kind::Quiet).on_click(move |_, _, cx| cx.open_url(&r.page)))
            .child(act("up-later", "あとで", Kind::Outline, Studio::drop_update))
            .child(act("up-go", "更新して再起動", Kind::Primary, Studio::fetch_update)),
        Update::Fetching(r, got) => bar
            .child(trf("バージョン {} をダウンロード中", &[&r.version]))
            .child(div().flex_1().child(ui::bar(got as f32 / r.size.max(1) as f32)))
            .child(ui::hint(format!("{} / {}", ui::bytes(got), ui::bytes(r.size))))
            .child(act("up-stop", "止める", Kind::Outline, Studio::drop_update)),
        Update::Ready(_) => bar.child(div().flex_1().child(tr("生成と再生が終わりしだい、更新して再起動します"))).child(act("up-cancel", "あとで", Kind::Outline, Studio::drop_update)),
    })
}

/// 左の欄の幅。
const SIDE: f32 = 392.;

/// 本体と、その下の再生バー。
fn played(body: AnyElement, bar: &Entity<Transport>) -> Div {
    div().size_full().flex().flex_col().child(div().flex_1().min_h_0().child(body)).child(bar.clone())
}

/// 左に欄、右に本体。
fn sided(left: &Entity<Maker>, body: Div) -> Div {
    div()
        .flex()
        .size_full()
        .child(div().w(px(SIDE)).h_full().flex_none().border_r_1().border_color(theme::line()).child(left.clone()))
        .child(div().flex_1().min_w_0().h_full().child(body))
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.editor.read(cx).is_open();
        let toast = self.studio.read(cx).toast.as_ref().map(|t| (t.text.clone(), t.bad));
        let body = match self.page {
            Page::Settings => self.settings.clone().into_any_element(),
            Page::Train => self.train.clone().into_any_element(),
            Page::Make => self.list.clone().into_any_element(),
            Page::Edit => self.editor.clone().into_any_element(),
        };
        let body = played(body, &self.transport);
        let left = match self.page {
            Page::Make => Some(&self.maker),
            Page::Edit if open => Some(&self.fixer),
            _ => None,
        };
        let side = if left.is_some() { SIDE } else { 0. };
        let body = match left {
            Some(l) => sided(l, body),
            None => body,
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
            .children(render_update(&self.studio, cx))
            .child(div().flex_1().min_h_0().child(body))
            .children(toast.map(|(text, bad)| {
                div().absolute().bottom(px(78.)).left(px(side)).right_0().flex().justify_center().child(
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
