//! 左の欄。何を作るかを選び、説明・歌詞・品質などを決めて「作る」。
//! 「曲づくり」と「編集」で 1 つずつ持ち、入力も別々に覚える。

use crate::lang::{tr, trf};
use crate::studio::{Assist, Event, Side, Sound, Studio, Target, Work};
use crate::ui::{self, Changed, Kind, Num, NumSpec, Pick, spec};
use crate::{ime, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement,
};
use kanadeic_core::edit::Doc;
use kanadeic_core::form::{self, Effort, Form, SourceSong, Task, Voice};
use kanadeic_core::generate::Input as Audio;
use kanadeic_core::library::{Library, Song};
use kanadeic_core::models::Kind as ModelKind;
use kanadeic_core::pcm::Pcm;
use kanadeic_core::request::{Request, TRACKS};
use kanadeic_core::writer;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

/// 編集画面で開いている曲の今の状態。
#[derive(Clone)]
pub struct Live {
    pub id: String,
    pub doc: Doc,
    pub request: Request,
    /// 保存済みの音から変わっていないか
    pub clean: bool,
    pub range: Option<(f32, f32)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    Source,
    Reference,
}

/// 1 つの作業の書きかけ。
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Desk {
    form: Form,
    source: Option<String>,
    refs: Vec<String>,
    /// 範囲から自動で入れた歌詞(手を入れたかの見分け)
    filled: String,
}

/// 覚えておく書きかけの数。
const DESKS: usize = 24;

/// Form のほかに、次に開いたときまで覚えておくもの。
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    source: Option<String>,
    refs: Vec<String>,
    filled: String,
    /// 「編集」で直している曲
    song: String,
    /// ほかの作業の書きかけ。「編集」では曲ごとにも分ける(古い順)
    desks: Vec<(String, Desk)>,
    /// 以前の版の書きかけ (説明, 歌詞)
    #[serde(skip_serializing)]
    drafts: HashMap<String, (String, String)>,
    open: HashMap<String, bool>,
    tag_group: usize,
}

pub struct Maker {
    studio: Entity<Studio>,
    side: Side,
    pub f: Form,
    nums: HashMap<&'static str, Entity<Num>>,
    inputs: HashMap<&'static str, Entity<InputState>>,
    areas: HashMap<&'static str, Entity<TextareaState>>,
    picks: HashMap<&'static str, Entity<Pick>>,
    k: Kept,
    live: Option<Live>,
    /// 終わるたびに同じ設定で作り続ける
    endless: bool,
    preparing: bool,
    /// 欄をまるごと入れ替える前の入力
    before: Option<Desk>,
    scroll: ScrollHandle,
    /// 歌詞の欄がある所
    words: Rc<Cell<Bounds<Pixels>>>,
    /// 次に描いたら、歌詞の欄に入る
    write: bool,
    resync: bool,
    listed: (usize, usize),
    _subs: Vec<Subscription>,
}

fn num_ref<'a>(f: &'a mut Form, key: &str) -> &'a mut f32 {
    let a = &mut f.adv;
    match key {
        "duration" => &mut f.duration,
        "bpm" => &mut f.bpm,
        "count" => &mut f.count,
        "cover" => &mut f.cover_strength,
        "cover_keep" => &mut f.cover_keep,
        "remix" => &mut f.remix_change,
        "remix_follow" => &mut f.remix_follow,
        "repaint" => &mut f.repaint_strength,
        "extend" => &mut f.extend_len,
        "overlap" => &mut f.extend_overlap,
        "restyle" => &mut f.restyle_change,
        "restyle_from" => &mut f.restyle_from,
        "restyle_avg" => &mut f.restyle_avg,
        "adapter" => &mut f.adapter_scale,
        "steps" => &mut a.steps,
        "guidance" => &mut a.guidance,
        "shift" => &mut a.shift,
        "cfg_start" => &mut a.cfg_start,
        "cfg_end" => &mut a.cfg_end,
        "norm" => &mut a.norm_threshold,
        "ema" => &mut a.ema,
        "dcw_low" => &mut a.dcw_low,
        "dcw_high" => &mut a.dcw_high,
        "lat_shift" => &mut a.latent_shift,
        "lat_scale" => &mut a.latent_rescale,
        "retake" => &mut a.retake_variance,
        "lm_chunk" => &mut a.lm_chunk,
        "codes_strength" => &mut a.codes_strength,
        "temp" => &mut a.lm_temperature,
        "lm_cfg" => &mut a.lm_cfg,
        "top_p" => &mut a.lm_top_p,
        "top_k" => &mut a.lm_top_k,
        "norm_db" => &mut a.normalize_db,
        "fade_in" => &mut a.fade_in,
        "fade_out" => &mut a.fade_out,
        _ => unreachable!("知らない数値項目: {key}"),
    }
}

fn text_ref<'a>(f: &'a mut Form, key: &str) -> &'a mut String {
    match key {
        "title" => &mut f.title,
        "caption" => &mut f.caption,
        "lyrics" => &mut f.lyrics,
        "negative" => &mut f.negative,
        "seeds" => &mut f.seeds,
        "language" => &mut f.language,
        "key" => &mut f.key,
        "time" => &mut f.time,
        "adapter" => &mut f.adapter,
        "repaint_mode" => &mut f.repaint_mode,
        "model" => &mut f.adv.model,
        "lm" => &mut f.adv.lm,
        "solver" => &mut f.adv.solver,
        "timesteps" => &mut f.adv.timesteps,
        "dcw" => &mut f.adv.dcw,
        "wavelet" => &mut f.adv.wavelet,
        "retake_seed" => &mut f.adv.retake_seed,
        "lm_seed" => &mut f.adv.lm_seed,
        "codes" => &mut f.adv.codes,
        "source_caption" => &mut f.source_caption,
        "source_lyrics" => &mut f.source_lyrics,
        _ => unreachable!("知らない文字項目: {key}"),
    }
}

