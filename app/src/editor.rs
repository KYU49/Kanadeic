//! 1 曲を開いて直す画面。波形、区間と歌詞の帯、編集の道具、曲の情報。

use crate::lang::{tr, trf};
use crate::list::job_cards;
use crate::maker::Live;
use crate::studio::{Event, Fixed, Studio};
use crate::ui::{self, Kind, Num, NumSpec, spec};
use crate::theme;
use gpui::{prelude::*, *};
use gpui_component::{input::{InputEvent, InputState}, scroll::ScrollableElement};
use kanadeic_core::edit::{Bar, Curve, Doc, History, Line, Range, Spot, Take, samples};
use kanadeic_core::form::Task;
use kanadeic_core::generate;
use kanadeic_core::library::Song;
use kanadeic_core::pcm::{Pcm, Peaks, RATE};
use kanadeic_core::request::Request;
use kanadeic_core::{align, export};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub enum EditorEvent {
    /// 曲の状態か選択範囲が変わった
    Live(Option<Box<Live>>),
    Begin(Task, String),
    Reference(String),
    Restore(String),
    /// 選んだ範囲の歌詞を書き換えて作り直す
    Rework,
    /// その場の入力欄を閉じた。キー操作を画面に戻す
    Typed,
    /// 一覧へ戻る。曲は開いたまま
    Leave,
}

impl EventEmitter<EditorEvent> for Editor {}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Gain,
    Fade,
    Tone,
    Stretch,
    Silence,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    /// 新しく選ぶ(始めた位置)
    Select(usize),
    /// 端を動かす(動かない方の端と、掴んだ所から端までのずれ)
    Edge(usize, isize),
    Overview,
}

struct Open {
    song: Song,
    hist: History,
    pcm: Pcm,
    peaks: Arc<Peaks>,
    /// 履歴の中での今の位置と、保存した位置
    depth: usize,
    saved: Option<usize>,
}

impl Open {
    fn clean(&self) -> bool {
        self.saved == Some(self.depth)
    }

    fn request(&self) -> Request {
        let mut r = self.song.request.clone();
        let d = &self.hist.now;
        if !self.clean() && !d.lines.is_empty() {
            r.lyrics = generate::lyrics_text(&d.lines, &d.sections);
        }
        r.duration = d.seconds();
        r
    }
}

pub struct Editor {
    studio: Entity<Studio>,
    open: Option<Open>,
    /// 読み込んでいる曲(id と題名)
    loading: Option<(String, String)>,
    /// 書き込んでいる最中の曲。終わるまで読まない
    writing: Vec<String>,
    /// 曲ごとの、最後に書き込んだ保存の番号。続けて保存したとき、古い方で上書きしないため
    saves: Arc<Mutex<HashMap<String, usize>>>,
    save_seq: usize,
    /// loading の曲が書き込み中なので、終わったら読む(選ぶ範囲)
    waiting: Option<Option<Range>>,
    /// 届いたが、まだ曲に加えていない直しの結果
    arrived: VecDeque<Arc<Fixed>>,
    /// 今、開いている曲に加えている結果
    landing: Option<Arc<Fixed>>,
    seq: u64,
    /// 見えている範囲(サンプル)
    view: (f64, f64),
    sel: Option<Range>,
    drag: Option<Drag>,
    /// 押した所と、そのときの選択。ほとんど動かさずに離したら、クリックとして元に戻す
    grab: (Pixels, Option<Range>),
    clip: Option<Doc>,
    repeat: bool,
    busy: bool,
    tool: Option<Tool>,
    curve: Curve,
    nums: HashMap<&'static str, Entity<Num>>,
    note: Entity<InputState>,
    note_sync: bool,
    wave: Rc<Cell<Bounds<Pixels>>>,
    mini: Rc<Cell<Bounds<Pixels>>>,
    menu: Option<Point<Pixels>>,
    /// 開いているバリアントのメニュー(位置と、何番目の範囲か)
    /// 押した位置、直した所の番号、その中のバーの番号
    spot: Option<(Point<Pixels>, usize, usize)>,
    /// 開いている歌詞のメニュー(位置と、何行目か)
    words: Option<(Point<Pixels>, usize)>,
    /// 開いている波形のメニュー(位置と、押した所)
    here: Option<(Point<Pixels>, usize)>,
    /// 文字を直している歌詞の行(何行目か、直す前の文字)
    typing: Option<(usize, String, Entity<InputState>, Subscription)>,
    /// 歌詞欄の送りと、最後に送った行(歌っている行か、次に歌う行)
    words_at: ScrollHandle,
    line: Option<usize>,
    /// 前に見たとき、再生中だったか
    rolling: bool,
    _subs: Vec<Subscription>,
}

const NUMS: &[(&str, NumSpec, f32)] = &[
    ("gain", spec("音量", (-24., 24.), 0.5).unit("dB"), 3.),
    ("fade", spec("長さ", (0.1, 20.), 0.1).unit("秒"), 3.),
    ("bass", spec("低音", (-12., 12.), 0.5).unit("dB"), 0.),
    ("treble", spec("高音", (-12., 12.), 0.5).unit("dB"), 0.),
    ("tempo", spec("速さ", (0.5, 2.), 0.01).unit("倍"), 1.),
    ("pitch", spec("音の高さ", (-12., 12.), 1.).unit("半音"), 0.),
    ("silence", spec("長さ", (0.1, 20.), 0.1).unit("秒"), 1.),
];

/// バリアントの呼び名。0 番は直す前の音。
/// バリアントのバーの高さと、一番狭い幅。
const BAR_H: f32 = 24.;
const BAR_MIN: f32 = 30.;

fn take_name(k: usize) -> SharedString {
    if k == 0 { tr("元の音") } else { trf("バリアント {}", &[&k.to_string()]) }
}

/// 重なるものどうしが別の段になるように、上から詰めて段を決める。
fn lanes(bars: &[(f32, f32)]) -> Vec<usize> {
    let mut rows: Vec<Vec<(f32, f32)>> = vec![];
    bars.iter()
        .map(|&(a, b)| {
            let free = |r: &Vec<(f32, f32)>| r.iter().all(|(x, y)| b <= x + 0.05 || y - 0.05 <= a);
            let i = rows.iter().position(free).unwrap_or(rows.len());
            if i == rows.len() {
                rows.push(vec![]);
            }
            rows[i].push((a, b));
            i
        })
        .collect()
}

fn secs(n: usize) -> f32 {
    n as f32 / RATE as f32
}

/// 次に開いたときまで覚えておくもの。
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Kept {
    song: Option<String>,
    sel: Option<Range>,
    nums: HashMap<String, f32>,
    curve: usize,
}

const CURVES: [Curve; 3] = [Curve::Linear, Curve::Smooth, Curve::Exp];

