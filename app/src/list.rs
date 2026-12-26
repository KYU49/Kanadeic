//! 中央の曲一覧。

use crate::lang::{tr, trf};
use crate::studio::{Event, Studio, Target, Work};
use crate::ui::{self, Kind};
use crate::theme;
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, InputState};
use kanadeic_core::export::{self, FORMATS};
use kanadeic_core::form::Task;
use kanadeic_core::library::Song;
use std::collections::HashSet;

pub enum ListEvent {
    Begin(Task, String),
    Reference(String),
    Restore(String),
    /// その場の入力欄を閉じた。キー操作を画面に戻す
    Typed,
}

impl EventEmitter<ListEvent> for SongList {}

#[derive(Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
enum Sort {
    #[default]
    New,
    Title,
    Score,
}

enum Menu {
    Song(Point<Pixels>, String),
    Export(Point<Pixels>, Vec<String>),
}

pub struct SongList {
    studio: Entity<Studio>,
    search: Entity<InputState>,
    rename: Option<(String, Entity<InputState>, Subscription)>,
    favorites: bool,
    sort: Sort,
    picked: HashSet<String>,
    menu: Option<Menu>,
    _subs: Vec<Subscription>,
}

/// 書き出し先のフォルダを選んで、曲をまとめて書き出す。
pub fn export_songs(studio: &Entity<Studio>, ids: Vec<String>, format: export::Format, cx: &mut App) {
    let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("書き出し先のフォルダ")) });
    let (lib, songs, engine, rate, json) = {
        let s = studio.read(cx);
        (s.library(), ids.iter().filter_map(|id| s.song(id).cloned()).collect::<Vec<Song>>(), s.settings.find_engine(), s.settings.export_rate(), s.settings.export_json)
    };
    let studio = studio.downgrade();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(dir))) = rx.await else { return };
        let dir = dir[0].clone();
        let n = songs.len();
        let r = cx
            .background_executor()
            .spawn(async move {
                for s in &songs {
                    let pcm = lib.load_audio(&s.id)?;
                    let path = export::unique(&dir, &export::safe_name(&s.title), format.ext());
                    let o = export::Options { format, rate, lrc: true, json };
                    export::export(s, &pcm, &path, &o, engine.as_deref())?;
                }
                anyhow::Ok(())
            })
            .await;
        studio
            .update(cx, |s, cx| {
                match r {
                    Ok(()) => s.say(trf("{} 曲を書き出しました", &[&n.to_string()])),
                    Err(e) => s.say_error(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
    })
    .detach();
}

/// 作っている最中と順番待ちの作業。song があれば、その曲に関わるものと動いているものだけ。
pub fn job_cards(studio: &Entity<Studio>, song: Option<&str>, cx: &App) -> Div {
    let s = studio.read(cx);
    let ratio = s.ratio();
    let mine = |t: &Option<Target>| song.is_none_or(|id| t.as_ref().is_some_and(|t| t.song == id));
    let card = |title: SharedString, state: String, since: Option<std::time::Instant>, bar: Option<f32>| {
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .mx(px(16.))
            .mb(px(6.))
            .px(px(14.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(if since.is_some() { theme::hot().opacity(0.5) } else { theme::line() })
            .children(since.map(ui::spinner))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                    .child(ui::hint(state))
                    .children(bar.map(ui::bar)),
            )
    };
    div()
        .flex()
        .flex_col()
        .flex_none()
        .children(s.jobs.iter().filter(|j| j.running || mine(&j.target)).map(|j| {
            let id = j.id;
            let time = j.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
            let state = if j.running {
                let p = &s.progress;
                let step = if p.total > 0 { format!(" {}/{}", p.step, p.total) } else { String::new() };
                let made = if j.total > 1 { trf("・{}/{} 曲", &[&(j.made + 1).min(j.total).to_string(), &j.total.to_string()]).to_string() } else { String::new() };
                format!("{}{step}{made}・{}", tr(&p.stage), ui::clock(time))
            } else {
                tr("順番待ち").to_string()
            };
            let studio = studio.clone();
            card(j.title.clone(), state, j.started, j.running.then(|| ratio.unwrap_or(0.0)))
                .child(ui::icon_button(("cancel", id as usize), "x", "中止").on_click(move |_, _, cx| studio.update(cx, |s, cx| s.cancel_job(id, cx))))
        }))
        .children(s.preps.iter().filter(|p| mine(&p.target)).map(|p| card(p.title.clone(), tr("準備中…").to_string(), Some(p.started), None)))
}

impl SongList {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (words, favorites, sort): (String, bool, Sort) = studio.read(cx).kept("list");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("曲名・説明・歌詞を探す")).default_value(words));
        let _subs = vec![cx.observe(&studio, |_, _, cx| cx.notify()), cx.subscribe(&search, |this: &mut Self, _, _: &InputEvent, cx| this.touched(cx))];
        Self { studio, search, rename: None, favorites, sort, picked: HashSet::new(), menu: None, _subs }
    }

    /// 絞り込みが変わった。次に開いたときのために覚えておく。
    fn touched(&mut self, cx: &mut Context<Self>) {
        let words = self.search.read(cx).value().to_string();
        self.studio.update(cx, |s, _| s.keep("list", (words, self.favorites, self.sort)));
        cx.notify();
    }

    fn visible(&self, cx: &App) -> Vec<Song> {
        let q = self.search.read(cx).value().trim().to_lowercase();
        let mut v: Vec<Song> = self
            .studio
            .read(cx)
            .songs
            .iter()
            .filter(|s| !self.favorites || s.favorite)
            .filter(|s| {
                q.is_empty()
                    || [&s.title, &s.prompt, &s.request.caption, &s.request.lyrics, &s.origin].iter().any(|t| t.to_lowercase().contains(&q))
                    || s.request.seed.to_string() == q
            })
            .cloned()
            .collect();
        match self.sort {
            Sort::New => {}
            Sort::Title => v.sort_by(|a, b| a.title.cmp(&b.title)),
            Sort::Score => v.sort_by(|a, b| b.score.as_ref().map_or(-1.0, |s| s.total).total_cmp(&a.score.as_ref().map_or(-1.0, |s| s.total))),
        }
        v
    }

    /// 打ちかけの名前を曲に付ける。
    pub fn finish_rename(&mut self, cx: &mut Context<Self>) {
        if let Some((id, input, _)) = self.rename.take() {
            let t = input.read(cx).value().trim().to_string();
            if !t.is_empty() {
                self.studio.update(cx, |s, cx| s.update_song(&id, |s| s.title = t, cx));
            }
            cx.notify();
        }
    }

    fn begin_rename(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.studio.read(cx).song(&id).map(|s| s.title.clone()).unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_rename(cx);
            }
            if matches!(e, InputEvent::PressEnter { .. }) {
                cx.emit(ListEvent::Typed);
            }
        });
        self.rename = Some((id, input, sub));
        cx.notify();
    }

    fn pick_import(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some(tr("音を取り込む")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| this.studio.update(cx, |s, cx| s.import(p, cx))).ok();
            }
        })
        .detach();
    }

    fn header(&self, count: usize, cx: &Context<Self>) -> Div {
        let picked = self.picked.len();
        let bar = div().flex().items_center().gap(px(8.)).h(px(52.)).px(px(16.)).flex_none();
        if picked > 0 {
            let ids: Vec<String> = self.picked.iter().cloned().collect();
            let (a, b, c) = (ids.clone(), ids.clone(), ids);
            return bar
                .child(div().font_weight(FontWeight::BOLD).child(trf("{} 曲を選択中", &[&picked.to_string()])))
                .child(div().flex_1())
                .child(ui::button("bulk-star", "お気に入り", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| {
                    this.studio.update(cx, |s, cx| a.iter().for_each(|id| s.update_song(id, |s| s.favorite = true, cx)))
                })))
                .child(ui::button("bulk-export", "まとめて書き出す", Kind::Outline).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    this.menu = Some(Menu::Export(e.position(), b.clone()));
                    cx.notify();
                })))
                .child(ui::button("bulk-delete", "ごみ箱へ", Kind::Danger).on_click(cx.listener(move |this, _, _, cx| {
                    this.studio.update(cx, |s, cx| s.delete(&c, cx));
                    this.picked.clear();
                    cx.notify();
                })))
                .child(ui::button("bulk-clear", "選択をやめる", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| {
                    this.picked.clear();
                    cx.notify();
                })));
        }
        let me = cx.entity().downgrade();
        bar.child(div().flex_1().max_w(px(360.)).child(ui::input(&self.search)))
            .child(ui::chip("favorites", "お気に入りだけ", self.favorites).on_click(cx.listener(|this, _, _, cx| {
                this.favorites = !this.favorites;
                this.touched(cx);
            })))
            .child(div().w(px(200.)).child(ui::segments("sort", &[(Sort::New, "新しい順"), (Sort::Title, "名前"), (Sort::Score, "点数")], self.sort, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.sort = v;
                    this.touched(cx);
                })
                .ok();
            })))
            .child(div().flex_1())
            .child(ui::hint(trf("{} 曲", &[&count.to_string()])))
            .child(ui::button("import", "音を取り込む", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.pick_import(cx))))
    }

    fn row(&self, i: usize, s: &Song, cx: &Context<Self>) -> Stateful<Div> {
        let (deck, playing, pos) = {
            let st = self.studio.read(cx);
            let on = st.deck.as_deref() == Some(&s.id);
            (on, on && st.player.playing(), if on { st.player.position() as f32 / st.player.len().max(1) as f32 } else { 0.0 })
        };
        let checked = self.picked.contains(&s.id);
        let id = |s: &Song| s.id.clone();
        let (a, b, c, d, f, g) = (id(s), id(s), id(s), id(s), id(s), id(s));
        let title: AnyElement = match &self.rename {
            Some((r, input, _)) if *r == s.id => div()
                .w(px(280.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| this.finish_rename(cx)))
                .child(ui::input(input))
                .into_any_element(),
            _ => ui::full(("title", i), s.title.clone()).font_weight(FontWeight::BOLD).text_size(px(14.)).into_any_element(),
        };
        let sub = if s.is_instrumental() { if s.prompt.is_empty() { s.request.caption.clone() } else { s.prompt.clone() } } else { s.request.lyrics.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('[')).take(3).collect::<Vec<_>>().join(" / ") };
        div()
            .id(SharedString::from(format!("song-{}", s.id)))
            .flex()
            .items_center()
            .gap(px(12.))
            .w_full()
            .h(px(64.))
            .px(px(16.))
            .cursor_pointer()
            .border_b_1()
            .border_color(theme::line().opacity(0.6))
            .when(s.fresh, |d| d.bg(theme::fresh()))
            .map(|d| if checked { d.bg(theme::picked()) } else { d.hover(|s| s.bg(theme::hover())) })
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                // Ctrl を押しながらなら、開かずに選ぶ
                if e.modifiers().secondary(cx) {
                    if !this.picked.remove(&a) {
                        this.picked.insert(a.clone());
                    }
                    cx.notify();
                } else {
                    let id = a.clone();
                    this.studio.update(cx, |_, cx| cx.emit(Event::Open(id)));
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.menu = Some(Menu::Song(e.position, b.clone()));
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id(("play", i))
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(if deck { theme::accent() } else { theme::desk() })
                    .child(ui::icon(if playing { "pause" } else { "play" }, if deck { theme::panel() } else { theme::ink() }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.studio.update(cx, |s, cx| s.play_song(&c, cx));
                    })),
            )
            .when(self.rename.as_ref().is_none_or(|r| r.0 != s.id), |d| ui::DragSong { id: s.id.clone(), title: s.title.clone().into() }.on(d))
            .child(thumbnail(s.wave.clone(), if deck { pos } else { 0.0 }).w(px(150.)).h(px(34.)).flex_none())
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(title).child(ui::hint(sub).truncate()))
            .child(div().w(px(104.)).flex_none().child(ui::hint(tr(&s.origin)).truncate()))
            .child(div().w(px(56.)).flex_none().child(match &s.score {
                Some(sc) => div().text_size(px(12.5)).text_color(theme::accent()).child(trf("{} 点", &[&format!("{:.0}", sc.total * 100.0)])),
                None => div(),
            }))
            .child(
                div()
                    .w(px(108.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(ui::hint(s.created.format("%Y/%m/%d %H:%M").to_string()))
                    .child(ui::hint(if s.request.seed >= 0 { format!("seed {}", s.request.seed) } else { String::new() })),
            )
            .child(div().w(px(44.)).flex_none().text_right().text_size(px(13.)).child(ui::clock(s.duration)))
            .child(
                ui::tinted_button(("star", i), "star", if s.favorite { theme::section("chorus") } else { theme::line() }, "お気に入り").on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.studio.update(cx, |s, cx| s.update_song(&d, |s| s.favorite = !s.favorite, cx));
                })),
            )
            .child(ui::icon_button(("delete", i), "trash", "ごみ箱へ移す").on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.studio.update(cx, |s, cx| s.delete(std::slice::from_ref(&f), cx));
            })))
            .child(ui::icon_button(("more", i), "ellipsis", "ほかの操作").on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.menu = Some(Menu::Song(e.position(), g.clone()));
                cx.notify();
            })))
    }

    fn render_menu(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let close = cx.listener(|this: &mut Self, _: &MouseDownEvent, _, cx| {
            this.menu = None;
            cx.notify();
        });
        let (at, items): (Point<Pixels>, Vec<AnyElement>) = match self.menu.as_ref()? {
            Menu::Export(at, ids) => (
                *at,
                FORMATS
                    .iter()
                    .enumerate()
                    .map(|(i, (name, f))| {
                        let (ids, f) = (ids.clone(), *f);
                        ui::menu_item(("format", i), "file-music", name)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                export_songs(&this.studio, ids.clone(), f, cx);
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect(),
            ),
            Menu::Song(at, id) => {
                let at = *at;
                let mut v: Vec<AnyElement> = vec![];
                for (i, t) in Task::ALL.iter().filter(|t| t.needs_source() && !matches!(t, Task::Repaint)).enumerate() {
                    let (id, t) = (id.clone(), *t);
                    v.push(ui::menu_item(("begin", i), "audio-lines", t.label()).on_click(cx.listener(move |this, _, _, cx| this.act(ListEvent::Begin(t, id.clone()), cx))).into_any_element());
                }
                v.push(div().h(px(1.)).my(px(5.)).bg(theme::line()).into_any_element());
                let (a, b, c, d, e, f) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
                v.push(
                    ui::menu_item("m-rename", "pencil", "名前を変える")
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.menu = None;
                            this.begin_rename(f.clone(), w, cx);
                        }))
                        .into_any_element(),
                );
                v.push(ui::menu_item("m-ref", "music", "参考にする音に加える").on_click(cx.listener(move |this, _, _, cx| this.act(ListEvent::Reference(a.clone()), cx))).into_any_element());
                v.push(ui::menu_item("m-restore", "sliders-horizontal", "設定を「曲づくり」の欄にコピー").on_click(cx.listener(move |this, _, _, cx| this.act(ListEvent::Restore(b.clone()), cx))).into_any_element());
                v.push(ui::menu_item("m-inspect", "gauge", "歌詞の位置と点数を調べる").on_click(cx.listener(move |this, _, _, cx| this.inspect(&c, cx))).into_any_element());
                // 作った曲の正しい歌詞を、聴き取りで上書きしないようにする
                if self.studio.read(cx).song(&d).is_some_and(|s| s.origin == "取り込み" || s.request.lyrics.is_empty()) {
                    v.push(ui::menu_item("m-listen", "sparkles", "音から説明や歌詞を下書きする").on_click(cx.listener(move |this, _, _, cx| this.transcribe(&d, cx))).into_any_element());
                }
                v.push(
                    ui::menu_item("m-export", "download", "書き出す…")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.menu = Some(Menu::Export(at, vec![e.clone()]));
                            cx.notify();
                        }))
                        .into_any_element(),
                );
                (at, v)
            }
        };
        Some(ui::menu_at(at, ui::popup().w(px(250.)).on_mouse_down_out(close).children(items)))
    }

    fn act(&mut self, e: ListEvent, cx: &mut Context<Self>) {
        self.menu = None;
        cx.emit(e);
        cx.notify();
    }

    fn inspect(&mut self, id: &str, cx: &mut Context<Self>) {
        self.menu = None;
        self.studio.update(cx, |s, cx| s.inspect(id, cx));
        cx.notify();
    }

    fn transcribe(&mut self, id: &str, cx: &mut Context<Self>) {
        self.menu = None;
        self.studio.update(cx, |s, cx| s.transcribe(id, cx));
        cx.notify();
    }
}