const NUMS: &[(&str, NumSpec)] = &[
    ("duration", spec("秒数", (10., 600.), 5.).unit("秒")),
    ("bpm", spec("テンポ(BPM)", (0., 240.), 1.).zero("自動")),
    ("count", spec("作る曲数", (1., 16.), 1.)),
    ("cover", spec("元の流れの強さ", (0., 1.), 0.05)),
    ("cover_keep", spec("元の音を残す量", (0., 1.), 0.05)),
    ("remix", spec("変える強さ", (0., 1.), 0.05)),
    ("remix_follow", spec("元の流れの強さ", (0., 1.), 0.05)),
    ("repaint", spec("作り替えの強さ", (0., 1.), 0.05)),
    ("extend", spec("足す長さ", (5., 240.), 5.).unit("秒")),
    ("overlap", spec("つなぎ目の重なり", (0., 10.), 0.5).unit("秒")),
    ("restyle", spec("変える強さ", (0.05, 1.), 0.05)),
    ("restyle_from", spec("変え始める位置", (0., 0.95), 0.05)),
    ("restyle_avg", spec("平均する回数", (1., 8.), 1.)),
    ("adapter", spec("LoRA の強さ", (0., 2.), 0.05)),
    ("steps", spec("ステップ数", (0., 200.), 1.).zero("自動")),
    ("guidance", spec("ガイダンス", (0., 15.), 0.1).zero("自動")),
    ("shift", spec("シフト", (0., 5.), 0.1).zero("自動")),
    ("cfg_start", spec("CFG の始まり", (0., 1.), 0.05)),
    ("cfg_end", spec("CFG の終わり", (0., 1.), 0.05)),
    ("norm", spec("速度の上限", (0., 5.), 0.1).zero("切")),
    ("ema", spec("速度の平滑化", (0., 0.5), 0.01).zero("切")),
    ("dcw_low", spec("DCW 低域", (0., 0.1), 0.005)),
    ("dcw_high", spec("DCW 高域", (0., 0.1), 0.005)),
    ("lat_shift", spec("潜在シフト", (-0.2, 0.2), 0.01)),
    ("lat_scale", spec("潜在スケール", (0.5, 1.5), 0.01)),
    ("retake", spec("別テイクの差", (0., 1.), 0.05).zero("切")),
    ("lm_chunk", spec("LM のバッチ数", (1., 8.), 1.)),
    ("codes_strength", spec("設計図の強さ", (0., 1.), 0.05)),
    ("temp", spec("温度", (0., 2.), 0.05)),
    ("lm_cfg", spec("LM の CFG", (1., 3.), 0.1)),
    ("top_p", spec("Top-P", (0., 1.), 0.05)),
    ("top_k", spec("Top-K", (0., 100.), 1.).zero("切")),
    ("norm_db", spec("最大音量", (-10., 0.), 0.5).unit("dB")),
    ("fade_in", spec("フェードイン", (0., 20.), 0.5).unit("秒")),
    ("fade_out", spec("フェードアウト", (0., 20.), 0.5).unit("秒")),
];

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter().map(|(a, b)| (a.to_string(), tr(b).to_string())).collect()
}

/// 覚えておくときの名前。
fn kept_key(side: Side) -> &'static str {
    match side {
        Side::Make => "maker",
        Side::Fix => "fixer",
    }
}

fn group_of(t: Task) -> usize {
    match t {
        Task::New => 0,
        Task::Cover | Task::Remix | Task::Extend => 1,
        _ => 2,
    }
}

const GROUPS: [&[Task]; 3] = [
    &[Task::New],
    &[Task::Cover, Task::Remix, Task::Extend],
    &[Task::Complete, Task::Extract],
];

/// 「編集」でできる作業。
const FIXES: &[Task] = &[Task::Repaint, Task::Restyle, Task::AddPart];

