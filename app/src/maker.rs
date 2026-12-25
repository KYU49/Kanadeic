//! 左の欄。何を作るかを選び、説明・歌詞・品質などを決めて「作る」。

use crate::lang::{tr, trf};
use crate::studio::{Assist, Event, Sound, Studio, Work};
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
use std::collections::HashMap;
use std::path::PathBuf;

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

/// Form のほかに、次に開いたときまで覚えておくもの。
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    source: Option<String>,
    refs: Vec<String>,
    /// 作業ごとに書きかけの (説明, 歌詞) を取っておく
    drafts: HashMap<String, (String, String)>,
    /// 範囲から自動で入れた歌詞(手を入れたかの見分け)
    filled: String,
    open: HashMap<String, bool>,
    tag_group: usize,
}

pub struct Maker {
    studio: Entity<Studio>,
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
    ("restyle_avg", spec("ならす回数", (1., 8.), 1.)),
    ("adapter", spec("LoRA の効き", (0., 2.), 0.05)),
    ("steps", spec("ステップ数", (0., 200.), 1.).zero("自動")),
    ("guidance", spec("ガイダンス", (0., 15.), 0.1).zero("自動")),
    ("shift", spec("シフト", (0., 5.), 0.1).zero("自動")),
    ("cfg_start", spec("CFG の始まり", (0., 1.), 0.05)),
    ("cfg_end", spec("CFG の終わり", (0., 1.), 0.05)),
    ("norm", spec("速度の上限", (0., 5.), 0.1).zero("切")),
    ("ema", spec("速度のならし", (0., 0.5), 0.01).zero("切")),
    ("dcw_low", spec("DCW 低域", (0., 0.1), 0.005)),
    ("dcw_high", spec("DCW 高域", (0., 0.1), 0.005)),
    ("lat_shift", spec("潜在シフト", (-0.2, 0.2), 0.01)),
    ("lat_scale", spec("潜在スケール", (0.5, 1.5), 0.01)),
    ("retake", spec("別テイクの差", (0., 1.), 0.05).zero("切")),
    ("lm_chunk", spec("まとめる曲数", (1., 8.), 1.)),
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

fn group_of(t: Task) -> usize {
    match t {
        Task::New => 0,
        Task::Cover | Task::Remix | Task::Extend | Task::Repaint | Task::Restyle => 1,
        _ => 2,
    }
}

const GROUPS: [&[Task]; 3] = [
    &[Task::New],
    &[Task::Cover, Task::Remix, Task::Extend, Task::Repaint, Task::Restyle],
    &[Task::Complete, Task::AddPart, Task::Extract],
];

impl Maker {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut f: Form = serde_json::from_value(studio.read(cx).settings.form.clone()).unwrap_or_default();
        // 範囲は、編集画面が開き直したときに入る
        f.range = None;
        let mut k: Kept = studio.read(cx).kept("maker");
        {
            // 消した曲は外す
            let s = studio.read(cx);
            k.source = k.source.filter(|id| s.song(id).is_some());
            k.refs.retain(|id| s.song(id).is_some());
            k.tag_group = k.tag_group.min(form::TAGS.len() - 1);
        }
        let mut subs = vec![];
        let mut nums = HashMap::new();
        for (key, s) in NUMS {
            let s = NumSpec { label: s.label, unit: s.unit, zero: s.zero, range: s.range, step: s.step };
            let v = *num_ref(&mut f, key);
            let n = cx.new(|cx| Num::new(s, v, window, cx));
            subs.push(cx.subscribe(&n, move |this: &mut Self, _, e: &Changed<f32>, cx| {
                *num_ref(&mut this.f, key) = e.0;
                this.touched(cx);
            }));
            nums.insert(*key, n);
        }
        let mut inputs = HashMap::new();
        for (key, hold) in [
            ("title", "空なら自動で付けます"),
            ("negative", "例: 雑音、叫び声、エレキギター"),
            ("seeds", "空なら毎回変わります。例: 12, 34"),
            ("timesteps", "例: 0.97,0.76,0.5,0.28,0"),
            ("retake_seed", "空なら自動"),
            ("lm_seed", "空なら曲の seed と同じ"),
            ("codes", "音声コード(空なら LM が作ります)"),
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
            ("caption", (3, 8), "どんな曲にしたいか、自由に書いてください"),
            ("lyrics", (6, 18), "[Verse]\n1 行ずつ歌詞を書きます\n\n[Chorus]\n見出しで曲の構成を決められます"),
            ("source_caption", (2, 6), "空なら、曲に付いている説明を使います"),
            ("source_lyrics", (2, 10), "空なら、曲に付いている歌詞を使います"),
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
            Event::Drafted(kind, r) => this.drafted(*kind, r, cx),
            Event::Coded(c) => {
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
            f,
            nums,
            inputs,
            areas,
            picks,
            k,
            live: None,
            endless: false,
            preparing: false,
            resync: true,
            listed: (0, 0),
            _subs: subs,
        }
    }