impl Studio {
    /// 歌詞の位置(と点数)を調べ直す。
    pub fn inspect(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(mut song) = self.song(id).cloned() else { return };
        if let Err(e) = self.fill_models(&mut song) {
            return self.say_error(e);
        }
        let scale = Some(self.settings.score_scale);
        self.submit(trf("歌詞の位置を調べる: {}", &[&song.title]), Work::Inspect { song: Box::new(song), score: scale }, cx);
    }

    pub fn transcribe(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(mut song) = self.song(id).cloned() else { return };
        song.request.synth_model.clear();
        song.request.lm_model.clear();
        song.request.vae.clear();
        if let Err(e) = self.fill_models(&mut song) {
            return self.say_error(e);
        }
        let models = Box::new(song.request.clone());
        self.submit(trf("音から下書き: {}", &[&song.title]), Work::Transcribe { song: Box::new(song), models }, cx);
    }

    /// 取り込んだ曲などで空いているモデル名を、手元のもので埋める。
    fn fill_models(&self, song: &mut Song) -> Result<(), SharedString> {
        use kanadeic_core::gpu::Role;
        let m = self.models();
        let r = &mut song.request;
        for (slot, role) in [(&mut r.synth_model, Role::Turbo), (&mut r.lm_model, Role::Lm), (&mut r.vae, Role::Vae)] {
            if slot.is_empty() || !m.local.iter().any(|l| l.name == *slot) {
                *slot = m.pick(role).map_err(|e| tr(&format!("{e:#}")))?;
            }
        }
        Ok(())
    }
}