impl Maker {
    pub fn new(studio: Entity<Studio>, side: Side, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f: Form = match side {
            Side::Make => serde_json::from_value(studio.read(cx).settings.form.clone()).unwrap_or_default(),
            Side::Fix if studio.read(cx).settings.view.contains_key("fix-form") => studio.read(cx).kept("fix-form"),
            Side::Fix => Form { task: FIXES[0], count: 1.0, ..Default::default() },
        };
        // 範囲は、編集画面が開き直したときに入る
        f.range = None;
        let mut k: Kept = studio.read(cx).kept(kept_key(side));
        // 以前の版の書きかけを引き継ぐ
        for (label, (caption, lyrics)) in std::mem::take(&mut k.drafts) {
            if let Some(t) = Task::ALL.into_iter().find(|t| t.label() == label && *t != f.task && Side::of(*t) == side) {
                k.desks.push((label, Desk { form: Form { caption, lyrics, ..f.blank(t, false) }, source: k.source.clone(), refs: k.refs.clone(), filled: String::new() }));
            }
        }
        if Side::of(f.task) != side {
            f = k.desks.iter().position(|d| d.0 == Task::New.label()).map_or_else(|| f.blank(Task::New, true), |i| k.desks.remove(i).1.form);
        }
        {
            // 消した曲は外す
            let s = studio.read(cx);
            k.source = k.source.filter(|id| s.song(id).is_some());
            k.refs.retain(|id| s.song(id).is_some());
            k.tag_group = k.tag_group.min(form::TAGS.len() - 1);
            f.language = form::known(&f.language);
        }
        let mut subs = vec![];
        let mut nums = HashMap::new();
        for (key, s) in NUMS {
            let v = *num_ref(&mut f, key);
            let n = cx.new(|cx| Num::new(*s, v, window, cx));
            subs.push(cx.subscribe(&n, move |this: &mut Self, _, e: &Changed<f32>, cx| {
                *num_ref(&mut this.f, key) = e.0;
                this.touched(cx);
            }));
            nums.insert(*key, n);
        }
        let mut inputs = HashMap::new();
        for (key, hold) in [
            ("title", "自動"),
            ("negative", "例: 雑音、叫び声、エレキギター"),
            ("seeds", "例: 12, 34"),
            ("timesteps", "例: 0.97,0.76,0.5,0.28,0"),
            ("retake_seed", "自動"),
            ("lm_seed", "曲の seed と同じ"),
            ("codes", "自動"),
        ] {
            let v = text_ref(&mut f, key).clone();
            let i = cx.new(|cx| InputState::new(window, cx).default_value(v).placeholder(tr(hold)));
            subs.push(cx.subscribe(&i, move |this: &mut Self, i, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    *text_ref(&mut this.f, key) = i.read(cx).value().to_string();
                    this.touched(cx);
                }
            }));
            inputs.insert(key, i);
        }
        let mut areas = HashMap::new();
        for (key, rows, hold) in [
            ("caption", (3, 8), "例: 夏の夜、軽快なギターのポップス"),
            ("lyrics", (6, 18), "[Verse]\n…\n\n[Chorus]\n…"),
            ("source_caption", (2, 6), "元の曲のまま"),
            ("source_lyrics", (2, 10), "元の曲のまま"),
        ] {
            let v = text_ref(&mut f, key).clone();
            let a = cx.new(|cx| {
                let mut a = TextareaState::new(window, cx).auto_grow(rows.0, rows.1).placeholder(tr(hold));
                a.set_value(v, window, cx);
                a
            });
            subs.push(cx.subscribe(&a, move |this: &mut Self, a, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    *text_ref(&mut this.f, key) = a.read(cx).value().to_string();
                    this.touched(cx);
                }
            }));
            areas.insert(key, a);
        }
        let keys: Vec<(String, String)> = std::iter::once((String::new(), tr("自動").to_string())).chain(form::keys().into_iter().map(|k| (k.clone(), k))).collect();
        let mut picks = HashMap::new();
        for (key, items, search) in [
            ("language", pairs(form::LANGUAGES), true),
            ("key", keys, true),
            ("time", pairs(form::TIMES), false),
            ("adapter", vec![], false),
            ("repaint_mode", pairs(&[("balanced", "ほどよく"), ("conservative", "元を残す"), ("aggressive", "思い切って")]), false),
            ("model", vec![], false),
            ("lm", vec![], false),
            ("solver", pairs(&[("euler", "Euler(標準)"), ("heun", "Heun(ていねい・2 倍かかる)"), ("sde", "SDE"), ("dpm3m", "DPM++ 3M"), ("stork4", "STORK 4")]), false),
            ("dcw", pairs(&[("auto", "自動"), ("off", "切"), ("low", "低域"), ("high", "高域"), ("double", "両方"), ("pix", "全体")]), false),
            ("wavelet", pairs(&[("haar", "haar"), ("db2", "db2"), ("db4", "db4"), ("sym4", "sym4"), ("sym8", "sym8"), ("coif2", "coif2")]), false),
        ] {
            let v = text_ref(&mut f, key).clone();
            let p = cx.new(|cx| Pick::new(items, &v, search, window, cx));
            subs.push(cx.subscribe(&p, move |this: &mut Self, _, e: &Changed<String>, cx| {
                *text_ref(&mut this.f, key) = e.0.clone();
                this.touched(cx);
            }));
            picks.insert(key, p);
        }
        for (key, slot) in [("source", Slot::Source), ("reference", Slot::Reference)] {
            let p = cx.new(|cx| Pick::new(vec![], "", true, window, cx));
            subs.push(cx.subscribe(&p, move |this: &mut Self, _, e: &Changed<String>, cx| this.choose(slot, e.0.clone(), cx)));
            picks.insert(key, p);
        }
        subs.push(cx.observe(&studio, |this: &mut Self, s, cx| {
            let s = s.read(cx);
            let sign = (s.songs.len(), s.local.len());
            if sign != this.listed {
                this.resync = true;
            }
            cx.notify();
        }));
        subs.push(cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| match e {
            Event::Drafted(side, kind, r) if *side == this.side => this.drafted(*kind, r, cx),
            Event::Coded(side, c) if *side == this.side => {
                this.f.adv.codes = c.clone();
                this.resync = true;
                this.touched(cx);
            }
            Event::Finished(ok) if this.endless => {
                if *ok && this.studio.read(cx).jobs.is_empty() {
                    this.make(cx);
                } else if !ok {
                    this.endless = false;
                }
            }
            Event::Settings => {
                this.resync = true;
                cx.notify();
            }
            _ => {}
        }));
        Self {
            studio,
            side,
            f,
            nums,
            inputs,
            areas,
            picks,
            k,
            live: None,
            endless: false,
            preparing: false,
            before: None,
            scroll: ScrollHandle::new(),
            words: Default::default(),
            write: false,
            resync: true,
            listed: (0, 0),
            _subs: subs,
        }
    }

    /// 入力が変わった。少し後に保存される。
    fn touched(&mut self, cx: &mut Context<Self>) {
        let v = serde_json::to_value(&self.f).unwrap_or_default();
        self.studio.update(cx, |s, _| {
            if self.side == Side::Fix {
                s.keep("fix-form", v);
            } else if s.settings.form != v {
                s.settings.form = v;
                s.save_settings();
            }
            s.keep(kept_key(self.side), &self.k);
        });
        cx.notify();
    }

    /// 入力欄すべてを f の値に合わせる。
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (songs, dits, lms, adapters, sign) = {
            let s = self.studio.read(cx);
            let songs: Vec<(String, String)> = s.songs.iter().map(|s| (s.id.clone(), format!("{} ({})", s.title, ui::clock(s.duration)))).collect();
            let of = |k: ModelKind| -> Vec<(String, String)> {
                std::iter::once((String::new(), tr("自動").to_string()))
                    .chain(s.local.iter().filter(|m| m.kind == k).map(|m| (m.name.clone(), m.name.trim_end_matches(".gguf").to_string())))
                    .collect()
            };
            let ad: Vec<(String, String)> = std::iter::once((String::new(), tr("使わない").to_string()))
                .chain(kanadeic_core::train::adapters(&s.settings.adapters_dir).into_iter().map(|a| (a.clone(), a)))
                .collect();
            (songs, of(ModelKind::Dit), of(ModelKind::Lm), ad, (s.songs.len(), s.local.len()))
        };
        self.listed = sign;
        for (k, v) in [("source", songs.clone()), ("reference", songs), ("model", dits), ("lm", lms), ("adapter", adapters)] {
            self.picks[k].update(cx, |p, cx| p.set_items(v, window, cx));
        }
        for (k, n) in &self.nums {
            let v = *num_ref(&mut self.f, k);
            n.update(cx, |n, cx| n.set(v, window, cx));
        }
        for (k, i) in &self.inputs {
            let v = text_ref(&mut self.f, k).clone();
            i.update(cx, |i, cx| {
                if i.value() != v {
                    i.set_value(v, window, cx)
                }
            });
        }
        for (k, a) in &self.areas {
            let v = text_ref(&mut self.f, k).clone();
            a.update(cx, |a, cx| {
                if a.value() != v {
                    a.set_value(v, window, cx)
                }
            });
        }
        let source = self.k.source.clone().unwrap_or_default();
        for (k, p) in &self.picks {
            let v = match *k {
                "source" => source.clone(),
                "reference" => String::new(),
                k => text_ref(&mut self.f, k).clone(),
            };
            p.update(cx, |p, cx| p.set(&v, window, cx));
        }
    }

    fn choose(&mut self, slot: Slot, id: String, cx: &mut Context<Self>) {
        match slot {
            Slot::Source => self.set_source(Some(id), cx),
            Slot::Reference => self.add_reference(id, cx),
        }
    }

    pub fn set_source(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.k.source = id;
        self.f.range = self.live_range();
        self.fill_lyrics();
        self.resync = true;
        self.touched(cx);
    }

    pub fn add_reference(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.k.refs.contains(&id) {
            self.k.refs.push(id);
        }
        self.resync = true;
        self.touched(cx);
    }

    /// 編集画面の曲と選択範囲が変わった。
    pub fn set_live(&mut self, live: Option<Live>, cx: &mut Context<Self>) {
        self.live = live;
        let mut turned = false;
        if let Some(l) = self.live.as_ref().filter(|_| self.side == Side::Fix) {
            // 「編集」の相手は、いつも開いている曲
            let id = l.id.clone();
            if id != self.k.song {
                self.turn(self.f.task, Some(id.clone()), cx);
                turned = true;
            }
            self.k.source = Some(id);
        }
        // 元の曲がまだ空なら、開いた曲を入れておく
        if self.k.source.is_none() && self.f.task.needs_source() && self.live.is_some() {
            self.k.source = self.live.as_ref().map(|l| l.id.clone());
            self.resync = true;
        }
        let range = self.live_range();
        // 手を入れていない歌詞は、曲の側で文字が直されたら合わせる
        let same = !self.k.filled.is_empty() && self.f.lyrics == self.k.filled;
        if range != self.f.range || turned || same {
            self.f.range = range;
            self.fill_lyrics();
        }
        self.touched(cx);
    }

    fn live_range(&self) -> Option<(f32, f32)> {
        self.live.as_ref().filter(|l| Some(&l.id) == self.k.source.as_ref()).and_then(|l| l.range)
    }

    /// 「一部を作り直す」で、選んだ範囲の今の歌詞を欄に入れる。手を入れた歌詞は上書きしない。
    fn fill_lyrics(&mut self) {
        if self.f.task != Task::Repaint || !(self.f.lyrics.is_empty() || self.f.lyrics == self.k.filled) {
            return;
        }
        let Some(l) = self.live.as_ref().filter(|l| Some(&l.id) == self.k.source.as_ref()) else { return };
        let t = match self.f.range {
            Some(r) if !l.doc.lines.is_empty() => form::lyrics_in(&l.doc.lines, r),
            Some(_) => l.request.lyrics.clone(),
            None => String::new(),
        };
        self.k.filled = t.clone();
        self.f.lyrics = t;
        self.resync = true;
    }

    fn desk(&self) -> Desk {
        Desk { form: Form { range: None, ..self.f.clone() }, source: self.k.source.clone(), refs: self.k.refs.clone(), filled: self.k.filled.clone() }
    }

    /// 書きかけをしまう引き出しの名前。
    fn drawer(&self) -> String {
        match self.side {
            Side::Make => self.f.task.label().into(),
            Side::Fix => format!("{}/{}", self.f.task.label(), self.k.song),
        }
    }

    /// 今の入力をしまい、別の作業(song があれば別の曲)の書きかけを出す。初めてなら好みだけを引き継ぐ。
    fn turn(&mut self, t: Task, song: Option<String>, cx: &mut Context<Self>) {
        let (name, desk, other) = (self.drawer(), self.desk(), song.is_some());
        self.before = None;
        self.k.desks.retain(|d| d.0 != name);
        // 「編集」では、何も書いていない曲の分は取っておかない
        let mut plain = desk.form.clone();
        if plain.lyrics == desk.filled {
            plain.lyrics.clear();
        }
        if self.side == Side::Make || (!self.k.song.is_empty() && (plain != plain.blank(plain.task, true) || !desk.refs.is_empty())) {
            self.k.desks.push((name, desk));
            let n = self.k.desks.len();
            self.k.desks.drain(..n.saturating_sub(DESKS));
        }
        if let Some(id) = song {
            self.k.song = id;
        }
        self.f.task = t;
        let name = self.drawer();
        match self.k.desks.iter().position(|d| d.0 == name) {
            Some(i) => self.put(self.k.desks[i].1.clone(), cx),
            None => {
                self.f = self.f.blank(t, other);
                self.k.filled.clear();
                if other {
                    self.k.refs.clear();
                }
            }
        }
        self.resync = true;
    }

    /// しまっておいた入力を欄に出す。消した曲は外す。
    fn put(&mut self, d: Desk, cx: &App) {
        let s = self.studio.read(cx);
        self.f = Form { task: self.f.task, ..d.form };
        self.k.filled = d.filled;
        self.k.refs = d.refs.into_iter().filter(|id| s.song(id).is_some()).collect();
        if self.side == Side::Make {
            self.k.source = d.source.filter(|id| s.song(id).is_some());
        }
    }

    /// 入れ替える前の入力に戻す。もう一度呼べば、また入れ替わる。
    fn put_back(&mut self, cx: &mut Context<Self>) {
        if let Some(d) = self.before.take() {
            self.before = Some(self.desk());
            self.put(d, cx);
            self.f.range = self.live_range();
            self.resync = true;
            self.touched(cx);
        }
    }

    pub fn set_task(&mut self, t: Task, cx: &mut Context<Self>) {
        if t == self.f.task {
            return;
        }
        self.turn(t, None, cx);
        if t.needs_source() && self.k.source.is_none() {
            self.k.source = self.live.as_ref().map(|l| l.id.clone());
        }
        if t == Task::Complete && self.f.tracks.len() < 2 {
            self.f.tracks = ["drums", "bass", "guitar", "keyboard"].map(String::from).to_vec();
        } else if matches!(t, Task::AddPart | Task::Extract) {
            self.f.tracks.truncate(1);
        }
        self.f.range = self.live_range();
        self.fill_lyrics();
        self.resync = true;
        self.touched(cx);
    }

    /// 選んだ範囲の歌詞を欄に入れ、すぐ書き換えられるようにする。
    pub fn rework(&mut self, cx: &mut Context<Self>) {
        self.set_task(Task::Repaint, cx);
        if !self.f.lyrics.is_empty() && self.f.lyrics != self.k.filled {
            self.before = Some(self.desk());
            self.f.lyrics.clear();
        }
        self.fill_lyrics();
        self.write = true;
        self.touched(cx);
    }

    /// 歌詞の欄に入り、隠れていれば見える所まで動かす。
    fn enter_lyrics(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.areas["lyrics"].update(cx, |a, cx| a.focus(window, cx));
        let (scroll, words) = (self.scroll.clone(), self.words.clone());
        window.on_next_frame(move |window, _| {
            let (all, w) = (scroll.bounds(), words.get());
            if w.top() < all.top() || w.bottom() > all.bottom() {
                let at = scroll.offset();
                scroll.set_offset(point(at.x, (at.y + all.top() - w.top() + px(14.)).min(px(0.))));
                window.refresh();
            }
        });
    }

    /// 曲を指定して、この作業を始められる状態にする。
    pub fn begin(&mut self, t: Task, song: &str, cx: &mut Context<Self>) {
        self.set_task(t, cx);
        if self.k.source.as_deref().is_some_and(|s| s != song) {
            self.before = Some(self.desk());
        }
        self.set_source(Some(song.into()), cx);
    }

    /// 曲の作り方をそのまま欄に戻す。
    pub fn restore(&mut self, song: &Song, cx: &mut Context<Self>) {
        if self.side == Side::Make {
            self.set_task(Task::New, cx);
        }
        self.before = Some(self.desk());
        self.f.restore(&song.request);
        if !song.prompt.is_empty() {
            self.f.caption = song.prompt.clone();
        }
        self.f.title = song.title.clone();
        self.resync = true;
        self.touched(cx);
    }

    fn drafted(&mut self, kind: Assist, r: &Request, cx: &mut Context<Self>) {
        let words = r.lyrics.trim() != kanadeic_core::request::INSTRUMENTAL;
        if kind != Assist::Lyrics && !r.caption.is_empty() {
            self.f.caption = r.caption.clone();
        }
        if kind != Assist::Caption && words {
            self.f.lyrics = r.lyrics.clone();
            self.f.auto_lyrics = false;
        }
        if kind == Assist::Read {
            self.f.voice = if words { Voice::Any } else { Voice::None };
            self.f.language = form::known(&r.vocal_language);
        }
        if matches!(kind, Assist::Draft | Assist::Read) {
            self.f.bpm = r.bpm as f32;
            self.f.key = r.keyscale.clone();
            self.f.time = r.timesignature.clone();
            if r.duration > 0.0 && !self.f.auto_length {
                self.f.duration = r.duration;
            }
        }
        self.resync = true;
        self.touched(cx);
    }

    fn assist(&mut self, kind: Assist, cx: &mut Context<Self>) {
        let side = self.side;
        let models = self.studio.read(cx).models();
        let writer = models.pick(kanadeic_core::gpu::Role::Text).ok();
        let r = self.f.assist(&models, if kind == Assist::Draft { "inspire" } else { "format" });
        self.studio.update(cx, |s, cx| match r {
            Ok(req) => {
                let t = match kind {
                    Assist::Draft => "曲の下書き",
                    Assist::Caption => "説明を整える",
                    Assist::Lyrics => "歌詞を整える",
                    Assist::Read => "音声コードを読み取る",
                };
                s.submit(tr(t), Work::Assist { side, kind, req: Box::new(req), writer }, cx)
            }
            Err(e) => s.say_error(tr(&format!("{e:#}"))),
        });
    }

    /// 音を音声コードに変えて欄に入れる。None なら開いている曲、あればそのファイル。
    fn encode(&mut self, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let (live, side) = (self.live.clone(), self.side);
        self.studio.update(cx, |s, cx| {
            let from = match (file, live) {
                (Some(p), _) => Sound::File(p),
                (None, Some(l)) => Sound::Doc(l.doc),
                (None, None) => return s.say_error(tr("先に曲を開いてください")),
            };
            match s.models().reader() {
                Ok(r) => s.submit(tr("音声コードに変換"), Work::Encode { side, from, models: Box::new(r) }, cx),
                Err(e) => s.say_error(tr(&format!("{e:#}"))),
            }
        });
    }

    fn encode_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some(tr("音を選ぶ")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| this.encode(p.into_iter().next(), cx)).ok();
            }
        })
        .detach();
    }

    /// 音声コードだけから、説明・歌詞・テンポなどを読み取る。
    fn read_codes(&mut self, cx: &mut Context<Self>) {
        let (codes, side) = (self.f.adv.codes.trim().to_string(), self.side);
        self.studio.update(cx, |s, cx| {
            if codes.is_empty() {
                return s.say_error(tr("先に音声コードを入れてください"));
            }
            match s.models().reader() {
                Ok(r) => {
                    let req = Request { audio_codes: codes, ..r };
                    s.submit(tr("音声コードを読み取る"), Work::Assist { side, kind: Assist::Read, req: Box::new(req), writer: None }, cx)
                }
                Err(e) => s.say_error(tr(&format!("{e:#}"))),
            }
        });
    }

    /// 元の曲に付いている説明と歌詞を、書き換えられるように欄へ写す。
    fn copy_source(&mut self, cx: &mut Context<Self>) {
        let live = self.live.as_ref().filter(|l| Some(&l.id) == self.k.source.as_ref()).map(|l| l.request.clone());
        let r = live.or_else(|| self.k.source.as_ref().and_then(|id| self.studio.read(cx).song(id)).map(|s| s.request.clone()));
        if let Some(r) = r {
            (self.f.source_caption, self.f.source_lyrics) = (r.caption, r.lyrics);
            self.resync = true;
            self.touched(cx);
        }
    }

    fn pick_files(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: slot == Slot::Reference, prompt: Some(tr("音を選ぶ")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                this.update(cx, |this, cx| this.take_files(slot, paths, cx)).ok();
            }
        })
        .detach();
    }

    /// 外の音は、いったん一覧に取り込んでから使う。
    fn take_files(&mut self, slot: Slot, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let lib = self.studio.read(cx).library();
        let work = cx.background_spawn(async move { paths.iter().map(|p| kanadeic_core::generate::import(&lib, p)).collect::<Vec<_>>() });
        cx.spawn(async move |this, cx| {
            let made = work.await;
            this.update(cx, |this, cx| {
                for r in made {
                    match r {
                        Ok(s) => {
                            let id = s.id.clone();
                            this.studio.update(cx, |st, cx| {
                                st.songs.insert(0, s);
                                cx.notify();
                            });
                            this.choose(slot, id, cx);
                        }
                        Err(e) => this.studio.update(cx, |st, _| st.say_error(format!("{e:#}"))),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn make(&mut self, cx: &mut Context<Self>) {
        if self.preparing {
            return;
        }
        let mut f = self.f.clone();
        let (lib, set, models) = {
            let s = self.studio.read(cx);
            (s.library(), s.settings.clone(), s.models())
        };
        let song = self.k.source.as_ref().filter(|_| f.task.needs_source()).and_then(|id| self.studio.read(cx).song(id).cloned());
        let live = self.live.clone().filter(|l| Some(&l.id) == self.k.source.as_ref() && f.task.needs_source());
        let refs = self.k.refs.clone();
        let variant = f.task.uses_range() && f.apply;
        let mut title = f.task.label().to_string();
        if let Some(s) = &song {
            title = format!("{}: {}", tr(&title), s.title);
            if f.title.trim().is_empty() {
                f.title = f.derived_title(&s.title);
            }
        } else if !f.title.is_empty() {
            title = f.title.clone();
        }
        // 作り続ける間は、聴いているものを勝手に替えない
        let pick = !self.endless;
        let title: SharedString = if f.task == Task::New { tr(&title) } else { title.into() };
        let target = song.as_ref().map(|s| Target { song: s.id.clone(), range: f.range, fix: variant });
        let prep = self.studio.update(cx, |s, cx| s.begin_prep(title.clone(), target, cx));
        self.preparing = true;
        let work = cx.background_spawn(async move {
            let src = match song {
                Some(s) => Some(load_source(&lib, &s, live)?),
                None => None,
            };
            let refs = refs.iter().map(|id| lib.load_audio(id)).collect::<anyhow::Result<Vec<Pcm>>>()?;
            f.plan(&models, src.as_ref(), refs, &set)
        });
        cx.spawn(async move |this, cx| {
            let r = work.await;
            this.update(cx, |this, cx| {
                this.preparing = false;
                this.studio.update(cx, |s, cx| s.end_prep(prep, cx));
                match r {
                    Ok(plan) => this.studio.update(cx, |s, cx| s.submit(title, Work::Make { plan: Box::new(plan), variant, pick }, cx)),
                    Err(e) => {
                        this.endless = false;
                        this.studio.update(cx, |s, cx| {
                            s.say_error(tr(&format!("{e:#}")));
                            cx.notify();
                        });
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn save_file(&mut self, cx: &mut Context<Self>) {
        let dir = kanadeic_core::settings::home();
        let rx = cx.prompt_for_new_path(&dir, Some("kanadeic-preset.json"));
        let data = serde_json::to_vec_pretty(&self.f).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                let r = std::fs::write(&p, data);
                this.update(cx, |this, cx| {
                    this.studio.update(cx, |s, _| match r {
                        Ok(()) => s.say(tr("設定を保存しました")),
                        Err(e) => s.say_error(e.to_string()),
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_file(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                let data = std::fs::read(&p[0]).ok();
                this.update(cx, |this, cx| this.read_json(data.unwrap_or_default(), cx)).ok();
            }
        })
        .detach();
    }

    /// 保存した設定、曲の song.json、エンジンの要求のどれでも読めるようにする。
    fn read_json(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        let v: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
        let has = |k: &str| v.get(k).is_some();
        if has("request") {
            if let Ok(s) = serde_json::from_value::<Song>(v) {
                return self.restore(&s, cx);
            }
        } else if has("effort") {
            if let Ok(f) = serde_json::from_value::<Form>(v) {
                if Side::of(f.task) == self.side {
                    self.set_task(f.task, cx);
                }
                self.before = Some(self.desk());
                self.f = Form { task: self.f.task, range: self.f.range, ..f };
                self.resync = true;
                return self.touched(cx);
            }
        } else if has("caption")
            && let Ok(r) = serde_json::from_value::<Request>(v)
        {
            return self.restore(&Song { request: r, ..Default::default() }, cx);
        }
        self.studio.update(cx, |s, _| s.say_error(tr("設定として読めないファイルです")));
    }

    fn num(&self, key: &str) -> Entity<Num> {
        self.nums[key].clone()
    }

    fn pick(&self, label: &str, key: &str) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::label(label).w(px(96.)).flex_none().text_size(px(12.5)))
            .child(div().flex_1().min_w_0().child(self.picks[key].clone()))
    }

    fn line(&self, label: &str, key: &str) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(ui::label(label).w(px(96.)).flex_none().text_size(px(12.5)))
            .child(div().flex_1().min_w_0().child(ui::input(&self.inputs[key])))
    }

    fn area(&self, key: &str) -> Div {
        ime::field(&self.areas[key], Textarea::new(&self.areas[key]).small())
    }

    fn toggle(&self, id: &'static str, label: &str, on: bool, cx: &Context<Self>, f: fn(&mut Form, bool)) -> Div {
        ui::toggle(id, label, on, cx.listener(move |this, v: &bool, _, cx| {
            f(&mut this.f, *v);
            this.touched(cx);
        }))
    }

    fn append(&mut self, key: &str, text: &str, sep: &str, cx: &mut Context<Self>) {
        let t = text_ref(&mut self.f, key);
        if !t.trim().is_empty() {
            while t.ends_with(['\n', ' ', ',']) {
                t.pop();
            }
            t.push_str(sep);
        }
        t.push_str(text);
        self.resync = true;
        self.touched(cx);
    }

    /// 曲や音のファイルを落とせる欄。
    fn drop_zone(&self, id: &'static str, slot: Slot, cx: &Context<Self>) -> Stateful<Div> {
        let lit = theme::picked();
        div()
            .id(id)
            .flex()
            .flex_col()
            .gap(px(6.))
            .m(px(-6.))
            .p(px(6.))
            .rounded(px(8.))
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(lit))
            .drag_over::<ui::DragSong>(move |s, _, _, _| s.bg(lit))
            .on_drop(cx.listener(move |this, p: &ExternalPaths, _, cx| {
                let n = if slot == Slot::Source { 1 } else { usize::MAX };
                this.take_files(slot, p.paths().iter().take(n).cloned().collect(), cx)
            }))
            .on_drop(cx.listener(move |this, s: &ui::DragSong, _, cx| this.choose(slot, s.id.clone(), cx)))
    }

    fn render_source(&self, cx: &Context<Self>) -> Stateful<Div> {
        self.drop_zone("source-drop", Slot::Source, cx)
            .child(ui::caption("元の曲"))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(self.picks["source"].clone()))
                    .child(ui::icon_button("source-file", "folder-open", "ファイルから選ぶ").on_click(cx.listener(|this, _, _, cx| this.pick_files(Slot::Source, cx)))),
            )
    }

    fn render_range(&self) -> Div {
        match self.f.range {
            Some((a, b)) => ui::hint(trf("範囲: {} 〜 {}", &[&ui::clock1(a), &ui::clock1(b)])),
            None => ui::label(if self.f.task == Task::Repaint { "範囲: 未選択" } else { "範囲: 曲全体" }).text_size(px(12.)).text_color(theme::muted()),
        }
    }

    fn render_caption(&self, cx: &Context<Self>) -> Div {
        let (_, tags) = form::TAGS[self.k.tag_group];
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(ui::caption("雰囲気"))
                    .child(div().flex_1())
                    .child(ui::icon_button("example", "dices", "例を入れる").on_click(cx.listener(|this, _, _, cx| {
                        let n = kanadeic_core::request::random_seed() as usize % form::EXAMPLES.len();
                        let (t, inst) = form::EXAMPLES[n];
                        this.f.caption = tr(t).to_string();
                        if inst {
                            this.f.voice = Voice::None;
                        } else if this.f.voice == Voice::None {
                            this.f.voice = Voice::Any;
                        }
                        this.resync = true;
                        this.touched(cx);
                    })))
                    .child(ui::icon_button("polish", "wand-sparkles", "説明をくわしく書き直す").on_click(cx.listener(|this, _, _, cx| this.assist(Assist::Caption, cx)))),
            )
            .child(self.area("caption"))
            .child(div().flex().gap(px(12.)).children(form::TAGS.iter().enumerate().map(|(i, (name, _))| {
                let on = i == self.k.tag_group;
                div()
                    .id(("tag-group", i))
                    .text_size(px(12.))
                    .cursor_pointer()
                    .text_color(if on { theme::accent() } else { theme::muted() })
                    .when(on, |d| d.font_weight(FontWeight::BOLD))
                    .child(tr(name))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.k.tag_group = i;
                        this.touched(cx);
                    }))
            })))
            .child(div().flex().flex_wrap().gap(px(5.)).children(tags.iter().enumerate().map(|(i, (label, word))| {
                let on = self.f.caption.contains(word);
                ui::chip(("tag", i), label, on).on_click(cx.listener(move |this, _, _, cx| {
                    if this.f.caption.contains(word) {
                        this.f.caption = this.f.caption.replace(&format!(", {word}"), "").replace(&format!("{word}, "), "").replace(word, "");
                        this.resync = true;
                        this.touched(cx);
                    } else {
                        this.append("caption", word, ", ", cx);
                    }
                }))
            })))
            .child(ui::field("入れたくないもの", ui::input(&self.inputs["negative"])))
    }

    fn render_voice(&self, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let items = Voice::ALL.map(|v| (v, v.label()));
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption("歌声"))
            .child(ui::segments("voice", &items, self.f.voice, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.f.voice = v;
                    this.touched(cx);
                })
                .ok();
            }))
            .when(self.f.task == Task::New && self.f.voice != Voice::None, |d| {
                d.child(self.toggle("vocals-only", "伴奏なし", self.f.vocals_only, cx, |f, v| f.vocals_only = v))
            })
    }

    fn render_lyrics(&self, cx: &Context<Self>) -> Div {
        let new = self.f.task == Task::New;
        let auto = new && self.f.auto_lyrics;
        let title = match self.f.task {
            Task::Extend => "続きの歌詞",
            Task::Repaint => "この範囲の歌詞",
            _ => "歌詞",
        };
        // 長さに対して行が多すぎると、モデルが行を飛ばして歌う
        let sec = self.f.seconds();
        let room = writer::capacity(sec);
        let crowded = (new && !auto && sec > 0.0 && writer::count(&self.f.lyrics) as f32 > room as f32 * 1.2).then_some(room);
        const TAGS: [&str; 7] = ["Intro", "Verse", "Pre-Chorus", "Chorus", "Bridge", "Guitar Solo", "Outro"];
        let words = self.words.clone();
        div()
            .relative()
            .child(canvas(move |b, _, _| words.set(b), |_, _, _, _| ()).absolute().size_full())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(ui::caption(title))
                    .child(div().flex_1())
                    .child(ui::icon_button("draft", "sparkles", "説明から歌詞や BPM を下書きする").on_click(cx.listener(|this, _, _, cx| this.assist(Assist::Draft, cx))))
                    .child(ui::icon_button("lyrics-polish", "wand-sparkles", "歌詞を整える").on_click(cx.listener(|this, _, _, cx| this.assist(Assist::Lyrics, cx))))
                    .child(ui::icon_button("lyrics-clear", "eraser", "歌詞を消す").on_click(cx.listener(|this, _, _, cx| {
                        this.f.lyrics.clear();
                        this.resync = true;
                        this.touched(cx);
                    }))),
            )
            .when(new, |d| d.child(self.toggle("auto-lyrics", "歌詞もおまかせ", self.f.auto_lyrics, cx, |f, v| f.auto_lyrics = v)))
            .when(!auto, |d| {
                d.child(self.area("lyrics")).child(div().flex().flex_wrap().gap(px(5.)).children(TAGS.iter().enumerate().map(|(i, t)| {
                    ui::chip(("lyric-tag", i), t, false).on_click(cx.listener(move |this, _, _, cx| this.append("lyrics", &format!("[{t}]\n"), "\n\n", cx)))
                })))
            })
            .when_some(crowded, |d, n| d.child(ui::hint(trf("歌詞が多すぎます(目安 {} 行)", &[&n.to_string()]))))
            .child(self.pick("歌う言語", "language"))
    }

    fn render_length(&self, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let f = &self.f;
        // 歌詞から分かるときだけ、見込みの長さを添える
        let sec = if f.seconds() > 0.0 {
            f.seconds()
        } else if f.voice == Voice::None || f.auto_lyrics || f.lyrics.trim().is_empty() {
            0.0
        } else {
            writer::span(&f.lyrics, f.bpm as i32, &f.time)
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(div().flex().justify_between().child(ui::caption("曲の長さ")).when(f.auto_length && sec > 0.0, |d| d.child(ui::hint(trf("約 {}", &[&ui::clock(sec)])))))
            .child(ui::segments("length", &[(true, "自動"), (false, "秒数を決める")], f.auto_length, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.f.auto_length = v;
                    this.touched(cx);
                })
                .ok();
            }))
            .when(!f.auto_length, |d| d.child(self.num("duration")))
    }

    fn render_tracks(&self, cx: &Context<Self>) -> Div {
        let many = self.f.task == Task::Complete;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption(if many { "付けるパート" } else { "パート" }))
            .child(div().flex().flex_wrap().gap(px(5.)).children(TRACKS.iter().enumerate().map(|(i, (id, label))| {
                let on = self.f.tracks.iter().any(|t| t == id);
                ui::chip(("track", i), label, on).on_click(cx.listener(move |this, _, _, cx| {
                    if !many {
                        this.f.tracks = vec![id.to_string()];
                    } else if on {
                        this.f.tracks.retain(|t| t != id);
                    } else {
                        this.f.tracks.push(id.to_string());
                    }
                    this.touched(cx);
                }))
            })))
    }

    fn render_refs(&self, cx: &Context<Self>) -> Stateful<Div> {
        let names: Vec<(String, String)> = {
            let s = self.studio.read(cx);
            self.k.refs.iter().map(|id| (id.clone(), s.song(id).map_or_else(|| "?".into(), |s| s.title.clone()))).collect()
        };
        self.drop_zone("ref-drop", Slot::Reference, cx)
            .child(ui::caption("参考にする音"))
            .child(
                div()
                    .flex()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().child(self.picks["reference"].clone()))
                    .child(ui::icon_button("ref-file", "folder-open", "ファイルから選ぶ(いくつでも)").on_click(cx.listener(|this, _, _, cx| this.pick_files(Slot::Reference, cx)))),
            )
            .children(names.into_iter().enumerate().map(|(i, (id, name))| {
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .pl(px(8.))
                    .rounded(px(5.))
                    .bg(theme::raised())
                    .text_size(px(12.5))
                    .child(ui::full(("ref-name", i), name).flex_1())
                    .child(ui::icon_button(("ref-remove", i), "x", "外す").on_click(cx.listener(move |this, _, _, cx| {
                        this.k.refs.retain(|r| *r != id);
                        this.touched(cx);
                    })))
            }))
    }

    fn render_chips(&self, list: &'static [Task], cx: &Context<Self>) -> Div {
        div().flex().flex_wrap().gap(px(5.)).children(list.iter().enumerate().map(|(i, t)| ui::chip(("task", i), t.label(), *t == self.f.task).on_click(cx.listener(move |this, _, _, cx| this.set_task(*t, cx)))))
    }

    fn render_task(&self, cx: &Context<Self>) -> Div {
        let d = div().flex().flex_col().gap(px(4.));
        match self.f.task {
            Task::Cover => d
                .child(self.num("cover"))
                .child(self.num("cover_keep")),
            Task::Remix => d
                .child(self.num("remix"))
                .child(self.num("remix_follow")),
            Task::Repaint => d.child(self.pick("作り替え方", "repaint_mode")).when(self.f.repaint_mode == "balanced", |d| d.child(self.num("repaint"))),
            Task::Extend => d.child(self.num("extend")).child(self.num("overlap")),
            Task::Restyle => d.child(self.num("restyle")).when(self.f.restyle_flow, |d| {
                d.child(self.num("restyle_from"))
                    .child(self.num("restyle_avg"))
                    .child(ui::field("元の曲の説明", self.area("source_caption")))
                    .child(ui::field("元の曲の歌詞", self.area("source_lyrics")))
                    .child(div().flex().child(ui::button("copy-source", "元の曲からコピー", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.copy_source(cx)))))
            }),
            _ => d,
        }
    }

    /// 開け閉めできる詳しい設定のまとまり。
    fn fold(&self, key: &'static str, title: &str, cx: &Context<Self>, body: impl FnOnce(Div) -> Div) -> Div {
        let open = self.k.open.get(key).copied().unwrap_or(false);
        div()
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(theme::line())
            .child(
                div()
                    .id(key)
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(36.))
                    .cursor_pointer()
                    .child(ui::icon(if open { "chevron-down" } else { "chevron-right" }, theme::muted()).size(px(14.)))
                    .child(ui::label(title).text_size(px(13.)).font_weight(FontWeight::MEDIUM))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let o = this.k.open.entry(key.into()).or_default();
                        *o = !*o;
                        this.touched(cx);
                    })),
            )
            .when(open, |d| d.child(body(div().flex().flex_col().gap(px(6.)).pb(px(14.)))))
    }

    fn render_folds(&self, cx: &Context<Self>) -> Div {
        let a = &self.f.adv;
        div()
            .flex()
            .flex_col()
            .child(self.fold("fold-music", "テンポ・キー・拍子", cx, |d| d.child(self.num("bpm")).child(self.pick("キー", "key")).child(self.pick("拍子", "time"))))
            .child(self.fold("fold-lora", "LoRA", cx, |d| d.child(self.pick("LoRA", "adapter")).when(!self.f.adapter.is_empty(), |d| d.child(self.num("adapter")))))
            .child(self.fold("fold-finish", "仕上げ", cx, |d| {
                d.child(self.toggle("normalize", "音量をそろえる", a.normalize, cx, |f, v| f.adv.normalize = v))
                    .when(a.normalize, |d| d.child(self.num("norm_db")))
                    .child(self.num("fade_in"))
                    .child(self.num("fade_out"))
            }))
            .child(self.fold("fold-dit", "音の作り方(DiT)", cx, |d| {
                d.child(self.pick("モデル", "model"))
                    .child(self.num("steps"))
                    .child(self.num("guidance"))
                    .child(self.num("shift"))
                    .child(self.pick("ソルバー", "solver"))
                    .child(self.line("タイムステップ", "timesteps"))
                    .child(self.num("cfg_start"))
                    .child(self.num("cfg_end"))
                    .child(self.toggle("adg", "ADG を使う", a.adg, cx, |f, v| f.adv.adg = v))
                    .child(self.num("norm"))
                    .child(self.num("ema"))
                    .child(self.pick("DCW 補正", "dcw"))
                    .when(!matches!(a.dcw.as_str(), "auto" | "off"), |d| d.child(self.num("dcw_low")).child(self.num("dcw_high")).child(self.pick("ウェーブレット", "wavelet")))
                    .child(self.num("lat_shift"))
                    .child(self.num("lat_scale"))
                    .child(self.num("retake"))
                    .child(self.line("別テイクの seed", "retake_seed"))
            }))
            .child(self.fold("fold-lm", "曲の設計図の作り方(LM)", cx, |d| {
                d.child(self.toggle("think", "設計図を考える(LM を使う)", a.think, cx, |f, v| f.adv.think = v))
                    .child(self.toggle("think-each", "曲ごとに別の設計図にする", a.think_each, cx, |f, v| f.adv.think_each = v))
                    .child(self.pick("モデル", "lm"))
                    .child(self.toggle("cot-metas", "BPM などを LM に任せる", a.cot_metas, cx, |f, v| f.adv.cot_metas = v))
                    .child(self.toggle("cot-caption", "説明を LM に膨らませる", a.cot_caption, cx, |f, v| f.adv.cot_caption = v))
                    .child(self.toggle("cot-language", "言語を LM に任せる", a.cot_language, cx, |f, v| f.adv.cot_language = v))
                    .child(self.num("temp"))
                    .child(self.num("lm_cfg"))
                    .child(self.num("top_p"))
                    .child(self.num("top_k"))
                    .child(self.num("lm_chunk"))
                    .child(self.line("LM の seed", "lm_seed"))
                    .child(self.line("音声コード", "codes"))
                    .child(self.num("codes_strength"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(ui::button("encode-open", "開いている曲から作る", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.encode(None, cx))))
                            .child(ui::button("encode-file", "ファイルから作る", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.encode_file(cx))))
                            .child(ui::button("read-codes", "説明と歌詞を読み取る", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.read_codes(cx)))),
                    )
            }))
    }

    fn render_footer(&self, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let efforts = Effort::ALL.map(|e| (e, e.label()));
        let models = self.studio.read(cx).models();
        let model = self.f.model(&models);
        let ready = model.is_ok();
        let note = match &model {
            Ok(m) => {
                let steps = if self.f.adv.steps > 0.0 { self.f.adv.steps as i32 } else { self.f.auto_steps(m).0 };
                let short = m.trim_end_matches(".gguf").trim_start_matches("acestep-v15-").to_string();
                let lm = if self.f.task == Task::New && self.f.adv.think {
                    self.f.lm(&models).map(|l| format!(" + {}", l.trim_end_matches(".gguf").trim_start_matches("acestep-5Hz-"))).unwrap_or_default()
                } else {
                    String::new()
                };
                trf("{}{}・{} ステップ", &[&short, &lm, &steps.to_string()])
            }
            Err(e) => tr(&format!("{e:#}")),
        };
        let task = self.f.task;
        let fix = self.side == Side::Fix;
        let label = match (self.preparing, fix && self.f.apply, task) {
            (true, ..) => "準備中…",
            (_, true, Task::AddPart) => "この曲に足す",
            (_, true, _) => "この曲を直す",
            _ => "作る",
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(14.))
            .border_t_1()
            .border_color(theme::line())
            .child(ui::segments("effort", &efforts, self.f.effort, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.f.effort = v;
                    this.touched(cx);
                })
                .ok();
            }))
            .child(ui::hint(note).truncate())
            .when(fix, |d| d.child(self.toggle("apply", "この曲のバリアントとして保存する", self.f.apply, cx, |f, v| f.apply = v)))
            .child(self.num("count"))
            .child(self.line("seed", "seeds"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("make")
                            .flex_1()
                            .h(px(42.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .rounded(px(8.))
                            .bg(theme::hot())
                            .text_color(theme::white())
                            .text_size(px(15.))
                            .font_weight(FontWeight::BOLD)
                            .cursor_pointer()
                            .when(!ready || self.preparing, |d| d.opacity(0.45))
                            .hover(|s| s.opacity(0.9))
                            .child(ui::icon("audio-lines", theme::white()))
                            .child(tr(label))
                            .on_click(cx.listener(|this, _, _, cx| this.make(cx))),
                    )
                    .child(
                        ui::tinted_button("endless", "infinity", if self.endless { theme::accent() } else { theme::muted() }, "止めるまで作り続ける")
                            .size(px(42.))
                            .when(self.endless, |d| d.bg(theme::picked()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.endless = !this.endless;
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// 元の曲の音と歌詞をそろえる。編集中ならその状態を使う。
pub fn load_source(lib: &Library, s: &Song, live: Option<Live>) -> anyhow::Result<SourceSong> {
    Ok(match live {
        Some(l) => SourceSong {
            input: Audio { pcm: l.doc.render(), latent: if l.clean { lib.latent(s) } else { None }, song: Some(s.id.clone()) },
            request: l.request,
            lines: l.doc.lines.clone(),
            sections: l.doc.sections.clone(),
        },
        None => SourceSong {
            input: Audio { pcm: lib.load_audio(&s.id)?, latent: lib.latent(s), song: Some(s.id.clone()) },
            request: s.request.clone(),
            lines: s.lines.clone(),
            sections: s.sections.clone(),
        },
    })
}

impl Render for Maker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.resync) {
            self.sync(window, cx);
        }
        if std::mem::take(&mut self.write) {
            self.enter_lyrics(window, cx);
        }
        let task = self.f.task;
        let group = group_of(task);
        let me = cx.entity().downgrade();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .p(px(14.))
            .map(|d| if self.side == Side::Fix {
                d.child(self.render_chips(FIXES, cx)).child(self.render_range())
            } else {
                d.child(div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(ui::segments("group", &[(0, "新しく作る"), (1, "元の曲から"), (2, "パートごと")], group, move |g, _, cx| {
                        me.update(cx, |this, cx| {
                            if group_of(this.f.task) != g {
                                this.set_task(GROUPS[g][0], cx);
                            }
                        })
                        .ok();
                    }))
                    .when(group > 0, |d| d.child(self.render_chips(GROUPS[group], cx))))
            })
            .when(task.needs_source() && self.side == Side::Make, |d| d.child(self.render_source(cx)))
            .when(task == Task::Extend, |d| {
                let me = cx.entity().downgrade();
                d.child(ui::segments("extend-side", &[(false, "後ろに足す"), (true, "前に足す")], self.f.extend_before, move |v, _, cx| {
                    me.update(cx, |this, cx| {
                        this.f.extend_before = v;
                        this.touched(cx);
                    })
                    .ok();
                }))
            })
            .when(task == Task::Restyle, |d| {
                d.child(self.toggle("flow", "元の流れをよく保つ", self.f.restyle_flow, cx, |f, v| f.restyle_flow = v))
            })
            .when(matches!(task, Task::Complete | Task::AddPart | Task::Extract), |d| d.child(self.render_tracks(cx)))
            .when(matches!(task, Task::Cover | Task::Remix | Task::Repaint | Task::Extend | Task::Restyle), |d| d.child(self.render_task(cx)))
            .when(task != Task::Extract, |d| d.child(self.render_caption(cx)).child(self.render_voice(cx)))
            .when(task.uses_lyrics() && self.f.voice != Voice::None, |d| d.child(self.render_lyrics(cx)))
            .when(task == Task::New, |d| d.child(self.render_length(cx)))
            .when(task != Task::Extract, |d| d.child(self.render_refs(cx)))
            .when(self.side == Side::Make || !self.f.apply, |d| d.child(ui::field("曲名", ui::input(&self.inputs["title"]))))
            .child(self.render_folds(cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(ui::button("save-form", "設定を保存", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.save_file(cx))))
                    .child(ui::button("load-form", "読み込む", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.load_file(cx))))
                    .child(ui::button("reset-form", "最初に戻す", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| {
                        let count = if this.side == Side::Fix { 1.0 } else { Form::default().count };
                        this.before = Some(this.desk());
                        this.f = Form { task: this.f.task, range: this.f.range, count, ..Default::default() };
                        this.k.refs.clear();
                        this.resync = true;
                        this.touched(cx);
                    })))
                    .when(self.before.is_some(), |d| d.child(ui::button("put-back", "前の入力に戻す", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| this.put_back(cx))))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(div().id("fields").size_full().flex().flex_col().overflow_y_scroll().track_scroll(&self.scroll).child(body.flex_none()))
                    .vertical_scrollbar(&self.scroll),
            )
            .child(self.render_footer(cx))
    }
}