impl Editor {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let k: Kept = if studio.read(cx).settings.view.contains_key("editor") { studio.read(cx).kept("editor") } else { Kept { curve: 1, ..Default::default() } };
        let mut nums = HashMap::new();
        for (key, s, v) in NUMS {
            let v = k.nums.get(*key).unwrap_or(v);
            nums.insert(*key, cx.new(|cx| Num::new(*s, *v, window, cx)));
        }
        let note = cx.new(|cx| InputState::new(window, cx).placeholder(tr("ひとことメモ")));
        let _subs = vec![
            cx.observe(&studio, |this: &mut Self, _, cx| {
                // 開いている曲が一覧で消されたら、閉じる
                let gone = |o: &Open| this.studio.read(cx).song(&o.song.id).is_none();
                if this.loading.is_none() && this.open.as_ref().is_some_and(gone) {
                    this.drop_edits();
                    this.close(cx);
                }
                this.follow(cx);
                cx.notify();
            }),
            cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| match e {
                Event::Changed(id) => this.refresh(id, cx),
                Event::Fixed(f) => {
                    this.arrived.push_back(f.clone());
                    this.settle(cx);
                }
                _ => {}
            }),
            cx.subscribe(&note, |this: &mut Self, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.keep_note(cx);
                }
            }),
        ];
        let mut me = Self {
            studio,
            open: None,
            loading: None,
            writing: vec![],
            saves: Default::default(),
            save_seq: 0,
            waiting: None,
            arrived: VecDeque::new(),
            landing: None,
            seq: 0,
            view: (0., 1.),
            sel: None,
            drag: None,
            grab: (px(0.), None),
            clip: None,
            repeat: false,
            busy: false,
            tool: None,
            curve: CURVES[k.curve.min(2)],
            nums,
            note,
            note_sync: false,
            wave: Default::default(),
            mini: Default::default(),
            menu: None,
            spot: None,
            words: None,
            here: None,
            typing: None,
            words_at: ScrollHandle::new(),
            line: None,
            rolling: false,
            _subs,
        };
        // 前に開いていた曲と範囲から始める
        if let Some(id) = k.song {
            me.open_at(&id, k.sel, cx);
        }
        me
    }

    /// 開いている曲、範囲、道具の値を覚えておく。
    pub fn keep(&mut self, cx: &mut Context<Self>) {
        self.keep_note(cx);
        // 読み込み中は、まだ前の値しか分からないので触らない
        if self.loading.is_some() {
            return;
        }
        let k = Kept {
            song: self.open.as_ref().map(|o| o.song.id.clone()),
            sel: self.sel.clone(),
            nums: self.nums.iter().map(|(k, n)| (k.to_string(), n.read(cx).value)).collect(),
            curve: self.curve as usize,
        };
        self.studio.update(cx, |s, _| s.keep("editor", k));
    }

    /// 書きかけのメモを曲に残す。
    fn keep_note(&mut self, cx: &mut Context<Self>) {
        let t = self.note.read(cx).value().to_string();
        // note_sync の間は、欄にまだ前の曲のメモが入っている
        if let Some(o) = self.open.as_ref().filter(|o| !self.note_sync && o.song.note != t) {
            let id = o.song.id.clone();
            self.studio.update(cx, |s, cx| s.update_song(&id, |s| s.note = t, cx));
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some() || self.loading.is_some()
    }

    pub fn dirty(&self) -> bool {
        self.open.as_ref().is_some_and(|o| !o.clean())
    }

    pub fn open(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open_at(id, None, cx);
    }

    fn open_at(&mut self, id: &str, sel: Option<Range>, cx: &mut Context<Self>) {
        if self.open.as_ref().is_some_and(|o| o.song.id == id) {
            // ほかの曲を読み込んでいる途中なら、それをやめる
            if self.loading.take().is_some() {
                self.seq += 1;
            }
            return cx.notify();
        }
        self.keep_note(cx);
        // 直しかけの曲から移るときは、失わないように保存しておく
        if self.dirty() {
            self.save(cx);
        }
        let Some(song) = self.studio.read(cx).song(id).cloned() else { return };
        self.seq += 1;
        self.loading = Some((song.id.clone(), song.title.clone()));
        self.waiting = None;
        if self.writing.contains(&song.id) {
            self.waiting = Some(sel);
        } else {
            self.load(song, sel, cx);
        }
        cx.notify();
    }

    fn load(&mut self, song: Song, sel: Option<Range>, cx: &mut Context<Self>) {
        let seq = self.seq;
        let lib = self.studio.read(cx).library();
        let work = cx.background_spawn(async move {
            let doc = lib.load_doc(&song)?;
            let pcm = doc.render();
            let peaks = Peaks::new(&pcm.0);
            anyhow::Ok((song, doc, pcm, peaks))
        });
        cx.spawn(async move |this, cx| {
            let r = work.await;
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                this.loading = None;
                match r {
                    Ok((song, doc, pcm, peaks)) => {
                        this.view = (0., doc.len().max(1) as f64);
                        let sel = sel.filter(|r| r.start < r.end && r.end <= doc.len());
                        this.tool = None;
                        this.spot = None;
                        this.words = None;
                        this.here = None;
                        this.typing = None;
                        this.note_sync = true;
                        let id = song.id.clone();
                        this.studio.update(cx, |s, _| s.load_deck(&id, pcm.clone(), true));
                        this.open = Some(Open { song, hist: History::new(doc), pcm, peaks: Arc::new(peaks), depth: 0, saved: Some(0) });
                        (this.words_at, this.line) = (ScrollHandle::new(), None);
                        this.select(sel, cx);
                        this.settle(cx);
                    }
                    Err(e) => {
                        this.studio.update(cx, |s, _| s.say_error(format!("{e:#}")));
                        cx.emit(EditorEvent::Leave);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// 曲のファイルを書き終えた。それを待っていた読み込みと、届いている結果を進める。
    fn written(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.writing.iter().position(|w| w == id) {
            self.writing.remove(i);
        }
        if let Some(l) = self.loading.as_ref().filter(|l| !self.writing.contains(&l.0)).map(|l| l.0.clone())
            && let Some(sel) = self.waiting.take()
        {
            match self.studio.read(cx).song(&l).cloned() {
                Some(s) => self.load(s, sel, cx),
                None => self.loading = None,
            }
        }
        self.settle(cx);
    }

    /// 届いた直しの結果を 1 つ、元の曲にバリアントとして加える。開いていない曲なら裏で書き込む。
    fn settle(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.arrived.front().cloned() else { return };
        if self.busy || self.writing.contains(&f.song) || self.loading.as_ref().is_some_and(|l| l.0 == f.song) {
            return;
        }
        self.arrived.pop_front();
        let Some(song) = self.studio.read(cx).song(&f.song).cloned() else { return self.apart(f, cx) };
        let take = Take { origin: f.origin.clone(), caption: f.out.request.caption.clone(), ..Default::default() };
        let title = song.title.clone();
        if let Some(o) = self.open.as_ref().filter(|o| o.song.id == f.song) {
            if o.hist.now.len() != f.base.len() {
                return self.apart(f, cx);
            }
            // 聴いている途中なら、音は替えずに数だけ増やす
            let pick = f.pick && !(self.mine(cx) && self.studio.read(cx).player.playing());
            self.landing = Some(f.clone());
            self.edit(None, move |d| generate::land(d, &f.out, f.splice, &take, pick), cx);
        } else {
            let (id, lib) = (f.song.clone(), self.studio.read(cx).library());
            self.writing.push(id.clone());
            let g = f.clone();
            let work = cx.background_spawn(async move {
                let mut song = song;
                let doc = lib.load_doc(&song)?;
                if doc.len() != g.base.len() {
                    return anyhow::Ok(None);
                }
                let new = generate::land(&doc, &g.out, g.splice, &take, g.pick);
                if !new.lines.is_empty() {
                    song.request.lyrics = generate::lyrics_text(&new.lines, &new.sections);
                }
                lib.save_doc(&mut song, &new, &new.render())?;
                Ok(Some(song))
            });
            cx.spawn(async move |this, cx| {
                let r = work.await;
                this.update(cx, |this, cx| {
                    match r {
                        Ok(Some(song)) => this.studio.update(cx, |s, cx| s.replace_song(song, cx)),
                        Ok(None) => this.apart(f, cx),
                        Err(e) => this.studio.update(cx, |s, _| s.say_error(trf("保存できません: {}", &[&format!("{e:#}")]))),
                    }
                    this.written(&id, cx);
                })
                .ok();
            })
            .detach();
        }
        self.studio.update(cx, |s, _| s.say(trf("「{}」にバリアントを足しました", &[&title])));
    }

    /// 作っている間に元の曲の長さが変わったときは、結果を別の曲として残す。
    fn apart(&mut self, f: Arc<Fixed>, cx: &mut Context<Self>) {
        let (title, lib) = {
            let s = self.studio.read(cx);
            (s.song(&f.song).map(|s| s.title.clone()).unwrap_or_default(), s.library())
        };
        let studio = self.studio.clone();
        let work = cx.background_spawn(async move {
            let d = generate::land(&f.base, &f.out, f.splice, &Take::default(), true);
            let song = Song { title: format!("{title}({})", tr(&f.origin)), fresh: true, origin: f.origin.clone(), parent: Some(f.song.clone()), request: f.out.request.clone(), lines: d.lines.clone(), sections: d.sections.clone(), ..Default::default() };
            lib.add(song, &d.render(), None)
        });
        cx.spawn(async move |_, cx| {
            let r = work.await;
            studio.update(cx, |s, cx| {
                match r {
                    Ok(x) => {
                        s.songs.insert(0, x);
                        s.say(tr("元の曲の長さが変わっていたので、結果を別の曲として保存しました"));
                    }
                    Err(e) => s.say_error(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Esc。小窓、範囲の順に閉じ、どちらも無ければ一覧へ戻る。
    pub fn escape(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_none() && self.spot.take().is_none() && self.words.take().is_none() && self.here.take().is_none() && self.tool.take().is_none() {
            if self.sel.is_none() {
                return cx.emit(EditorEvent::Leave);
            }
            self.select(None, cx);
        }
        cx.notify();
    }

    /// 保存していない編集を捨てる。
    fn drop_edits(&mut self) {
        if let Some(o) = &mut self.open {
            o.saved = Some(o.depth);
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep_note(cx);
        if self.dirty() {
            self.save(cx);
        }
        self.seq += 1;
        self.open = None;
        self.loading = None;
        self.sel = None;
        self.studio.update(cx, |s, _| s.player.set_repeat(None));
        self.keep(cx);
        cx.emit(EditorEvent::Live(None));
        cx.notify();
    }

    /// 題名や歌詞の位置が外で変わったら取り込む。
    fn refresh(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(s) = self.studio.read(cx).song(id).cloned() else { return };
        let Some(o) = self.open.as_mut().filter(|o| o.song.id == id) else { return };
        if o.clean() {
            o.hist.now.lines = s.lines.clone();
            o.hist.now.sections = s.sections.clone();
        }
        o.song = s;
        self.tell(cx);
        cx.notify();
    }

    fn tell(&mut self, cx: &mut Context<Self>) {
        let live = self.open.as_ref().map(|o| {
            Box::new(Live {
                id: o.song.id.clone(),
                doc: o.hist.now.clone(),
                request: o.request(),
                clean: o.clean(),
                range: self.sel.as_ref().map(|r| (secs(r.start), secs(r.end))),
            })
        });
        self.keep(cx);
        cx.emit(EditorEvent::Live(live));
    }

    fn mine(&self, cx: &App) -> bool {
        self.open.as_ref().is_some_and(|o| self.studio.read(cx).deck.as_deref() == Some(&o.song.id))
    }

    /// 再生位置が見えている範囲から出たら、表示を送る。
    fn follow(&mut self, cx: &mut Context<Self>) {
        if self.drag.is_some() || !self.mine(cx) {
            return;
        }
        let t = secs(self.studio.read(cx).player.position());
        let line = self.open.as_ref().and_then(|o| o.hist.now.lines.iter().position(|l| l.sung() && t < l.end));
        if line != self.line {
            self.line = line;
            line.into_iter().for_each(|i| self.show_line(i));
        }
        let (playing, p) = {
            let s = self.studio.read(cx);
            (s.player.playing(), s.player.position() as f64)
        };
        let w = self.view.1 - self.view.0;
        // 止まって始めた位置へ戻ったときも、そこを見せる
        let moved = playing || self.rolling;
        self.rolling = playing;
        if moved && (p < self.view.0 || p > self.view.1) {
            self.set_view(p - w * 0.05, w);
        }
    }

    fn len(&self) -> usize {
        self.open.as_ref().map_or(0, |o| o.hist.now.len())
    }

    fn set_view(&mut self, start: f64, width: f64) {
        let len = self.len().max(1) as f64;
        let w = width.clamp((RATE as f64 * 0.02).min(len), len);
        let a = start.clamp(0.0, len - w);
        self.view = (a, a + w);
    }

    fn zoom(&mut self, by: f64, at: f64, cx: &mut Context<Self>) {
        let w = (self.view.1 - self.view.0) * by;
        let r = (at - self.view.0) / (self.view.1 - self.view.0);
        self.set_view(at - w * r, w);
        cx.notify();
    }

    fn zoom_center(&mut self, by: f64, cx: &mut Context<Self>) {
        let p = self.studio.read(cx).player.position() as f64;
        let at = if p > self.view.0 && p < self.view.1 { p } else { (self.view.0 + self.view.1) / 2. };
        self.zoom(by, at, cx);
    }

    fn at(&self, x: Pixels) -> usize {
        let b = self.wave.get();
        let r = f64::from((x - b.left()) / b.size.width.max(px(1.)));
        (self.view.0 + (self.view.1 - self.view.0) * r).clamp(0.0, self.len() as f64) as usize
    }

    fn select(&mut self, r: Option<Range>, cx: &mut Context<Self>) {
        self.sel = r.filter(|r| r.len() > RATE as usize / 100);
        self.apply_repeat(cx);
        if let Some(o) = &self.open
            && let Some(i) = o.hist.now.lines.iter().position(|l| self.picks(l))
        {
            self.show_line(i);
        }
        self.tell(cx);
        cx.notify();
    }

    /// 選んだ範囲で歌っている行か。端が少しかかっただけの行は数えない。
    fn picks(&self, l: &Line) -> bool {
        self.sel.as_ref().is_some_and(|r| {
            let (a, b) = (secs(r.start), secs(r.end));
            l.sung() && l.end.min(b) - l.start.max(a) > (l.end - l.start).min(b - a) * 0.3
        })
    }

    /// 歌詞欄を、その行が見える所へ送る。もう見えていれば動かさない。
    fn show_line(&self, i: usize) {
        let (view, y) = (self.words_at.bounds(), self.words_at.offset().y);
        let seen = self.words_at.bounds_for_item(i).is_some_and(|b| b.top() + y >= view.top() && b.bottom() + y <= view.bottom());
        if !seen {
            // 前の行も 1 つ見せる
            self.words_at.scroll_to_top_of_item(i.saturating_sub(1));
        }
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let n = self.len();
        self.select(Some(0..n), cx);
    }

    fn apply_repeat(&mut self, cx: &mut Context<Self>) {
        if !self.mine(cx) {
            return;
        }
        let r = self.repeat.then(|| self.sel.clone().map_or((0, self.len()), |r| (r.start, r.end)));
        self.studio.update(cx, |s, _| s.player.set_repeat(r));
    }

    pub fn toggle_repeat(&mut self, cx: &mut Context<Self>) {
        self.repeat = !self.repeat;
        self.apply_repeat(cx);
        cx.notify();
    }

    /// 再生するものを、開いている曲にする。
    fn hold(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_ref().filter(|_| !self.mine(cx)) else { return };
        let (id, pcm) = (o.song.id.clone(), o.pcm.clone());
        self.studio.update(cx, |s, _| s.load_deck(&id, pcm, false));
        self.apply_repeat(cx);
    }

    fn play_from(&mut self, at: usize, cx: &mut Context<Self>) {
        self.hold(cx);
        self.studio.update(cx, |s, cx| {
            s.player.seek(at);
            s.player.play();
            cx.notify();
        });
    }

    /// 選んだ範囲を頭から再生する。
    pub fn play_sel(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.sel.clone() else { return };
        self.hold(cx);
        let repeat = self.repeat;
        self.studio.update(cx, |s, cx| {
            if repeat {
                s.player.seek(r.start);
                s.player.play();
            } else {
                s.player.play_range(r.start, r.end);
            }
            cx.notify();
        });
    }

    /// 範囲を選び、波形の見えている所に入れる。
    fn point_at(&mut self, r: Range, cx: &mut Context<Self>) {
        let (a, b) = (r.start as f64, r.end as f64);
        if a < self.view.0 || b > self.view.1 {
            let w = (self.view.1 - self.view.0).max((b - a) * 1.2);
            self.set_view((a + b - w) / 2., w);
        }
        self.select(Some(r), cx);
    }

    /// 歌詞の行の文字を、その場で直し始める。
    fn begin_typing(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(old) = self.open.as_ref().and_then(|o| o.hist.now.lines.get(i)).map(|l| l.text.clone()) else { return };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(old.clone()));
        input.update(cx, |i, cx| i.focus(window, cx));
        let sub = cx.subscribe(&input, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.finish_typing(cx);
            }
            if matches!(e, InputEvent::PressEnter { .. }) && this.typing.is_none() {
                cx.emit(EditorEvent::Typed);
            }
        });
        self.typing = Some((i, old, input, sub));
        cx.notify();
    }

    fn finish_typing(&mut self, cx: &mut Context<Self>) {
        // 計算が終わるまでは、書いたものを失わないよう欄を残す
        if self.busy {
            return;
        }
        let Some((i, old, input, _)) = self.typing.take() else { return };
        let new = input.read(cx).value().trim().to_string();
        if !new.is_empty() && new != old {
            self.edit(None, move |d| d.reword(i, &old, &new), cx);
        }
        cx.notify();
    }

    /// 選んでいればそこだけ、いなければ今の位置から再生する。
    pub fn play(&mut self, cx: &mut Context<Self>) {
        self.hold(cx);
        self.studio.update(cx, |s, cx| {
            s.player.toggle();
            cx.notify();
        });
    }

    pub fn seek(&mut self, to: usize, cx: &mut Context<Self>) {
        if self.mine(cx) {
            self.studio.update(cx, |s, cx| {
                s.player.seek(to);
                cx.notify();
            });
        }
    }

    pub fn seek_edge(&mut self, end: bool, cx: &mut Context<Self>) {
        let to = if end { self.len() } else { 0 };
        self.seek(to, cx);
        let w = self.view.1 - self.view.0;
        self.set_view(if end { to as f64 } else { 0. }, w);
    }

    /// 編集は重いことがあるので裏で計算し、終わったら履歴に積む。
    fn edit(&mut self, sel: Option<Option<Range>>, f: impl FnOnce(&Doc) -> Doc + Send + 'static, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_ref().filter(|_| !self.busy) else { return };
        let (doc, seq) = (o.hist.now.clone(), self.seq);
        self.busy = true;
        let work = cx.background_spawn(async move {
            let d = f(&doc);
            let pcm = d.render();
            let peaks = Peaks::new(&pcm.0);
            (d, pcm, peaks)
        });
        cx.spawn(async move |this, cx| {
            let (d, pcm, peaks) = work.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                let landed = this.landing.take();
                if this.seq != seq {
                    // 加えている間に別の曲へ移った。もう一度、裏で加える
                    this.arrived.extend(landed);
                    return this.settle(cx);
                }
                if d.is_empty() {
                    this.studio.update(cx, |s, _| s.say_error(tr("曲が空になるので、やめました")));
                    return cx.notify();
                }
                let Some(o) = &mut this.open else { return };
                if o.saved.is_some_and(|s| s > o.depth) {
                    o.saved = None;
                }
                // 処理の間に付けた印を引き継ぐ
                let marks: Vec<_> = o.hist.now.spots.iter().flat_map(|s| &s.takes).map(|t| (t.id.clone(), t.good)).collect();
                o.hist.push(d);
                marks.iter().for_each(|(id, good)| o.hist.now.mark(id, *good));
                o.depth += 1;
                this.shown(pcm, Arc::new(peaks), sel, cx);
                if landed.is_some() {
                    this.save(cx);
                }
                this.settle(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn shown(&mut self, pcm: Pcm, peaks: Arc<Peaks>, sel: Option<Option<Range>>, cx: &mut Context<Self>) {
        let whole = self.view.0 <= 0. && self.view.1 >= self.open.as_ref().map_or(0, |o| o.pcm.0.len()) as f64;
        let Some(o) = &mut self.open else { return };
        o.pcm = pcm.clone();
        o.peaks = peaks;
        let id = o.song.id.clone();
        let n = self.len();
        let (a, w) = if whole { (0., n as f64) } else { (self.view.0, self.view.1 - self.view.0) };
        self.set_view(a, w);
        if self.studio.read(cx).deck.as_deref().is_none_or(|d| d == id) {
            self.studio.update(cx, |s, _| s.load_deck(&id, pcm, true));
        }
        let next = sel.unwrap_or_else(|| self.sel.clone()).map(|r| r.start.min(n)..r.end.min(n));
        self.select(next, cx);
    }

    fn travel(&mut self, redo: bool, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(o) = &mut self.open else { return };
        if !(if redo { o.hist.redo() } else { o.hist.undo() }) {
            return;
        }
        o.depth = if redo { o.depth + 1 } else { o.depth.saturating_sub(1) };
        let (doc, seq) = (o.hist.now.clone(), self.seq);
        self.busy = true;
        let work = cx.background_spawn(async move {
            let pcm = doc.render();
            let peaks = Peaks::new(&pcm.0);
            (pcm, peaks)
        });
        cx.spawn(async move |this, cx| {
            let (pcm, peaks) = work.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if this.seq == seq {
                    this.shown(pcm, Arc::new(peaks), None, cx);
                }
                this.settle(cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.travel(false, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.travel(true, cx);
    }

    fn need(&mut self, cx: &mut Context<Self>) -> Option<Range> {
        if self.sel.is_none() && self.open.is_some() {
            self.studio.update(cx, |s, cx| {
                s.say(tr("先に、波形の上をドラッグして範囲を選んでください"));
                cx.notify();
            });
        }
        self.sel.clone()
    }

    fn range_or_all(&self) -> Range {
        self.sel.clone().unwrap_or(0..self.len())
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(r) = self.need(cx) else { return false };
        self.clip = self.open.as_ref().map(|o| o.hist.now.copy(&r));
        cx.notify();
        true
    }

    pub fn cut(&mut self, cx: &mut Context<Self>) {
        if self.copy(cx) {
            self.delete(cx);
        }
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        self.paste_at(self.cursor(cx), None, cx);
    }

    /// 選んだ範囲と置き換える。
    fn paste_over(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.sel.clone() {
            self.paste_at(r.start, Some(r), cx);
        }
    }

    /// 開いている曲の再生位置。
    fn cursor(&self, cx: &App) -> usize {
        if self.mine(cx) { self.studio.read(cx).player.position() } else { 0 }
    }

    /// at に貼り付ける。sel があれば、そこと置き換える。
    fn paste_at(&mut self, at: usize, sel: Option<Range>, cx: &mut Context<Self>) {
        let Some(c) = self.clip.clone() else { return };
        let at = at.min(self.len());
        let n = c.len();
        self.edit(
            Some(Some(at..at + n)),
            move |d| match sel {
                Some(r) => d.delete(&r).insert(at, &c),
                None => d.insert(at, &c),
            },
            cx,
        );
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.need(cx) {
            self.edit(Some(None), move |d| d.delete(&r), cx);
        }
    }

    fn crop(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.need(cx) {
            self.edit(Some(None), move |d| d.crop(&r), cx);
        }
    }

    fn mute(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = self.need(cx) {
            self.edit(None, move |d| d.silence(&r), cx);
        }
    }

    fn part_song(&mut self, cx: &mut Context<Self>) {
        if let (Some(r), Some(o)) = (self.need(cx), &self.open) {
            let t = format!("{} {}-{}", o.song.title, ui::clock(secs(r.start)), ui::clock(secs(r.end)));
            self.to_songs(vec![(r, t)], cx);
        }
    }

    /// 今の状態を保存する。元の音は残るので、いつでも戻せる。
    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.dirty() {
            self.write(cx);
        }
    }

    /// 今の状態を、裏でファイルに書く。
    fn write(&mut self, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_mut() else { return };
        let mut song = o.song.clone();
        song.request = o.request();
        o.song = song.clone();
        o.saved = Some(o.depth);
        let (doc, pcm, id) = (o.hist.now.clone(), o.pcm.clone(), song.id.clone());
        let lib = self.studio.read(cx).library();
        self.writing.push(id.clone());
        self.save_seq += 1;
        let (n, saves) = (self.save_seq, self.saves.clone());
        let work = cx.background_spawn(async move {
            let mut last = saves.lock().unwrap_or_else(|e| e.into_inner());
            if last.get(&song.id).is_some_and(|l| *l > n) {
                return anyhow::Ok(None);
            }
            lib.save_doc(&mut song, &doc, &pcm)?;
            last.insert(song.id.clone(), n);
            Ok(Some(song))
        });
        cx.spawn(async move |this, cx| {
            let r = work.await;
            this.update(cx, |this, cx| {
                this.studio.update(cx, |s, cx| match r {
                    Ok(song) => song.into_iter().for_each(|x| s.replace_song(x, cx)),
                    Err(e) => s.say_error(trf("保存できません: {}", &[&format!("{e:#}")])),
                });
                this.written(&id, cx);
            })
            .ok();
        })
        .detach();
        self.tell(cx);
        cx.notify();
    }

    /// 編集する前の、作ったときの音に戻す。
    fn restore_original(&mut self, cx: &mut Context<Self>) {
        let Some(o) = &self.open else { return };
        let mut song = o.song.clone();
        let lib = self.studio.read(cx).library();
        match lib.restore(&mut song) {
            Ok(()) => {
                let id = song.id.clone();
                self.studio.update(cx, |s, _| {
                    if let Some(o) = s.songs.iter_mut().find(|o| o.id == id) {
                        *o = song;
                    }
                    s.say(tr("作ったときの音に戻しました"));
                });
                self.open = None;
                self.open(&id, cx);
            }
            Err(e) => self.studio.update(cx, |s, _| s.say_error(format!("{e:#}"))),
        }
    }

    /// いくつかの範囲を、それぞれ新しい曲として保存する。
    fn to_songs(&mut self, parts: Vec<(Range, String)>, cx: &mut Context<Self>) {
        let Some(o) = &self.open else { return };
        let (doc, base, lib) = (o.hist.now.clone(), o.song.clone(), self.studio.read(cx).library());
        let request = o.request();
        let work = cx.background_spawn(async move {
            parts
                .into_iter()
                .map(|(r, title)| {
                    let d = doc.copy(&r);
                    let mut request = request.clone();
                    if !d.lines.is_empty() {
                        request.lyrics = generate::lyrics_text(&d.lines, &d.sections);
                    }
                    request.duration = d.seconds();
                    let s = Song { title, origin: "切り出し".into(), parent: Some(base.id.clone()), request, lines: d.lines.clone(), sections: d.sections.clone(), models: base.models.clone(), ..Default::default() };
                    lib.add(s, &d.render(), None)
                })
                .collect::<anyhow::Result<Vec<_>>>()
        });
        let studio = self.studio.clone();
        cx.spawn(async move |_, cx| {
            let r = work.await;
            studio.update(cx, |s, cx| {
                match r {
                    Ok(v) => {
                        s.say(trf("新しい曲にしました({} 曲)", &[&v.len().to_string()]));
                        for x in v {
                            s.songs.insert(0, x);
                        }
                    }
                    Err(e) => s.say_error(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn split(&mut self, cx: &mut Context<Self>) {
        self.split_at(self.cursor(cx), cx);
    }

    fn split_at(&mut self, at: usize, cx: &mut Context<Self>) {
        let n = self.len();
        let Some(o) = &self.open else { return };
        if at < RATE as usize / 10 || at + RATE as usize / 10 > n {
            return self.studio.update(cx, |s, _| s.say(tr("分けたい位置をクリックしてから押してください")));
        }
        let t = o.song.title.clone();
        self.to_songs(vec![(0..at, format!("{t} (1)")), (at..n, format!("{t} (2)"))], cx);
    }

    fn apply_tool(&mut self, t: Tool, cx: &mut Context<Self>) {
        let v = |k: &str| self.nums[k].read(cx).value;
        let r = self.range_or_all();
        match t {
            Tool::Gain => {
                let db = v("gain");
                self.edit(None, move |d| d.gain(&r, db), cx)
            }
            Tool::Fade => {}
            Tool::Tone => {
                let (b, t) = (v("bass"), v("treble"));
                self.edit(None, move |d| d.tone(&r, b, t), cx)
            }
            Tool::Stretch => {
                let (t, p) = (v("tempo"), v("pitch"));
                let sel = self.sel.clone().map(|r| r.start..r.start + (r.len() as f32 / t) as usize);
                self.edit(Some(sel), move |d| d.stretch(&r, t, p), cx)
            }
            Tool::Silence => {
                let n = samples(v("silence"));
                let at = self.cursor(cx).min(self.len());
                self.edit(Some(Some(at..at + n)), move |d| d.insert_silence(at, n), cx)
            }
        }
    }

    fn fade(&mut self, fade_in: bool, cx: &mut Context<Self>) {
        let (n, c) = (samples(self.nums["fade"].read(cx).value).min(self.len()), self.curve);
        // 選んでいなければ、曲の頭か終わりに掛ける
        let r = self.sel.clone().unwrap_or(if fade_in { 0..n } else { self.len() - n..self.len() });
        self.edit(None, move |d| d.fade(&r, fade_in, c), cx);
    }

    fn mouse_down(&mut self, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let at = self.at(e.position.x);
        if e.modifiers.shift
            && let Some(r) = self.sel.clone()
        {
            let r = if at < (r.start + r.end) / 2 { at..r.end } else { r.start..at };
            return self.select(Some(r), cx);
        }
        let near = (self.view.1 - self.view.0) / f64::from(f32::from(self.wave.get().size.width).max(1.)) * 6.;
        let drag = match &self.sel {
            Some(r) if (r.start as f64 - at as f64).abs() < near => Drag::Edge(r.end, r.start as isize - at as isize),
            Some(r) if (r.end as f64 - at as f64).abs() < near => Drag::Edge(r.start, r.end as isize - at as isize),
            _ => Drag::Select(at),
        };
        self.grip(drag, e.position.x);
    }

    fn grip(&mut self, drag: Drag, x: Pixels) {
        (self.drag, self.grab) = (Some(drag), (x, self.sel.clone()));
    }

    /// 押した所からほとんど動いていないか。
    fn still(&self, x: Pixels) -> bool {
        (x - self.grab.0).abs() <= px(3.)
    }

    /// 選んだ範囲の両端に付ける、掴んで動かすつまみ。範囲が狭くても重ならないよう、外側に置く。
    fn render_grips(&self, cx: &Context<Self>) -> Vec<Stateful<Div>> {
        const W: f32 = 11.;
        let Some(r) = self.sel.clone() else { return vec![] };
        [(false, r.start, r.end), (true, r.end, r.start)]
            .into_iter()
            .filter_map(|(end, at, keep)| {
                let x = self.frac(at as f64);
                // 曲や表示の端では、切れないよう内側に置く
                let w = self.wave.get().size.width;
                // 開いた直後は、まだ幅が決まっていない
                let room = px(W) / if w > px(0.) { w } else { px(1000.) };
                let left = if end { x <= 1. - room } else { x < room };
                (-1e-4..=1.0001).contains(&x).then(|| {
                    div()
                        .id(if end { "grip-end" } else { "grip-start" })
                        .group("grip")
                        .absolute()
                        .top_0()
                        .h_full()
                        .left(relative(x))
                        .ml(px(if left { -1. } else { 1. - W }))
                        .w(px(W))
                        .flex()
                        .items_center()
                        .cursor_ew_resize()
                        .child(
                            div()
                                .size_full()
                                .max_h(px(44.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(2.))
                                // 赤い波形の上でも見えるよう、地は白くする
                                .bg(theme::raised())
                                .border_1()
                                .border_color(theme::accent())
                                .map(|d| if left { d.rounded_r(px(5.)) } else { d.rounded_l(px(5.)) })
                                .group_hover("grip", |d| d.max_h(px(60.)))
                                .children([0, 1].map(|_| div().w(px(1.)).h(px(14.)).bg(theme::accent()))),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.grip(Drag::Edge(keep, at as isize - this.at(e.position.x) as isize), e.position.x);
                            }),
                        )
                })
            })
            .collect()
    }

    fn mouse_move(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        if e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        match self.drag {
            Some(Drag::Overview) => self.move_view(e.position.x, cx),
            Some(Drag::Select(a) | Drag::Edge(a, _)) => {
                let off = if let Some(Drag::Edge(_, off)) = self.drag { off } else { 0 };
                let b = self.at(e.position.x).saturating_add_signed(off).min(self.len());
                self.sel = if self.still(e.position.x) { self.grab.1.clone() } else { (a != b).then(|| a.min(b)..a.max(b)) };
                cx.notify();
            }
            None => {}
        }
    }

    fn mouse_up(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        match self.drag.take() {
            // クリックは再生位置を動かすだけで、選択は変えない
            Some(Drag::Select(_) | Drag::Edge(..)) if self.still(e.position.x) => {
                self.sel = self.grab.1.take();
                self.hold(cx);
                self.seek(self.at(e.position.x), cx);
            }
            Some(Drag::Select(a)) => {
                let b = self.at(e.position.x);
                self.select(Some(a.min(b)..a.max(b)), cx);
            }
            Some(Drag::Edge(..)) => {
                let r = self.sel.clone();
                self.select(r, cx);
            }
            _ => {}
        }
    }

    fn move_view(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let b = self.mini.get();
        let r = f64::from((x - b.left()) / b.size.width.max(px(1.)));
        let w = self.view.1 - self.view.0;
        self.set_view(r * self.len() as f64 - w / 2., w);
        cx.notify();
    }

    fn wheel(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        let d = e.delta.pixel_delta(px(20.));
        let w = self.view.1 - self.view.0;
        if e.modifiers.shift || d.x.abs() > d.y.abs() {
            let by = if d.x.abs() > d.y.abs() { d.x } else { d.y };
            self.set_view(self.view.0 - w * f64::from(f32::from(by)) / 600., w);
            cx.notify();
        } else {
            let at = self.at(e.position.x) as f64;
            self.zoom((-f64::from(f32::from(d.y)) / 250.).exp(), at, cx);
        }
    }

    fn frac(&self, n: f64) -> f32 {
        ((n - self.view.0) / (self.view.1 - self.view.0)) as f32
    }

    /// 帯の中の 1 区切り。見えていなければ None。
    fn slot(&self, a: f32, b: f32) -> Option<Div> {
        let (x, y) = (self.frac(a as f64 * RATE as f64).max(-0.01), self.frac(b as f64 * RATE as f64).min(1.01));
        (y > 0. && x < 1. && y > x).then(|| div().absolute().top_0().h_full().left(relative(x)).w(relative(y - x)).overflow_hidden())
    }

    fn render_wave(&self, o: &Open, cx: &Context<Self>) -> Div {
        let view = self.view;
        let w = view.1 - view.0;
        let head = if self.mine(cx) { self.studio.read(cx).player.position() } else { 0 };
        let (peaks, cell, sel) = (o.peaks.clone(), self.wave.clone(), self.sel.clone());
        // 目盛りの間隔は、10 個前後になるように選ぶ
        let span = w / RATE as f64;
        let step = [0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1., 2., 5., 10., 15., 30., 60., 120.].into_iter().find(|s| span / s <= 12.).unwrap_or(300.);
        let first = (view.0 / RATE as f64 / step).ceil() as i64;
        let ticks = (first..).map(|i| i as f64 * step).take_while(|t| t * (RATE as f64) < view.1).map(|t| {
            let label = if step < 0.1 { format!("{:.2}", t) } else if step < 1. { ui::clock1(t as f32) } else { ui::clock(t as f32) };
            div()
                .absolute()
                .top_0()
                .h_full()
                .left(relative(self.frac(t * RATE as f64)))
                .pl(px(4.))
                .border_l_1()
                .border_color(theme::line())
                .text_size(px(11.))
                .text_color(theme::muted())
                .child(label)
        });
        let spots = &o.hist.now.spots;
        let sections = o.hist.now.sections.iter().enumerate().filter_map(|(i, s)| {
            let c = theme::section(align::kind(&s.name));
            let r = samples(s.start)..samples(s.end);
            Some(
                self.slot(s.start, s.end)?
                    .id(("section", i))
                    .border_l_1()
                    .border_color(theme::panel())
                    .bg(c)
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::white())
                    .cursor_pointer()
                    .gap(px(4.))
                    .child(div().min_w_0().truncate().child(tr(section_name(&s.name))))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Some(r.clone()), cx))),
            )
        });
        let bars: Vec<(usize, usize, Bar)> = spots.iter().enumerate().flat_map(|(i, s)| s.bars().into_iter().enumerate().map(move |(j, b)| (i, j, b))).collect();
        // 引いて見ているときは、押せる幅まで広げた姿で重なりを見る
        let wide = self.wave.get().size.width;
        let least = (span / f64::from(f32::from(if wide > px(0.) { wide } else { px(1000.) }))) as f32 * BAR_MIN;
        let rows = lanes(&bars.iter().map(|(_, _, b)| (b.start, b.end.max(b.start + least))).collect::<Vec<_>>());
        let deep = rows.iter().max().map_or(0, |n| n + 1) as f32;
        let bars: Vec<_> = bars.iter().zip(rows).filter_map(|((i, j, b), n)| Some(self.spot_bar((*i, *j), &spots[*i], b, cx)?.top(px(n as f32 * BAR_H)).h(px(BAR_H - 2.)))).collect();
        let tints = o.hist.now.sections.iter().filter_map(|s| Some(self.slot(s.start, s.end)?.bg(theme::section(align::kind(&s.name)).opacity(0.10))));
        let t = secs(head);
        let lines = o.hist.now.lines.iter().enumerate().filter_map(|(i, l)| {
            let r = samples(l.start)..samples(l.end);
            let now = t >= l.start && t < l.end;
            Some(
                self.slot(l.start, l.end)?
                    .id(("lyric", i))
                    .px(px(5.))
                    .flex()
                    .items_center()
                    .border_l_1()
                    .border_color(theme::line())
                    .bg(if now { theme::picked() } else { theme::raised() })
                    .text_size(px(12.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hover()))
                    .child(div().truncate().child(l.text.clone()))
                    .on_mouse_down(MouseButton::Right, self.on_words(i, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.select(Some(r.clone()), cx))),
            )
        });
        let row = |h: f32| div().relative().w_full().h(px(h)).flex_none().overflow_hidden();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(180.))
            .mx(px(16.))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(theme::desk())
            .child(row(20.).children(ticks))
            .when(!o.hist.now.sections.is_empty(), |d| d.child(row(24.).children(sections).on_mouse_down(MouseButton::Right, self.on_here(cx))))
            .when(deep > 0., |d| d.child(div().id("bars").flex_shrink(1.).min_h(px(BAR_H)).w_full().max_h(px(BAR_H * 6.)).overflow_y_scroll().child(row(BAR_H * deep).children(bars))))
            .child(
                div()
                    .id("wave")
                    .relative()
                    .flex_1()
                    .min_h(px(90.))
                    .cursor(CursorStyle::IBeam)
                    .children(tints)
                    .child(
                        canvas(
                            move |b, _, _| cell.set(b),
                            move |b, _, window, _| {
                                let n = f32::from(b.size.width).max(1.) as usize;
                                let mid = b.center().y;
                                let half = b.size.height / 2. - px(6.);
                                if let Some(r) = &sel {
                                    let x = |s: usize| b.left() + b.size.width * (((s as f64 - view.0) / w).clamp(0., 1.) as f32);
                                    let (x0, x1) = (x(r.start), x(r.end));
                                    window.paint_quad(fill(Bounds::from_corners(point(x0, b.top()), point(x1, b.bottom())), theme::accent().opacity(0.20)));
                                    for x in [x0, x1] {
                                        window.paint_quad(fill(Bounds::new(point(x - px(1.), b.top()), size(px(2.), b.size.height)), theme::accent()));
                                    }
                                }
                                for i in 0..n {
                                    let (s, e) = (view.0 + w * i as f64 / n as f64, view.0 + w * (i + 1) as f64 / n as f64);
                                    let [lo, hi, rms] = peaks.range(s, e);
                                    let x = b.left() + px(i as f32);
                                    let mut bar = |lo: f32, hi: f32, c: Hsla| {
                                        let top = mid - half * hi.clamp(-1., 1.);
                                        let h = (half * (hi.clamp(-1., 1.) - lo.clamp(-1., 1.))).max(px(1.));
                                        window.paint_quad(fill(Bounds::new(point(x, top), size(px(1.), h)), c));
                                    };
                                    bar(lo, hi, theme::accent().opacity(0.45));
                                    bar(-rms, rms, theme::accent());
                                }
                                let h = (head as f64 - view.0) / w;
                                if (0. ..=1.).contains(&h) {
                                    let x = b.left() + b.size.width * h as f32;
                                    window.paint_quad(fill(Bounds::new(point(x - px(1.), b.top()), size(px(2.), b.size.height)), theme::head()));
                                }
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .children(self.render_grips(cx))
                    .children(self.render_working(o, cx))
                    .children(self.here.filter(|h| !self.inside(h.1)).map(|h| div().absolute().top_0().h_full().w(px(1.)).left(relative(self.frac(h.1 as f64))).bg(theme::ink())))
                    .on_mouse_down(MouseButton::Right, self.on_here(cx))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, e: &MouseDownEvent, _, cx| this.mouse_down(e, cx)))
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, _, cx| this.wheel(e, cx))),
            )
            .when(!o.hist.now.lines.is_empty(), |d| d.child(row(28.).children(lines)))
    }

    /// 曲全体の縮小図。枠が今見えている範囲。
    fn render_overview(&self, o: &Open, cx: &Context<Self>) -> impl IntoElement {
        let (peaks, cell, view, n) = (o.peaks.clone(), self.mini.clone(), self.view, self.len().max(1) as f64);
        let head = if self.mine(cx) { self.studio.read(cx).player.position() as f64 / n } else { 0. };
        div()
            .id("overview")
            .mx(px(16.))
            .mt(px(6.))
            .h(px(34.))
            .flex_none()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(theme::desk())
            .cursor_pointer()
            .child(
                canvas(
                    move |b, _, _| cell.set(b),
                    move |b, _, window, _| {
                        let w = f32::from(b.size.width).max(1.) as usize;
                        for i in (0..w).step_by(2) {
                            let [lo, hi, _] = peaks.range(n * i as f64 / w as f64, n * (i + 2) as f64 / w as f64);
                            let h = (b.size.height * ((hi - lo) / 2.).clamp(0.03, 1.)) * 0.8;
                            window.paint_quad(fill(Bounds::new(point(b.left() + px(i as f32), b.center().y - h / 2.), size(px(1.), h)), theme::muted().opacity(0.6)));
                        }
                        let x = |v: f64| b.left() + b.size.width * (v / n) as f32;
                        window.paint_quad(fill(Bounds::from_corners(point(x(view.0), b.top()), point(x(view.1), b.bottom())), theme::accent().opacity(0.16)));
                        window.paint_quad(fill(Bounds::new(point(b.left() + b.size.width * head as f32, b.top()), size(px(1.5), b.size.height)), theme::head()));
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, _, cx| {
                    this.drag = Some(Drag::Overview);
                    this.move_view(e.position.x, cx);
                }),
            )
    }

    fn render_tools(&self, o: &Open, cx: &Context<Self>) -> Div {
        let has = self.sel.is_some();
        let gap = || div().w(px(1.)).h(px(20.)).mx(px(4.)).flex_none().bg(theme::line());
        let b = |id: &'static str, name: &str, tip: &str, on: bool, f: fn(&mut Self, &mut Context<Self>)| {
            ui::enabled(ui::icon_button(id, name, tip), on).on_click(cx.listener(move |this, _, _, cx| f(this, cx)))
        };
        let t = |tool: Tool, id: &'static str, label: &str| {
            ui::chip(id, label, self.tool == Some(tool)).on_click(cx.listener(move |this, _, _, cx| {
                this.tool = (this.tool != Some(tool)).then_some(tool);
                cx.notify();
            }))
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(3.))
            .px(px(14.))
            .py(px(8.))
            .flex_none()
            .child(b("undo", "undo-2", "元に戻す (Ctrl+Z)", o.hist.can_undo(), Self::undo))
            .child(b("redo", "redo-2", "やり直す (Ctrl+Y)", o.hist.can_redo(), Self::redo))
            .child(gap())
            .child(
                ui::tinted_button("repeat", "repeat", if self.repeat { theme::accent() } else { theme::muted() }, "選んだ範囲を繰り返す (L)")
                    .when(self.repeat, |d| d.bg(theme::picked()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_repeat(cx))),
            )
            .child(b("cut", "scissors", "切り取る (Ctrl+X)", has, Self::cut))
            .child(b("copy", "copy", "コピー (Ctrl+C)", has, |s, cx| {
                s.copy(cx);
            }))
            .child(b("paste", "clipboard-paste", "貼り付ける (Ctrl+V)", self.clip.is_some(), Self::paste))
            .child(b("remove", "trash", "範囲を削って詰める (Delete)", has, Self::delete))
            .child(b("crop", "crop", "選んだ範囲だけ残す", has, Self::crop))
            .child(b("mute", "volume-x", "範囲を無音にする", has, Self::mute))
            .child(b("reverse", "rewind", "範囲を逆再生にする", has, |s, cx| {
                if let Some(r) = s.need(cx) {
                    s.edit(None, move |d| d.reverse(&r), cx);
                }
            }))
            .child(gap())
            .child(t(Tool::Gain, "t-gain", "音量"))
            .child(t(Tool::Fade, "t-fade", "フェード"))
            .child(t(Tool::Tone, "t-tone", "音質"))
            .child(t(Tool::Stretch, "t-stretch", "速さと高さ"))
            .child(t(Tool::Silence, "t-silence", "無音を足す"))
            .child(gap())
            .child(b("split", "split", "今の位置で 2 曲に分ける", true, Self::split))
            .child(b("clip-song", "file-music", "選んだ範囲を新しい曲にする", has, Self::part_song))
            .child(div().flex_1())
            .child(b("zoom-out", "zoom-out", "縮める", true, |s, cx| s.zoom_center(1.6, cx)))
            .child(b("zoom-in", "zoom-in", "広げる", true, |s, cx| s.zoom_center(0.625, cx)))
            .child(ui::button("fit", if has { "範囲に合わせる" } else { "全体を見る" }, Kind::Quiet).on_click(cx.listener(|s, _, _, cx| {
                let r = s.range_or_all();
                let full = s.view.0 <= r.start as f64 && s.view.1 - s.view.0 <= r.len() as f64 * 1.12;
                if s.sel.is_some() && !full {
                    s.set_view(r.start as f64 - r.len() as f64 * 0.05, r.len() as f64 * 1.1);
                } else {
                    s.set_view(0., s.len() as f64);
                }
                cx.notify();
            })))
    }

    fn render_tool(&self, t: Tool, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let n = |k: &str| div().w(px(300.)).child(self.nums[k].clone());
        let row = div().flex().flex_wrap().items_center().gap(px(14.)).mx(px(16.)).mb(px(8.)).px(px(12.)).py(px(6.)).rounded(px(8.)).bg(theme::raised()).border_1().border_color(theme::line());
        let whole = self.sel.is_none() && !matches!(t, Tool::Silence);
        let row = match t {
            Tool::Gain => row.child(n("gain")).child(ui::button("normalize-sel", "最大まで上げる", Kind::Outline).on_click(cx.listener(|s, _, _, cx| {
                let r = s.range_or_all();
                s.edit(None, move |d| d.normalize(&r, -1.0), cx);
            }))),
            Tool::Fade => {
                return row
                    .when(self.sel.is_none(), |d| d.child(n("fade")))
                    .child(div().w(px(240.)).child(ui::segments("curve", &[(0, "直線"), (1, "なめらか"), (2, "急")], self.curve as usize, move |v, _, cx| {
                        me.update(cx, |s, cx| {
                            s.curve = CURVES[v];
                            cx.notify();
                        })
                        .ok();
                    })))
                    .child(ui::button("fade-in", "だんだん大きく", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.fade(true, cx))))
                    .child(ui::button("fade-out", "だんだん小さく", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.fade(false, cx))));
            }
            Tool::Tone => row.child(n("bass")).child(n("treble")),
            Tool::Stretch => row.child(n("tempo")).child(n("pitch")),
            Tool::Silence => row.child(n("silence")),
        };
        row.child(ui::button("apply-tool", if whole { "曲全体に適用" } else { "適用" }, Kind::Primary).on_click(cx.listener(move |s, _, _, cx| s.apply_tool(t, cx))))
    }

    fn render_ai(&self, o: &Open, cx: &Context<Self>) -> Div {
        let id = o.song.id.clone();
        let list: &[(Task, &str)] = &[
            (Task::Extract, "パートを抜き出す"),
            (Task::Extend, "続きを作る"),
            (Task::Complete, "伴奏や歌を付ける"),
            (Task::Cover, "カバーを作る"),
        ];
        div().flex().flex_wrap().items_center().gap(px(6.)).px(px(16.)).py(px(8.)).children(list.iter().enumerate().map(|(i, (t, label))| {
            let (t, id) = (*t, id.clone());
            ui::chip(("ai", i), label, false).on_click(cx.listener(move |_, _, _, cx| cx.emit(EditorEvent::Begin(t, id.clone()))))
        }))
    }

    /// 直した所だけを区切ったバー。押すと切り替えのメニューを開く。
    fn spot_bar(&self, (i, j): (usize, usize), s: &Spot, b: &Bar, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let fresh = b.takes.iter().any(|k| s.takes[*k].fresh);
        let open = self.spot.is_some_and(|o| (o.1, o.2) == (i, j));
        let range = samples(b.start)..samples(b.end);
        // 重なる別のバーのものが入っているときは、どれも入っていない
        let now = if s.now == 0 { Some(0) } else { b.takes.iter().position(|k| *k == s.now).map(|n| n + 1) };
        // 枠の色は、入っているものの印。どれも入っていなければ、良いものがあるか、全て悪いか
        let mark = match now {
            Some(_) => s.takes[s.now].good,
            None if b.takes.iter().any(|k| s.takes[*k].good == Some(true)) => Some(true),
            None if b.takes.iter().all(|k| s.takes[*k].good == Some(false)) => Some(false),
            None => None,
        };
        let color = match mark {
            Some(true) => theme::good(),
            Some(false) => theme::muted(),
            None => theme::accent(),
        };
        // 名前の入りきらない幅なら、数だけにする
        let wide = (b.end - b.start) as f64 * RATE as f64 > (self.view.1 - self.view.0) * 0.1;
        Some(
            self.slot(b.start, b.end)?
                .id(("spot", i * 1000 + j))
                // 引いて見ているときも、押せる幅を残す
                .min_w(px(BAR_MIN))
                .px(px(5.))
                .flex()
                .items_center()
                .gap(px(5.))
                .rounded(px(4.))
                .border_1()
                .when(mark.is_some(), |d| d.border_2())
                .border_color(color)
                .bg(if fresh { theme::fresh() } else { theme::raised() })
                .when(open, |d| d.bg(theme::picked()))
                .when(now.is_none(), |d| d.opacity(0.6))
                .text_size(px(12.))
                .text_color(color)
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover()))
                .child(div().flex_none().font_weight(FontWeight::BOLD).child(format!("({})", b.takes.len() + 1)))
                .children(now.filter(|_| wide).map(|n| div().min_w_0().truncate().child(take_name(n))))
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    this.spot = Some((e.position(), i, j));
                    this.select(Some(range.clone()), cx);
                    cx.notify();
                })),
        )
    }

    /// バリアントに良し悪しの印を付け、その場で保存する。
    fn mark(&mut self, take: &str, good: Option<bool>, cx: &mut Context<Self>) {
        let Some(o) = self.open.as_mut() else { return };
        o.hist.mark(take, good);
        let id = o.song.id.clone();
        let find = |s: &mut Song| s.spots.iter_mut().flat_map(|s| &mut s.takes).find(|t| t.id == take).map(|t| t.rate(good));
        let known = self.studio.read(cx).song(&id).is_some_and(|s| s.spots.iter().flat_map(|s| &s.takes).any(|t| t.id == take));
        if known && !self.writing.contains(&id) {
            self.studio.update(cx, |s, cx| s.update_song(&id, |s| _ = find(s), cx));
        } else {
            // まだファイルに無いか、書いている途中なら、丸ごと書き直す
            self.write(cx);
        }
        cx.notify();
    }

    /// 範囲のバリアントを選ぶメニュー。聴き比べられるよう、選んでも閉じない。
    fn render_spot(&self, o: &Open, cx: &Context<Self>) -> Option<AnyElement> {
        let (at, i, j) = self.spot?;
        let s = o.hist.now.spots.get(i)?;
        let b = s.bars().into_iter().nth(j)?;
        let only = b.takes.len() == 1;
        let (from, to) = (b.start - s.start, b.end - s.start);
        let items = std::iter::once(0).chain(b.takes).enumerate().map(|(n, k)| {
            let t = &s.takes[k];
            let on = k == s.now;
            let name = take_name(n);
            let words = t.lines.iter().filter(|l| (from..to).contains(&((l.start + l.end) / 2.))).map(|l| l.text.as_str()).collect::<Vec<_>>().join(" / ");
            let what = if k == 0 { String::new() } else { format!("{}・{}", tr(&t.origin), t.created.format("%H:%M")) };
            div()
                .id(("take", k))
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(5.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(t.fresh, |d| d.bg(theme::fresh()))
                .when(on, |d| d.bg(theme::picked()))
                .hover(|s| s.bg(theme::hover()))
                .child(div().size(px(16.)).flex_none().when(on, |d| d.child(ui::icon("check", theme::accent()))))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .when(t.good == Some(false), |d| d.opacity(0.45))
                        .child(div().flex().justify_between().gap(px(8.)).text_size(px(13.)).when(on, |d| d.font_weight(FontWeight::BOLD)).child(name).child(ui::hint(what)))
                        .when(!words.is_empty(), |d| d.child(ui::full(("take-words", k), words).text_size(px(12.)).text_color(theme::muted()))),
                )
                .child(div().flex().flex_none().gap(px(3.)).children([(true, "thumbs-up", theme::good()), (false, "thumbs-down", theme::muted())].map(|(v, icon, color)| {
                    let (id, on) = (t.id.clone(), t.good == Some(v));
                    ui::tinted_button((icon, k), icon, if on { theme::raised() } else { theme::muted().opacity(0.7) }, "").when(on, |d| d.bg(color).hover(|s| s.bg(color.opacity(0.8)))).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.mark(&id, (!on).then_some(v), cx);
                    }))
                })))
                .child(div().size(px(28.)).flex_none().when(k > 0, |d| {
                    d.child(ui::icon_button(("take-drop", k), "trash", "削除").on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if only {
                            this.spot = None;
                        }
                        this.edit(None, move |d| d.drop_take(i, k), cx);
                    })))
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !on {
                        this.edit(None, move |d| d.choose(i, k), cx);
                    }
                }))
        });
        let list = ui::popup().w(px(400.)).flex().flex_col().gap(px(2.)).children(items);
        Some(self.float(at, list, cx))
    }

    /// 押した位置に出す小窓。外を押すと閉じる。
    fn float(&self, at: Point<Pixels>, list: Div, cx: &Context<Self>) -> AnyElement {
        ui::menu_at(
            at,
            list.on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                (this.spot, this.words, this.here) = (None, None, None);
                cx.notify();
            })),
        )
    }

    /// 選んだ範囲の中か。
    fn inside(&self, at: usize) -> bool {
        self.sel.as_ref().is_some_and(|r| r.contains(&at))
    }

    /// 波形の右クリック。
    fn on_here(&self, cx: &Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(|this, e: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.here = Some((e.position, this.at(e.position.x)));
            cx.notify();
        })
    }

    /// 選んだ範囲の中なら範囲への操作、外なら押した所への操作を出す。
    fn render_here(&self, o: &Open, cx: &Context<Self>) -> Option<AnyElement> {
        let (pos, at) = self.here?;
        let item = |id: &'static str, icon: &str, label: &str, f: Box<dyn Fn(&mut Self, &mut Context<Self>)>| {
            ui::menu_item(id, icon, label).on_click(cx.listener(move |this, _, _, cx| {
                this.here = None;
                f(this, cx);
                cx.notify();
            }))
        };
        let gap = || div().h(px(1.)).my(px(4.)).bg(theme::line());
        let (d, clip) = (&o.hist.now, self.clip.is_some());
        let list = ui::popup().w(px(270.));
        let list = if self.inside(at) {
            let rework = if o.song.is_instrumental() { "この範囲を作り直す" } else { "歌詞を変えて作り直す" };
            list.child(item("here-play", "play", "選んだ範囲を再生", Box::new(Self::play_sel)))
                .child(item("here-rework", "refresh-cw", rework, Box::new(|_, cx| cx.emit(EditorEvent::Rework))))
                .child(gap())
                .child(item("here-cut", "scissors", "切り取る (Ctrl+X)", Box::new(Self::cut)))
                .child(item("here-copy", "copy", "コピー (Ctrl+C)", Box::new(|this, cx| {
                    this.copy(cx);
                })))
                .when(clip, |l| l.child(item("here-paste", "clipboard-paste", "貼り付けて置き換える", Box::new(Self::paste_over))))
                .child(item("here-remove", "trash", "範囲を削って詰める (Delete)", Box::new(Self::delete)))
                .child(item("here-crop", "crop", "選んだ範囲だけ残す", Box::new(Self::crop)))
                .child(item("here-mute", "volume-x", "範囲を無音にする", Box::new(Self::mute)))
                .child(item("here-song", "file-music", "選んだ範囲を新しい曲にする", Box::new(Self::part_song)))
                .child(gap())
                .child(item("here-none", "x", "選択をやめる", Box::new(|this, cx| this.select(None, cx))))
        } else {
            let t = secs(at);
            let pick = |id: &'static str, icon: &str, name: &str, a: f32, b: f32| {
                let r = samples(a)..samples(b).min(d.len());
                item(id, icon, &trf("「{}」を選ぶ", &[name]), Box::new(move |this, cx| this.select(Some(r.clone()), cx)))
            };
            list.child(item("here-from", "play", "ここから再生", Box::new(move |this, cx| this.play_from(at, cx))))
                .child(gap())
                .children(d.sections.iter().find(|s| s.start <= t && t < s.end).map(|s| pick("here-section", "tag", &tr(section_name(&s.name)), s.start, s.end)))
                .children(d.lines.iter().find(|l| l.sung() && l.start <= t && t < l.end).map(|l| pick("here-line", "text-cursor", &l.text, l.start, l.end)))
                .children(self.sel.clone().map(|s| {
                    item("here-more", "unfold-horizontal", "選んだ範囲をここまで広げる", Box::new(move |this, cx| this.select(Some(s.start.min(at)..s.end.max(at)), cx)))
                }))
                .child(item("here-all", "maximize", "全部選ぶ (Ctrl+A)", Box::new(Self::select_all)))
                .child(gap())
                .when(clip, |l| l.child(item("here-insert", "clipboard-paste", "ここに貼り付ける", Box::new(move |this, cx| this.paste_at(at, None, cx)))))
                .child(item("here-split", "split", "ここで 2 曲に分ける", Box::new(move |this, cx| this.split_at(at, cx))))
        };
        Some(self.float(pos, list, cx))
    }

    /// 歌詞の行の右クリック。
    fn on_words(&self, i: usize, cx: &Context<Self>) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.words = Some((e.position, i));
            cx.notify();
        })
    }

    fn render_words(&self, o: &Open, cx: &Context<Self>) -> Option<AnyElement> {
        let (at, i) = self.words?;
        let l = o.hist.now.lines.get(i)?;
        let r = samples(l.start)..samples(l.end).min(o.hist.now.len());
        let item = |id: &'static str, icon: &str, label: &str, f: fn(&mut Self, Range, usize, &mut Window, &mut Context<Self>)| {
            let r = r.clone();
            ui::menu_item(id, icon, label).on_click(cx.listener(move |this, _, window, cx| {
                this.words = None;
                f(this, r.clone(), i, window, cx);
                cx.notify();
            }))
        };
        let apart = self.sel.as_ref().is_some_and(|s| r.start < s.start || r.end > s.end);
        // 歌われていない行には、時刻が無い
        let sung = l.sung() && r.start < r.end;
        let list = ui::popup()
            .w(px(240.))
            .when(sung, |d| {
                d.child(item("words-play", "play", "ここから再生", |this, r, _, _, cx| this.play_from(r.start, cx)))
                    .child(item("words-pick", "scan", "波形で選ぶ", |this, r, _, _, cx| this.point_at(r, cx)))
                    .when(apart, |d| {
                        d.child(item("words-more", "unfold-horizontal", "選んだ範囲をここまで広げる", |this, r, _, _, cx| {
                            let s = this.sel.clone().unwrap_or(r.clone());
                            this.point_at(s.start.min(r.start)..s.end.max(r.end), cx);
                        }))
                    })
                    .child(item("words-rework", "refresh-cw", "歌詞を変えて作り直す", |this, r, i, _, cx| {
                        // 広げておいた範囲の中の行なら、その範囲のまま直す
                        if !this.open.as_ref().and_then(|o| o.hist.now.lines.get(i)).is_some_and(|l| this.picks(l)) {
                            this.point_at(r, cx);
                        }
                        cx.emit(EditorEvent::Rework);
                    }))
            })
            .child(item("words-type", "pencil", "表示の文字だけ直す", |this, _, i, window, cx| this.begin_typing(i, window, cx)));
        Some(self.float(at, list, cx))
    }

    /// 直している範囲に重ねる、回る印と進み具合。
    fn render_working(&self, o: &Open, cx: &Context<Self>) -> Vec<Div> {
        let s = self.studio.read(cx);
        let jobs = s.jobs.iter().map(|j| {
            let text = if !j.running { tr("順番待ち") } else { s.ratio().map_or_else(SharedString::default, |r| format!("{:.0}%", r * 100.).into()) };
            (&j.target, j.started, text)
        });
        jobs.chain(s.preps.iter().map(|p| (&p.target, Some(p.started), tr("準備中…"))))
            .filter_map(|(t, since, text)| {
                let t = t.as_ref().filter(|t| t.fix && t.song == o.song.id)?;
                let (a, b) = t.range.unwrap_or((0., o.hist.now.seconds()));
                Some(
                    self.slot(a, b)?
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(8.))
                        .bg(theme::panel().opacity(0.6))
                        .border_x_2()
                        .border_color(theme::accent())
                        .text_size(px(14.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::accent())
                        .children(since.map(|t| ui::spinner(t).size(px(22.))))
                        .child(text),
                )
            })
            .collect()
    }

    fn render_info(&self, o: &Open, cx: &Context<Self>) -> Div {
        let s = &o.song;
        let r = &s.request;
        let t = if self.mine(cx) { secs(self.studio.read(cx).player.position()) } else { -1. };
        let d = &o.hist.now;
        let fact = |label: &str, v: String| (!v.is_empty()).then(|| div().flex().gap(px(10.)).text_size(px(12.5)).child(div().w(px(76.)).flex_none().text_color(theme::muted()).child(tr(label))).child(div().flex_1().min_w_0().child(v)));
        let timed = d.lines.iter().enumerate().map(|(i, l)| {
            let (a, now) = (samples(l.start), l.sung() && t >= l.start && t < l.end);
            let lit = if self.sel.is_some() { self.picks(l) } else { now };
            div()
                .id(("line", i))
                .flex_none()
                .flex()
                .gap(px(10.))
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover()))
                .when(lit, |d| d.bg(theme::picked()))
                .when(now, |d| d.text_color(theme::accent()).font_weight(FontWeight::BOLD))
                .when(self.words.is_some_and(|w| w.1 == i), |d| d.bg(theme::hover()))
                .when(!l.sung(), |d| d.opacity(0.5))
                // メニューにかぶらないよう、開いている間は出さない
                .when(!l.sung() && self.words.is_none(), |d| d.tooltip(|w, cx| gpui_component::tooltip::Tooltip::new(tr("この行は歌われていないようです。長さを延ばすか、行を減らしてみてください")).build(w, cx)))
                .child(div().w(px(44.)).flex_none().text_size(px(12.)).text_color(theme::muted()).child(if l.sung() { ui::clock1(l.start) } else { "—".into() }))
                .map(|d| match self.typing.as_ref().filter(|t| t.0 == i) {
                    Some((_, _, input, _)) => d.child(ui::input(input).flex_1().min_w_0().capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        if e.keystroke.key == "escape" {
                            this.typing = None;
                            cx.stop_propagation();
                            cx.emit(EditorEvent::Typed);
                            cx.notify();
                        }
                    }))),
                    None => d
                        .child(div().flex_1().min_w_0().text_size(px(13.)).child(l.text.clone()))
                        .on_mouse_down(MouseButton::Right, self.on_words(i, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.seek(a, cx))),
                })
        });
        let lyrics = div().flex_1().min_w_0().h_full().flex().flex_col().gap(px(6.)).child(ui::caption("歌詞")).child(
            div().relative().flex_1().min_h_0().child(if s.is_instrumental() {
                ui::hint(tr("歌なしの曲です")).into_any_element()
            } else if d.lines.is_empty() {
                div()
                    .size_full()
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().text_size(px(13.)).child(r.lyrics.clone()))
                    .child(div().flex().child(ui::button("find-lines", "歌詞の位置を調べる", Kind::Outline).on_click(cx.listener({
                        let id = s.id.clone();
                        move |this, _, _, cx| this.studio.update(cx, |st, cx| st.inspect(&id, cx))
                    }))))
                    .into_any_element()
            } else {
                // 行へ送れるよう、行をじかに並べる
                div().id("lines").size_full().flex().flex_col().overflow_y_scroll().track_scroll(&self.words_at).children(timed).into_any_element()
            })
            .vertical_scrollbar(&self.words_at),
        );
        let score = s.score.as_ref().map(|c| {
            let p = |v: Option<f32>| v.map_or("-".into(), |v| format!("{:.0}", v * 100.));
            trf("{} 点(説明 {} / 歌詞 {} / 構成 {})", &[&p(Some(c.total)), &p(c.caption), &p(c.lyrics), &p(c.metadata)]).to_string()
        });
        let facts = div()
            .w(px(380.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption("この曲について"))
            .child(div().flex_1().min_h_0().child(div().size_full().overflow_y_scrollbar().child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .pr(px(10.))
                    .child(ui::input(&self.note))
                    .children(fact("雰囲気", if s.prompt.is_empty() { r.caption.clone() } else { s.prompt.clone() }))
                    .children(fact("AI への説明", if s.prompt.is_empty() || s.prompt == r.caption { String::new() } else { r.caption.clone() }))
                    .children(fact("除外するもの", r.dit_negative_prompt.clone()))
                    .children(fact("BPM・キー", [if r.bpm > 0 { r.bpm.to_string() } else { String::new() }, r.keyscale.clone(), if r.timesignature.is_empty() { String::new() } else { format!("{}/4", r.timesignature) }].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("・")))
                    .children(fact("seed", if r.seed >= 0 { r.seed.to_string() } else { String::new() }))
                    .children(fact("作った日", s.created.format("%Y/%m/%d %H:%M").to_string()))
                    .children(fact("作り方", tr(&s.origin).to_string()))
                    .children(fact("点数", score.unwrap_or_default()))
                    .children(fact("モデル", r.synth_model.trim_end_matches(".gguf").to_string()))
                    .children(fact("生成時間", if s.took > 0. { trf("{} 秒", &[&format!("{:.1}", s.took)]).to_string() } else { String::new() })),
            )));
        div().flex().gap(px(20.)).h(px(220.)).flex_none().px(px(16.)).py(px(10.)).border_t_1().border_color(theme::line()).child(lyrics).child(facts)
    }

    fn render_header(&self, o: &Open, cx: &Context<Self>) -> Div {
        let id = o.song.id.clone();
        let (a, b) = (id.clone(), id.clone());
        let clean = o.clean();
        let playing = self.mine(cx) && self.studio.read(cx).player.playing();
        let sel = self.sel.as_ref().map(|r| format!("{} 〜 {}({} 秒)", ui::clock1(secs(r.start)), ui::clock1(secs(r.end)), format_args!("{:.1}", secs(r.len()))));
        let original = self.studio.read(cx).library().has_original(&id);
        // 狭いときは、ほかでも分かるものから省く
        let width = f32::from(self.wave.get().size.width);
        let (roomy, tight) = (width == 0. || width >= 1000., width > 0. && width < 760.);
        let back = self.studio.read(cx).settings.play_back;
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(52.))
            .px(px(12.))
            .flex_none()
            .child(ui::icon_button("back", "arrow-left", "一覧へ戻る (Esc)").on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Leave))))
            .child(
                ui::DragSong { id: id.clone(), title: o.song.title.clone().into() }
                    .on(ui::full("song-title", o.song.title.clone()).cursor_grab())
                    .text_size(px(17.))
                    .font_weight(FontWeight::BOLD),
            )
            .when(!tight, |d| d.child(ui::hint(ui::clock1(o.hist.now.seconds()))))
            .when_some(sel.filter(|_| !tight), |d, s| {
                let clear = ui::tinted_button("unselect", "x", theme::accent(), "選択をやめる").size(px(22.)).on_click(cx.listener(|this, _, _, cx| this.select(None, cx)));
                d.child(div().flex().flex_none().items_center().gap(px(2.)).pl(px(8.)).pr(px(2.)).rounded(px(4.)).bg(theme::picked()).text_size(px(12.5)).text_color(theme::accent()).child(s).child(clear))
            })
            .when(self.busy, |d| d.child(ui::hint(tr("計算中…"))))
            .child(div().flex_1())
            .child(ui::icon_button("ref", "music", "参考にする音に加える").on_click(cx.listener(move |_, _, _, cx| cx.emit(EditorEvent::Reference(a.clone())))))
            .child(ui::icon_button("restore", "sliders-horizontal", "設定を「曲づくり」の欄にコピー").on_click(cx.listener(move |_, _, _, cx| cx.emit(EditorEvent::Restore(b.clone())))))
            .when(original, |d| d.child(ui::button("original", "作ったときに戻す", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| this.restore_original(cx)))))
            .child(ui::button("export", "書き出す", Kind::Outline).on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                this.menu = Some(e.position());
                cx.notify();
            })))
            .child(ui::plain_button(ui::button("save", if clean { "保存済み" } else { "保存" }, if clean { Kind::Outline } else { Kind::Primary }), !clean).on_click(cx.listener(|this, _, _, cx| this.save(cx))))
            .child(ui::check("play-back", "止めたら開始位置へ", roomy, back, cx.listener(|this, on: &bool, _, cx| {
                this.studio.update(cx, |s, cx| {
                    s.settings.play_back = *on;
                    s.save_settings();
                    s.player.set_back(*on);
                    cx.notify();
                });
            })))
            .child(ui::icon_button("rewind", "chevron-first", "先頭に戻る (Home)").on_click(cx.listener(|this, _, _, cx| {
                this.hold(cx);
                this.seek_edge(false, cx);
            })))
            .child(
                ui::enabled(ui::icon_button("play-sel", "square-play", "選んだ範囲を再生 (Shift+Space)"), self.sel.is_some()).on_click(cx.listener(|this, _, _, cx| this.play_sel(cx))),
            )
            .child(ui::play_button("play-top", 36., playing).on_click(cx.listener(|this, _, _, cx| this.play(cx))))
    }

    /// 今の状態(選んでいればその範囲)をファイルに書き出す。
    fn export_now(&mut self, f: export::Format, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(o) = &self.open else { return };
        let d = match &self.sel {
            Some(r) => o.hist.now.copy(r),
            None => o.hist.now.clone(),
        };
        let mut song = o.song.clone();
        song.request = o.request();
        song.lines = d.lines.clone();
        song.sections = d.sections.clone();
        let name = format!("{}.{}", export::safe_name(&song.title), f.ext());
        let rx = cx.prompt_for_new_path(&kanadeic_core::settings::home().join("Music"), Some(&name));
        let s = &self.studio.read(cx).settings;
        let (engine, rate, json) = (s.find_engine(), s.export_rate(), s.export_json);
        let studio = self.studio.clone();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let r = cx
                .background_executor()
                .spawn(async move { export::export(&song, &d.render(), &path, &export::Options { format: f, rate, lrc: !song.lines.is_empty(), json }, engine.as_deref()).map(|_| path) })
                .await;
            studio.update(cx, |s, cx| {
                match r {
                    Ok(p) => s.say(trf("書き出しました: {}", &[&p.display().to_string()])),
                    Err(e) => s.say_error(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// 区間の名前を画面の言葉にする。知らないものはそのまま。
fn section_name(name: &str) -> &str {
    match align::kind(name) {
        "intro" => "イントロ",
        "verse" => "メロ",
        "pre" => "サビ前",
        "chorus" => "サビ",
        "bridge" => "ブリッジ",
        "inst" => "間奏",
        "outro" => "アウトロ",
        _ => name,
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.note_sync) {
            let t = self.open.as_ref().map(|o| o.song.note.clone()).unwrap_or_default();
            self.note.update(cx, |n, cx| n.set_value(t, window, cx));
        }
        let base = div().size_full().flex().flex_col().bg(theme::panel());
        let Some(o) = &self.open else {
            let base = base.items_center().justify_center().gap(px(12.));
            return match &self.loading {
                Some((_, t)) => base.child(ui::hint(trf("「{}」を読み込んでいます…", &[t]))),
                None => base.child(ui::hint(tr("曲が開かれていません"))).child(div().flex().child(ui::button("to-list", "一覧から選ぶ", Kind::Outline).on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Leave))))),
            };
        };
        let menu = self.menu.map(|at| {
            ui::menu_at(
                at,
                ui::popup()
                    .w(px(220.))
                    .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        this.menu = None;
                        cx.notify();
                    }))
                    .child(ui::hint(tr(if self.sel.is_some() { "選んだ範囲" } else { "曲全体" })).p(px(6.)))
                    .children(export::FORMATS.iter().enumerate().map(|(i, (name, f))| {
                        let f = *f;
                        ui::menu_item(("export-as", i), "file-music", name).on_click(cx.listener(move |this, _, _, cx| this.export_now(f, cx)))
                    })),
            )
        });
        base.on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.mouse_move(e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_up(e, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, e: &MouseUpEvent, _, cx| this.mouse_up(e, cx)))
            .child(self.render_header(o, cx))
            .child(job_cards(&self.studio, Some(&o.song.id), cx))
            .child(self.render_tools(o, cx))
            .children(self.tool.map(|t| self.render_tool(t, cx)))
            .child(self.render_wave(o, cx))
            .child(self.render_overview(o, cx))
            .child(self.render_ai(o, cx))
            .child(self.render_info(o, cx))
            .children(menu)
            .children(self.render_spot(o, cx))
            .children(self.render_words(o, cx))
            .children(self.render_here(o, cx))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn 重なるバーは段を分ける() {
        let rows = |v: &[(f32, f32)]| super::lanes(v);
        assert_eq!(rows(&[(1.0, 3.0), (3.0, 5.0), (6.0, 7.0)]), [0, 0, 0]);
        assert_eq!(rows(&[(1.0, 5.0), (2.0, 4.0), (3.0, 6.0), (4.0, 7.0), (5.0, 8.0)]), [0, 1, 2, 1, 0]);
    }
}