    /// 入力が変わった。少し後に保存される。
    fn touched(&mut self, cx: &mut Context<Self>) {
        let v = serde_json::to_value(&self.f).unwrap_or_default();
        self.studio.update(cx, |s, _| {
            s.settings.form = v;
            s.save_settings();
            s.keep("maker", &self.k);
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
        // 元の曲がまだ空なら、開いた曲を入れておく
        if self.k.source.is_none() && self.f.task.needs_source() && self.live.is_some() {
            self.k.source = self.live.as_ref().map(|l| l.id.clone());
            self.fill_lyrics();
            self.resync = true;
        }
        let range = self.live_range();
        if range != self.f.range {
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

    pub fn set_task(&mut self, t: Task, cx: &mut Context<Self>) {
        if t == self.f.task {
            return;
        }
        // 書きかけの文は作業ごとに分けておき、戻ったときに元どおりにする
        self.k.drafts.insert(self.f.task.label().into(), (self.f.caption.clone(), self.f.lyrics.clone()));
        (self.f.caption, self.f.lyrics) = self.k.drafts.get(t.label()).cloned().unwrap_or_default();
        self.f.task = t;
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

    /// 曲を指定して、この作業を始められる状態にする。
    pub fn begin(&mut self, t: Task, song: &str, cx: &mut Context<Self>) {
        self.set_task(t, cx);
        self.set_source(Some(song.into()), cx);
    }

    /// 曲の作り方をそのまま欄に戻す。
    pub fn restore(&mut self, song: &Song, cx: &mut Context<Self>) {
        self.set_task(Task::New, cx);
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
            self.f.language = r.vocal_language.clone();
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
                s.submit(tr(t), Work::Assist { kind, req: Box::new(req), writer }, cx)
            }
            Err(e) => s.say_error(tr(&format!("{e:#}"))),
        });
    }

    /// 音を音声コードに変えて欄に入れる。None なら開いている曲、あればそのファイル。
    fn encode(&mut self, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let live = self.live.clone();
        self.studio.update(cx, |s, cx| {
            let from = match (file, live) {
                (Some(p), _) => Sound::File(p),
                (None, Some(l)) => Sound::Doc(l.doc),
                (None, None) => return s.say_error(tr("先に曲を開いてください")),
            };
            match s.models().reader() {
                Ok(r) => s.submit(tr("音声コードに変換"), Work::Encode { from, models: Box::new(r) }, cx),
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
        let codes = self.f.adv.codes.trim().to_string();
        self.studio.update(cx, |s, cx| {
            if codes.is_empty() {
                return s.say_error(tr("先に音声コードを入れてください"));
            }
            match s.models().reader() {
                Ok(r) => {
                    let req = Request { audio_codes: codes, ..r };
                    s.submit(tr("音声コードを読み取る"), Work::Assist { kind: Assist::Read, req: Box::new(req), writer: None }, cx)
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
        // 開いている曲の一部を直すときだけ、結果をその曲へ戻す
        let edit = live.as_ref().filter(|_| f.task.uses_range() && f.apply).map(|l| l.id.clone());
        let mut title = f.task.label().to_string();
        if let Some(s) = &song {
            title = format!("{}: {}", tr(&title), s.title);
            if f.title.trim().is_empty() {
                f.title = f.derived_title(&s.title);
            }
        } else if !f.title.is_empty() {
            title = f.title.clone();
        }
        let (f, is_new) = {
            let mut f = f;
            // 新しい曲にするなら、反映の指定は使わない
            f.apply = edit.is_some();
            let is_new = f.task == Task::New;
            (f, is_new)
        };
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
                match r {
                    Ok(plan) => this.studio.update(cx, |s, cx| {
                        let t = if is_new { tr(&title) } else { title.into() };
                        s.submit(t, Work::Make { plan: Box::new(plan), edit }, cx)
                    }),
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
                self.f = Form { range: None, ..f };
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
            .child(div().w(px(96.)).flex_none().text_size(px(12.5)).child(tr(label)))
            .child(div().flex_1().min_w_0().child(self.picks[key].clone()))
    }

    fn line(&self, label: &str, key: &str) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(div().w(px(96.)).flex_none().text_size(px(12.5)).child(tr(label)))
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

    fn render_source(&self, cx: &Context<Self>) -> Div {
        let total = self.k.source.as_ref().and_then(|id| self.studio.read(cx).song(id)).map(|s| s.duration);
        let drop = theme::picked();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption("元の曲"))
            .child(
                div()
                    .id("source-drop")
                    .flex()
                    .gap(px(6.))
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop))
                    .on_drop(cx.listener(|this, p: &ExternalPaths, _, cx| this.take_files(Slot::Source, p.paths().iter().take(1).cloned().collect(), cx)))
                    .child(div().flex_1().min_w_0().child(self.picks["source"].clone()))
                    .child(ui::icon_button("source-file", "folder-open", "ファイルから選ぶ").on_click(cx.listener(|this, _, _, cx| this.pick_files(Slot::Source, cx)))),
            )
            .when(self.f.task.uses_range(), |d| {
                let text = match (self.f.range, total) {
                    (Some((a, b)), _) => trf("範囲: {} 〜 {}", &[&ui::clock1(a), &ui::clock1(b)]),
                    (None, Some(_)) if self.f.task == Task::Restyle => tr("範囲を選ばなければ、曲全体を変えます"),
                    (None, Some(_)) if self.f.task == Task::AddPart => tr("範囲を選ばなければ、曲全体に足します"),
                    (None, Some(_)) => tr("曲を開いて、波形の上をドラッグして範囲を選んでください"),
                    _ => tr("先に曲を選んでください"),
                };
                d.child(ui::hint(text))
            })
    }

    fn render_caption(&self, cx: &Context<Self>) -> Div {
        let hold = match self.f.task {
            Task::New => "",
            Task::Restyle => "変えたあとの雰囲気を書きます",
            _ => "空なら、元の曲の説明をそのまま使います",
        };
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
            .when(!hold.is_empty(), |d| d.child(ui::hint(tr(hold))))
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
                d.child(self.toggle("vocals-only", "伴奏なし(歌声だけにする)", self.f.vocals_only, cx, |f, v| f.vocals_only = v))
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
        div()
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
            .when(new, |d| d.child(self.toggle("auto-lyrics", "歌詞もおまかせで書いてもらう", self.f.auto_lyrics, cx, |f, v| f.auto_lyrics = v)))
            .when(!auto, |d| {
                d.child(self.area("lyrics")).child(div().flex().flex_wrap().gap(px(5.)).children(TAGS.iter().enumerate().map(|(i, t)| {
                    ui::chip(("lyric-tag", i), t, false).on_click(cx.listener(move |this, _, _, cx| this.append("lyrics", &format!("[{t}]\n"), "\n\n", cx)))
                })))
            })
            .when_some(crowded, |d, n| d.child(ui::hint(trf("この長さで歌えるのは {} 行くらいです。多いと、飛ばされる行が出ます", &[&n.to_string()]))))
            .child(self.pick("歌う言語", "language"))
    }

    fn render_length(&self, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let f = &self.f;
        let note = if f.seconds() > 0.0 {
            trf("説明に書かれたとおり、{} にします", &[&ui::clock(f.seconds())])
        } else if f.voice == Voice::None {
            tr("説明に合わせて、モデルが長さを決めます")
        } else if f.auto_lyrics || f.lyrics.trim().is_empty() {
            tr("書いた歌詞を全部歌える長さにします。歌い残しがあれば、少し長くして作り直します")
        } else {
            let sec = writer::span(&f.lyrics, f.bpm as i32, &f.time);
            trf("この歌詞なら {} くらいです。歌い残しがあれば、少し長くして作り直します", &[&ui::clock(sec)])
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption("長さ"))
            .child(ui::segments("length", &[(true, "自動(歌詞を全部歌う)"), (false, "秒数を決める")], f.auto_length, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.f.auto_length = v;
                    this.touched(cx);
                })
                .ok();
            }))
            .child(if f.auto_length { ui::hint(note).into_any_element() } else { self.num("duration").into_any_element() })
    }

    fn render_tracks(&self, cx: &Context<Self>) -> Div {
        let many = self.f.task == Task::Complete;
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption(if many { "付けるパート(いくつでも)" } else { "パート" }))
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

    fn render_refs(&self, cx: &Context<Self>) -> Div {
        let drop = theme::picked();
        let names: Vec<(String, String)> = {
            let s = self.studio.read(cx);
            self.k.refs.iter().map(|id| (id.clone(), s.song(id).map_or_else(|| "?".into(), |s| s.title.clone()))).collect()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(ui::caption("参考にする音(声や音色を寄せる)"))
            .child(
                div()
                    .id("ref-drop")
                    .flex()
                    .gap(px(6.))
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop))
                    .on_drop(cx.listener(|this, p: &ExternalPaths, _, cx| this.take_files(Slot::Reference, p.paths().to_vec(), cx)))
                    .child(div().flex_1().min_w_0().child(self.picks["reference"].clone()))
                    .child(ui::icon_button("ref-file", "folder-open", "ファイルから選ぶ(いくつでも)").on_click(cx.listener(|this, _, _, cx| this.pick_files(Slot::Reference, cx)))),
            )
            .when(!names.is_empty(), |d| d.child(ui::hint(tr("声も似せたいときは、伴奏のない歌声を入れて、品質を「高品質」にします。似かたは曲ごとに違うので、何曲か作って選んでください。本人とまったく同じ声にはなりません。使うのは、合わせて 30 秒ほどです。"))))
            .children(names.into_iter().enumerate().map(|(i, (id, name))| {
                div()
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .pl(px(8.))
                    .rounded(px(5.))
                    .bg(theme::raised())
                    .text_size(px(12.5))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(ui::icon_button(("ref-remove", i), "x", "外す").on_click(cx.listener(move |this, _, _, cx| {
                        this.k.refs.retain(|r| *r != id);
                        this.touched(cx);
                    })))
            }))
    }

    fn render_task(&self, cx: &Context<Self>) -> Div {
        let d = div().flex().flex_col().gap(px(4.));
        match self.f.task {
            Task::Cover => d
                .child(self.num("cover"))
                .child(self.num("cover_keep"))
                .child(ui::hint(tr("元のメロディが崩れるときは「元の音を残す量」を 0.1〜0.25 にします。上げるほど元の曲そのものに近づきます"))),
            Task::Remix => d
                .child(self.num("remix"))
                .child(self.num("remix_follow"))
                .child(ui::hint(tr("「元の流れの強さ」を下げると、後半の仕上げを新しい説明に任せます"))),
            Task::Repaint => d.child(self.pick("作り替え方", "repaint_mode")).when(self.f.repaint_mode == "balanced", |d| d.child(self.num("repaint"))),
            Task::Extend => d.child(self.num("extend")).child(self.num("overlap")),
            Task::Restyle => d.child(self.num("restyle")).when(self.f.restyle_flow, |d| {
                d.child(self.num("restyle_from"))
                    .child(self.num("restyle_avg"))
                    .child(ui::hint(tr("「変え始める位置」を上げるほど、元の曲に近づきます(目安は 0.05〜0.2)。「ならす回数」を増やすと安定しますが、その分だけ遅くなります")))
                    .child(ui::field("元の曲の説明", self.area("source_caption")))
                    .child(ui::field("元の曲の歌詞", self.area("source_lyrics")))
                    .child(div().flex().child(ui::button("copy-source", "元の曲から写す", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.copy_source(cx)))))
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
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(tr(title)))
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
            .child(self.fold("fold-lora", "LoRA(学習した個性)", cx, |d| d.child(self.pick("LoRA", "adapter")).when(!self.f.adapter.is_empty(), |d| d.child(self.num("adapter")))))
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
                    .child(self.pick("解き方", "solver"))
                    .child(self.line("時刻の指定", "timesteps"))
                    .child(self.num("cfg_start"))
                    .child(self.num("cfg_end"))
                    .child(self.toggle("adg", "ADG を使う(base / sft)", a.adg, cx, |f, v| f.adv.adg = v))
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
                    .child(self.toggle("cot-metas", "BPM などを LM に決めてもらう", a.cot_metas, cx, |f, v| f.adv.cot_metas = v))
                    .child(self.toggle("cot-caption", "説明を LM に膨らませてもらう", a.cot_caption, cx, |f, v| f.adv.cot_caption = v))
                    .child(self.toggle("cot-language", "言語を LM に決めてもらう", a.cot_language, cx, |f, v| f.adv.cot_language = v))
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
                    .child(ui::hint(tr("音声コードは、曲の設計図を数字で書いたものです。入れておくと、その設計図のとおりに作ります。「設計図の強さ」を下げると、後半の仕上げを自由に作ります")))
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
        let applies = task.uses_range() && self.live.as_ref().is_some_and(|l| Some(&l.id) == self.k.source.as_ref());
        let label = match (self.preparing, applies && self.f.apply, task) {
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
            .when(applies, |d| d.child(self.toggle("apply", "結果をこの曲に反映する(戻せます)", self.f.apply, cx, |f, v| f.apply = v)))
            .when(!(applies && self.f.apply), |d| d.child(self.num("count")).child(self.line("seed", "seeds")))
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
                        ui::tinted_button("endless", "infinity", if self.endless { theme::hot() } else { theme::muted() }, "止めるまで作り続ける")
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
        let task = self.f.task;
        let group = group_of(task);
        let me = cx.entity().downgrade();
        let body = div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .p(px(14.))
            .child(
                div()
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
                    .when(group > 0, |d| {
                        d.child(div().flex().flex_wrap().gap(px(5.)).children(GROUPS[group].iter().enumerate().map(|(i, t)| {
                            ui::chip(("task", i), t.label(), *t == task).on_click(cx.listener(move |this, _, _, cx| this.set_task(*t, cx)))
                        })))
                    })
                    .child(ui::hint(tr(task.hint()))),
            )
            .when(task.needs_source(), |d| d.child(self.render_source(cx)))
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
                d.child(self.toggle("flow", "元の流れをよく保つ(sft / base を使う・遅い)", self.f.restyle_flow, cx, |f, v| f.restyle_flow = v))
            })
            .when(group == 2, |d| d.child(self.render_tracks(cx)))
            .when(matches!(task, Task::Cover | Task::Remix | Task::Repaint | Task::Extend | Task::Restyle), |d| d.child(self.render_task(cx)))
            .when(task != Task::Extract, |d| d.child(self.render_caption(cx)).child(self.render_voice(cx)))
            .when(task.uses_lyrics() && self.f.voice != Voice::None, |d| d.child(self.render_lyrics(cx)))
            .when(task == Task::New, |d| d.child(self.render_length(cx)))
            .when(task != Task::Extract, |d| d.child(self.render_refs(cx)))
            .child(ui::field("曲名", ui::input(&self.inputs["title"])))
            .child(self.render_folds(cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(ui::button("save-form", "設定を保存", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.save_file(cx))))
                    .child(ui::button("load-form", "読み込む", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.load_file(cx))))
                    .child(ui::button("reset-form", "最初に戻す", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| {
                        this.f = Form { task: this.f.task, range: this.f.range, ..Default::default() };
                        this.k.refs.clear();
                        this.resync = true;
                        this.touched(cx);
                    }))),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .child(div().flex_1().min_h_0().child(div().size_full().overflow_y_scrollbar().child(body)))
            .child(self.render_footer(cx))
    }
}