/// 一覧に描く小さな波形。再生した所までを濃くする。
fn thumbnail(wave: Vec<u8>, played: f32) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |b, _, window, _| {
            if wave.is_empty() {
                return;
            }
            let step = b.size.width / wave.len() as f32;
            for (i, v) in wave.iter().enumerate() {
                let h = (b.size.height * (*v as f32 / 255.0)).max(px(2.));
                let color = if (i as f32 / wave.len() as f32) < played { theme::accent() } else { theme::accent().opacity(0.4) };
                let at = point(b.left() + step * i as f32, b.center().y - h / 2.);
                window.paint_quad(fill(Bounds::new(at, size((step - px(0.6)).max(px(0.6)), h)), color));
            }
        },
    )
}

impl Render for SongList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let songs = self.visible(cx);
        let drop = theme::picked();
        let empty = self.studio.read(cx).songs.is_empty();
        let count = songs.len();
        div()
            .id("song-list")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop))
            .on_drop(cx.listener(|this, p: &ExternalPaths, _, cx| this.studio.update(cx, |s, cx| s.import(p.paths().to_vec(), cx))))
            .child(self.header(count, cx))
            .child(job_cards(&self.studio, None, cx))
            .child(if count == 0 {
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(ui::hint(tr(if empty { "まだ曲がありません" } else { "見つかりません" })))
                    .into_any_element()
            } else {
                uniform_list(
                    "songs",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| range.map(|i| this.row(i, &songs[i], cx)).collect::<Vec<_>>()),
                )
                .flex_1()
                .min_h_0()
                .into_any_element()
            })
            .children(self.render_menu(cx))
    }
}
