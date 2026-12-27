//! アプリの中心。設定・曲の一覧・再生・作業の待ち行列を持ち、重い仕事を裏のスレッドへ渡す。

use crate::api::Server;
use crate::lang::{tr, trf};
use gpui::{prelude::*, *};
use kanadeic_core::edit::Doc;
use kanadeic_core::engine::{Engine, EngineConfig, Progress, Source};
use kanadeic_core::form::{Models, Plan, Splice, Task};
use kanadeic_core::generate::{self, Output};
use kanadeic_core::gpu::{self, Gpu, Tier};
use kanadeic_core::library::{Library, Song};
use kanadeic_core::models::{self, Local};
use kanadeic_core::pcm::Pcm;
use kanadeic_core::player::Player;
use kanadeic_core::request::{Request, random_seed};
use kanadeic_core::settings::Settings;
use kanadeic_core::train::{Sample, Trainer};
use kanadeic_core::update::{self, Release};
use kanadeic_core::writer;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Assist {
    /// 説明だけから、歌詞や BPM まで下書きする
    Draft,
    Caption,
    Lyrics,
    /// 音声コードから、説明・歌詞・BPM などを読み取る
    Read,
}

/// どちらの欄からの依頼か。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Side {
    /// 「曲づくり」
    #[default]
    Make,
    /// 「編集」
    Fix,
}

impl Side {
    pub fn of(t: Task) -> Self {
        if t.uses_range() { Side::Fix } else { Side::Make }
    }
}

/// 作業がどの曲のどこを相手にしているか。
#[derive(Clone)]
pub struct Target {
    pub song: String,
    /// 直している範囲(秒)。None なら曲全体
    pub range: Option<(f32, f32)>,
    /// その曲を直しているか(false なら、元にして別の曲を作っている)
    pub fix: bool,
}

/// 曲を直した結果。編集画面が、直した所のバリアントとして元の曲に加える。
pub struct Fixed {
    pub song: String,
    pub out: Output,
    pub splice: Option<Splice>,
    /// 作り始めたときの元の曲
    pub base: Doc,
    pub origin: String,
    /// できたらすぐ切り替えるか
    pub pick: bool,
}

/// 音声コードに変える元。
pub enum Sound {
    File(PathBuf),
    Doc(Doc),
}

pub enum Work {
    /// variant なら、結果を元の曲のバリアントにする。pick なら、できた 1 つめに切り替える
    Make { plan: Box<Plan>, variant: bool, pick: bool },
    Assist { side: Side, kind: Assist, req: Box<Request>, writer: Option<String> },
    Encode { side: Side, from: Sound, models: Box<Request> },
    Inspect { song: Box<Song>, score: Option<f32> },
    Transcribe { song: Box<Song>, models: Box<Request> },
    Label { samples: Vec<(usize, Sample)>, models: Box<Request>, metas: bool },
}

enum Msg {
    Song(Box<Song>),
    Fixed(Box<Fixed>),
    Updated(Box<Song>),
    Drafted(Assist, Box<Request>),
    Coded(String),
    Labeled(usize, Box<Sample>),
    Made(usize),
    Done(Option<String>),
    Imported(Result<Box<Song>, String>),
    Ask(Ask),
}

type Ask = Box<dyn FnOnce(&mut Studio, &mut Context<Studio>) + Send>;

/// ほかのスレッドから Studio に触るための取り次ぎ。
#[derive(Clone)]
pub struct Link(Sender<Msg>);

impl Link {
    /// 画面のスレッドで f を行い、結果を待つ。
    pub fn run<R: Send + 'static>(&self, f: impl FnOnce(&mut Studio, &mut Context<Studio>) -> R + Send + 'static) -> anyhow::Result<R> {
        let (tx, rx) = channel();
        let ask: Ask = Box::new(move |s, cx| {
            let _ = tx.send(f(s, cx));
        });
        self.0.send(Msg::Ask(ask)).map_err(|_| anyhow::anyhow!("Kanadeic が終了しています"))?;
        rx.recv_timeout(Duration::from_secs(20)).map_err(|_| anyhow::anyhow!("Kanadeic が応えません"))
    }
}

pub enum Event {
    /// 更新を終えたので、この exe を起動し直す
    Restart(PathBuf),
    /// 曲の内容が変わった
    Changed(String),
    /// 曲を直した結果ができた
    Fixed(Arc<Fixed>),
    Drafted(Side, Assist, Box<Request>),
    Coded(Side, String),
    Labeled(usize, Box<Sample>),
    /// 作業が終わった(うまくいったか)
    Finished(bool),
    /// 曲を開く
    Open(String),
    Settings,
}

impl EventEmitter<Event> for Studio {}

pub struct Job {
    pub id: u64,
    pub title: SharedString,
    pub total: usize,
    pub made: usize,
    /// 音の下書きの全体量の目安(秒×5)
    codes: u32,
    work: Option<(Work, EngineConfig)>,
    pub running: bool,
    pub started: Option<Instant>,
    /// できた曲
    pub songs: Vec<String>,
    /// 外からの依頼か(結果を画面の欄には入れない)
    outside: bool,
    side: Side,
    pub target: Option<Target>,
    draft: Option<Request>,
}

/// 作業の列に入る前の、音を読み込んでいる間の仕事。
pub struct Prep {
    pub id: u64,
    pub title: SharedString,
    pub target: Option<Target>,
    pub started: Instant,
}

/// 終わった作業の記録。
pub struct Report {
    pub id: u64,
    pub title: SharedString,
    pub state: &'static str,
    pub songs: Vec<String>,
    pub draft: Option<Request>,
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct Download {
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    pub finished: bool,
}

/// アプリの更新がどこまで進んだか。
#[derive(Clone, PartialEq)]
pub enum Update {
    None,
    /// 見つけて、許しを待っている
    Found(Release),
    /// 取得した量
    Fetching(Release, u64),
    /// 入れ替えられる。作業と再生が終わるのを待つ
    Ready(Release),
}

pub struct Toast {
    pub text: SharedString,
    pub bad: bool,
    pub until: Instant,
}

pub struct Studio {
    pub settings: Settings,
    pub gpu: Option<Gpu>,
    pub engine: Engine,
    pub player: Player,
    pub trainer: Trainer,
    pub songs: Vec<Song>,
    pub local: Vec<Local>,
    pub jobs: Vec<Job>,
    pub preps: Vec<Prep>,
    /// 終わった作業(新しい順)
    pub reports: Vec<Report>,
    pub api: Option<Server>,
    pub progress: Progress,
    pub deck: Option<String>,
    pub toast: Option<Toast>,
    pub update: Update,
    up_cancel: Arc<AtomicBool>,
    pub downloads: Arc<Mutex<Vec<Download>>>,
    dl_cancel: Arc<AtomicBool>,
    dl_seen: (usize, u64),
    was_busy: bool,
    was_playing: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<(Work, EngineConfig, Library)>,
    back: Sender<Msg>,
    rx: Receiver<Msg>,
    next_id: u64,
    load_seq: u64,
    save_at: Option<Instant>,
    /// 終わる途中。片付けで空になった欄を保存しないための印
    closing: bool,
}

impl Studio {
    pub fn new(settings: Settings, cx: &mut Context<Self>) -> Self {
        let engine = Engine::new();
        let (tx, work) = channel();
        let (back, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (e, b, c) = (engine.clone(), back.clone(), cancel.clone());
        std::thread::Builder::new().name("worker".into()).spawn(move || worker(e, work, b, c)).expect("作業用スレッドを作れません");
        let player = Player::new(settings.volume);
        player.set_speed(settings.speed);
        let songs = Library::new(&settings.library_dir).list();
        let local = models::scan(&settings.models_dir);
        cx.spawn(async move |this, cx| {
            loop {
                let fast = this.update(cx, |s: &mut Self, cx| {
                    s.tick(cx);
                    s.player.playing()
                });
                let Ok(fast) = fast else { break };
                cx.background_executor().timer(Duration::from_millis(if fast { 33 } else { 120 })).await;
            }
        })
        .detach();
        let mut me = Self {
            gpu: gpu::detect(),
            settings,
            engine,
            player,
            trainer: Trainer::default(),
            songs,
            local,
            jobs: vec![],
            preps: vec![],
            reports: vec![],
            api: None,
            progress: Progress::default(),
            deck: None,
            toast: None,
            update: Update::None,
            up_cancel: Default::default(),
            downloads: Default::default(),
            dl_cancel: Default::default(),
            dl_seen: (0, 0),
            was_busy: false,
            was_playing: false,
            cancel,
            tx,
            back,
            rx,
            next_id: 0,
            load_seq: 0,
            save_at: None,
            closing: false,
        };
        me.open_api();
        me.start_update();
        me
    }

    /// 設定に合わせて、外からの依頼の窓口を開け閉めする。
    pub fn open_api(&mut self) {
        let (on, port) = (self.settings.api, self.settings.api_port);
        if on && self.api.as_ref().is_some_and(|a| a.port == port) {
            return;
        }
        self.api = None;
        if on {
            match Server::start(port, Link(self.back.clone())) {
                Ok(a) => self.api = Some(a),
                Err(e) => self.say_error(format!("{e:#}")),
            }
        }
    }

    /// 起動したときに、前の更新を片付け、1 日 1 回まで新しいバージョンを調べる。
    fn start_update(&mut self) {
        let Some(app) = update::app_dir() else { return };
        let back = self.back.clone();
        std::thread::spawn(move || {
            if update::clean(&app) {
                let _ = back.send(Msg::Ask(Box::new(|s, _| s.say(trf("バージョン {} に更新しました", &[update::VERSION])))));
            }
        });
        if self.settings.update_check && self.settings.update_seen != today() {
            self.check_update(false);
        }
    }

    /// 新しいバージョンを調べる。by_hand なら、無いときと失敗も知らせる。
    pub fn check_update(&mut self, by_hand: bool) {
        let Some(app) = update::app_dir() else {
            return self.say_error(tr("自分でビルドしたアプリは、ここからは更新できません"));
        };
        let back = self.back.clone();
        std::thread::spawn(move || {
            let r = update::check(&app);
            let _ = back.send(Msg::Ask(Box::new(move |s, _| {
                if r.is_ok() {
                    s.settings.update_seen = today();
                    s.save_settings();
                }
                match r {
                    Ok(Some(r)) if matches!(s.update, Update::None | Update::Found(_)) => s.update = Update::Found(r),
                    Ok(None) if by_hand => s.say(tr("最新バージョンです")),
                    Err(e) if by_hand => s.say_error(format!("{e:#}")),
                    _ => {}
                }
            })));
        });
    }

    /// 許しを得たので、新しいバージョンを取得する。
    pub fn fetch_update(&mut self) {
        let (Update::Found(r), Some(app)) = (self.update.clone(), update::app_dir()) else { return };
        self.update = Update::Fetching(r.clone(), 0);
        self.up_cancel = Default::default();
        let (back, cancel) = (self.back.clone(), self.up_cancel.clone());
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let got = update::fetch(&r, &app, &cancel, |n, _| {
                if last.elapsed() > Duration::from_millis(200) {
                    last = Instant::now();
                    let _ = back.send(Msg::Ask(Box::new(move |s, _| {
                        if let Update::Fetching(_, got) = &mut s.update {
                            *got = n;
                        }
                    })));
                }
            });
            let _ = back.send(Msg::Ask(Box::new(move |s, _| {
                s.update = match got {
                    Ok(()) => Update::Ready(r),
                    Err(e) => {
                        if !cancel.load(Ordering::Relaxed) {
                            s.say_error(format!("{e:#}"));
                        }
                        Update::Found(r)
                    }
                }
            })));
        });
    }

    /// 知らせを閉じる。取得していれば止める。
    pub fn drop_update(&mut self) {
        match self.update {
            Update::Fetching(..) => self.up_cancel.store(true, Ordering::Relaxed),
            _ => self.update = Update::None,
        }
    }

    /// 何もしていなければ、新しいバージョンと入れ替えて起動し直す。
    fn install_update(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.update, Update::Ready(_)) || !self.jobs.is_empty() || !self.preps.is_empty() || self.player.playing() || self.trainer.status().running {
            return;
        }
        self.update = Update::None;
        let Some(app) = update::app_dir() else { return };
        self.engine.stop();
        match update::install(&app) {
            Ok(()) => cx.emit(Event::Restart(app.join(update::EXE))),
            Err(e) => self.say_error(format!("{e:#}")),
        }
    }

    pub fn library(&self) -> Library {
        Library::new(&self.settings.library_dir)
    }

    pub fn tier(&self) -> &'static Tier {
        gpu::tier(self.gpu.as_ref(), &self.settings.tier)
    }

    pub fn models(&self) -> Models {
        Models { local: self.local.clone(), tier: *self.tier(), settings: self.settings.clone() }
    }

    pub fn song(&self, id: &str) -> Option<&Song> {
        self.songs.iter().find(|s| s.id == id)
    }

    /// 音の読み込みを始めた。列に入れたら、返した番号で end_prep を呼ぶ。
    pub fn begin_prep(&mut self, title: SharedString, target: Option<Target>, cx: &mut Context<Self>) -> u64 {
        self.next_id += 1;
        self.preps.push(Prep { id: self.next_id, title, target, started: Instant::now() });
        cx.notify();
        self.next_id
    }

    pub fn end_prep(&mut self, id: u64, cx: &mut Context<Self>) {
        self.preps.retain(|p| p.id != id);
        cx.notify();
    }

    /// 続けざまの変更をまとめて、少し後に保存する。
    pub fn save_settings(&mut self) {
        self.save_at.get_or_insert(Instant::now() + Duration::from_millis(700));
    }

    /// 画面の入力の続きを覚えておく。
    pub fn keep(&mut self, view: &str, v: impl serde::Serialize) {
        let v = serde_json::to_value(v).unwrap_or_default();
        if !self.closing && self.settings.view.get(view) != Some(&v) {
            self.settings.view.insert(view.into(), v);
            self.save_settings();
        }
    }

    /// 覚えておいた続き。無いか読めなければ空から始める。
    pub fn kept<T: serde::de::DeserializeOwned + Default>(&self, view: &str) -> T {
        self.settings.view.get(view).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }

    /// 今の入力を保存し、この後の変化は保存しない。画面を片付ける前に呼ぶ。
    pub fn settle(&mut self) {
        self.save_at.get_or_insert(Instant::now());
        self.flush();
        self.closing = true;
    }

    pub fn flush(&mut self) {
        if self.save_at.take().is_some()
            && !self.closing
            && let Err(e) = self.settings.save()
        {
            self.say_error(trf("設定を保存できません: {}", &[&format!("{e:#}")]));
        }
    }

    pub fn say(&mut self, text: impl Into<SharedString>) {
        self.toast = Some(Toast { text: text.into(), bad: false, until: Instant::now() + Duration::from_secs(4) });
    }

    pub fn say_error(&mut self, text: impl Into<SharedString>) {
        self.toast = Some(Toast { text: text.into(), bad: true, until: Instant::now() + Duration::from_secs(15) });
    }

    pub fn rescan(&mut self, cx: &mut Context<Self>) {
        self.local = models::scan(&self.settings.models_dir);
        cx.emit(Event::Settings);
        cx.notify();
    }

    pub fn reload_library(&mut self, cx: &mut Context<Self>) {
        self.songs = self.library().list();
        cx.notify();
    }

    fn config(&self, batch: usize) -> Result<EngineConfig, String> {
        let s = &self.settings;
        Ok(EngineConfig {
            dir: s.find_engine().ok_or_else(|| tr("生成エンジンが見つかりません。設定で場所を選んでください").to_string())?,
            models: s.models_dir.clone(),
            adapters: s.adapters_dir.clone(),
            device: s.device.clone(),
            keep_loaded: s.keep_loaded,
            vae_chunk: s.vae_chunk,
            max_batch: batch.max(1),
        })
    }

    pub fn submit(&mut self, title: impl Into<SharedString>, work: Work, cx: &mut Context<Self>) {
        if let Err(e) = self.enqueue(title, work, false, cx) {
            self.say_error(tr(&e));
        }
    }

    /// 作業を列に加え、その番号を返す。
    pub fn enqueue(&mut self, title: impl Into<SharedString>, work: Work, outside: bool, cx: &mut Context<Self>) -> Result<u64, String> {
        if self.trainer.status().running {
            return Err("学習が終わってから作ってください(GPU のメモリが足りなくなります)".into());
        }
        let (total, batch, codes) = match &work {
            Work::Make { plan, .. } => (plan.job.seeds.len(), plan.job.max_batch, (plan.job.request.duration * 5.0) as u32),
            Work::Label { samples, .. } => (samples.len(), 1, 0),
            _ => (1, 1, 0),
        };
        let config = self.config(batch)?;
        let side = match &work {
            Work::Assist { side, .. } | Work::Encode { side, .. } => *side,
            _ => Side::Make,
        };
        let target = match &work {
            Work::Make { plan, variant, .. } => plan.job.source.as_ref().and_then(|s| s.song.clone()).map(|song| Target { song, range: plan.splice.map(|s| (s.start, s.end)), fix: *variant }),
            Work::Inspect { song, .. } | Work::Transcribe { song, .. } => Some(Target { song: song.id.clone(), range: None, fix: false }),
            _ => None,
        };
        self.next_id += 1;
        self.jobs.push(Job { id: self.next_id, title: title.into(), total, made: 0, codes, work: Some((work, config)), running: false, started: None, songs: vec![], outside, side, target, draft: None });
        self.pump();
        cx.notify();
        Ok(self.next_id)
    }

    fn pump(&mut self) {
        if self.jobs.iter().any(|j| j.running) {
            return;
        }
        let lib = self.library();
        if let Some(j) = self.jobs.first_mut()
            && let Some((w, c)) = j.work.take()
        {
            j.running = true;
            j.started = Some(Instant::now());
            self.cancel.store(false, Ordering::Relaxed);
            let _ = self.tx.send((w, c, lib));
        }
    }

    pub fn cancel_job(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.jobs.first().is_some_and(|j| j.id == id && j.running) {
            self.cancel.store(true, Ordering::Relaxed);
        } else {
            for j in self.jobs.extract_if(.., |j| j.id == id) {
                self.reports.insert(0, Report { id, title: j.title, state: "cancelled", songs: vec![], draft: None, error: None });
            }
        }
        cx.notify();
    }

    /// 今の作業の進み具合(0〜1)。測れない段階では None。
    pub fn ratio(&self) -> Option<f32> {
        let j = self.jobs.first().filter(|j| j.running)?;
        let p = &self.progress;
        let total = if p.total > 0 { p.total } else { j.codes };
        (total > 0 && p.step > 0).then(|| (p.step as f32 / total as f32).min(1.0))
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = self.player.playing();
        // どこから再生しても、聴いた曲の印はここで外す
        if dirty
            && let Some(id) = self.deck.clone()
            && self.song(&id).is_some_and(|s| s.fresh)
        {
            self.update_song(&id, |s| s.fresh = false, cx);
        }
        while let Ok(m) = self.rx.try_recv() {
            dirty = true;
            self.receive(m, cx);
        }
        let p = self.engine.progress();
        if p != self.progress {
            self.progress = p;
            dirty = true;
        }
        // 終わった瞬間も描き直すよう、直前の状態と比べる
        let busy = self.jobs.iter().any(|j| j.running) || self.trainer.status().running;
        dirty |= busy || self.was_busy || !self.preps.is_empty();
        self.was_busy = busy;
        // 範囲の終わりで止まったときも、再生ボタンの絵を戻す
        let playing = self.player.playing();
        dirty |= playing != self.was_playing;
        self.was_playing = playing;
        if self.toast.as_ref().is_some_and(|t| t.until < Instant::now()) {
            self.toast = None;
            dirty = true;
        }
        if let Some(e) = self.player.take_error() {
            self.say_error(e);
            dirty = true;
        }
        if self.player.take_finished() {
            dirty = true;
            if self.settings.play_next {
                self.step_song(1, cx);
            }
        }
        self.install_update(cx);
        if self.save_at.is_some_and(|t| t < Instant::now()) {
            self.flush();
        }
        let (count, sum) = {
            let d = self.downloads.lock().unwrap();
            (d.iter().filter(|d| d.finished).count(), d.iter().map(|d| d.done).sum::<u64>() + d.iter().filter(|d| d.error.is_some()).count() as u64)
        };
        if (count, sum) != self.dl_seen {
            if count != self.dl_seen.0 {
                self.rescan(cx);
            }
            self.dl_seen = (count, sum);
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }

    fn receive(&mut self, m: Msg, cx: &mut Context<Self>) {
        match m {
            Msg::Ask(f) => f(self, cx),
            Msg::Song(s) => {
                if let Some(j) = self.jobs.first_mut() {
                    j.songs.push(s.id.clone());
                }
                self.songs.insert(0, *s);
            }
            Msg::Fixed(f) => cx.emit(Event::Fixed(Arc::from(f))),
            Msg::Updated(s) => {
                let id = s.id.clone();
                if let Some(j) = self.jobs.first_mut() {
                    j.songs.push(id.clone());
                }
                if let Some(o) = self.songs.iter_mut().find(|o| o.id == id) {
                    // 裏で調べている間に変えた題名などは、今のものを残す
                    let spots = o.spots.clone();
                    *o = Song { spots, ..s.keeping(o) };
                    let _ = Library::new(&self.settings.library_dir).save(o);
                }
                cx.emit(Event::Changed(id));
            }
            Msg::Drafted(k, r) => match self.jobs.first_mut().filter(|j| j.outside) {
                Some(j) => j.draft = Some(*r),
                None => cx.emit(Event::Drafted(self.side(), k, r)),
            },
            Msg::Coded(c) => {
                self.say(trf("音声コードを {} 個作りました", &[&c.split(',').count().to_string()]));
                cx.emit(Event::Coded(self.side(), c));
            }
            Msg::Labeled(i, s) => cx.emit(Event::Labeled(i, s)),
            Msg::Made(n) => {
                if let Some(j) = self.jobs.first_mut() {
                    j.made = n;
                }
            }
            Msg::Imported(Ok(s)) => {
                self.say(trf("「{}」を取り込みました", &[&s.title]));
                self.songs.insert(0, *s);
            }
            Msg::Imported(Err(e)) => self.say_error(e),
            Msg::Done(err) => {
                let stopped = self.cancel.load(Ordering::Relaxed);
                let mut ok = err.is_none();
                if !self.jobs.is_empty() {
                    let j = self.jobs.remove(0);
                    let state = if ok { "done" } else if stopped { "cancelled" } else { "failed" };
                    let error = err.clone().filter(|_| !stopped);
                    self.reports.insert(0, Report { id: j.id, title: j.title, state, songs: j.songs, draft: j.draft, error });
                    self.reports.truncate(500);
                    // 外からの依頼のしくじりでは、画面の「作り続ける」を止めない
                    ok |= j.outside;
                }
                if let Some(e) = err {
                    if stopped { self.say(tr("中止しました")) } else { self.say_error(tr(&e)) }
                }
                self.pump();
                cx.emit(Event::Finished(ok));
            }
        }
    }

    /// 今の作業を頼んだ欄。
    fn side(&self) -> Side {
        self.jobs.first().map(|j| j.side).unwrap_or_default()
    }

    /// 書き終えた曲を一覧に写す。その間に変えた題名などは、今のものを残す。
    pub fn replace_song(&mut self, song: Song, cx: &mut Context<Self>) {
        let (id, lib) = (song.id.clone(), self.library());
        if let Some(o) = self.songs.iter_mut().find(|o| o.id == id) {
            *o = song.keeping(o);
            let _ = lib.save(o);
        }
        cx.emit(Event::Changed(id));
        cx.notify();
    }

    pub fn update_song(&mut self, id: &str, f: impl FnOnce(&mut Song), cx: &mut Context<Self>) {
        let lib = self.library();
        if let Some(s) = self.songs.iter_mut().find(|s| s.id == id) {
            f(s);
            if let Err(e) = lib.save(s) {
                self.say_error(trf("保存できません: {}", &[&format!("{e:#}")]));
            }
            cx.emit(Event::Changed(id.into()));
            cx.notify();
        }
    }

    pub fn delete(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let lib = self.library();
        for id in ids {
            if self.deck.as_deref() == Some(id) {
                self.player.load(Pcm::default(), false);
                self.deck = None;
            }
            match lib.delete(id) {
                Ok(()) => self.songs.retain(|s| s.id != *id),
                Err(e) => return self.say_error(format!("{e:#}")),
            }
        }
        self.say(trf("{} 曲をごみ箱へ移しました", &[&ids.len().to_string()]));
        cx.notify();
    }

    /// 音の読み込みは重いので、裏で読んでから知らせる。
    pub fn import(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (lib, tx) = (self.library(), self.back.clone());
        cx.background_spawn(async move {
            for p in paths {
                let r = generate::import(&lib, &p).map(Box::new).map_err(|e| format!("{e:#}"));
                let _ = tx.send(Msg::Imported(r));
            }
        })
        .detach();
    }

    /// 一覧の曲を再生する。同じ曲なら再生と停止を切り替える。
    pub fn play_song(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.deck.as_deref() == Some(id) {
            self.player.toggle();
            return cx.notify();
        }
        self.player.pause();
        self.deck = Some(id.into());
        self.load_seq += 1;
        let (seq, lib, id) = (self.load_seq, self.library(), id.to_string());
        let load = cx.background_spawn(async move { lib.load_audio(&id) });
        cx.spawn(async move |this, cx| {
            let r = load.await;
            this.update(cx, |s, cx| {
                // 待つ間に別の曲が選ばれていたら捨てる
                if s.load_seq != seq {
                    return;
                }
                match r {
                    Ok(p) => {
                        s.player.load(p, false);
                        s.player.play();
                    }
                    Err(e) => {
                        s.deck = None;
                        s.say_error(format!("{e:#}"));
                    }
                }
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    /// 編集画面の音を再生機に載せる。
    pub fn load_deck(&mut self, id: &str, pcm: Pcm, keep: bool) {
        self.load_seq += 1;
        let same = self.deck.as_deref() == Some(id);
        self.deck = Some(id.into());
        self.player.load(pcm, keep && same);
    }

    pub fn step_song(&mut self, by: isize, cx: &mut Context<Self>) {
        let now = self.deck.as_ref().and_then(|d| self.songs.iter().position(|s| s.id == *d));
        let to = now.map_or(Some(0), |n| n.checked_add_signed(by));
        if let Some(id) = to.and_then(|t| self.songs.get(t)).map(|s| s.id.clone()) {
            self.play_song(&id, cx);
        }
    }

    pub fn set_speed(&mut self, v: f32) {
        self.settings.speed = v;
        self.player.set_speed(v);
        self.save_settings();
    }

    pub fn set_volume(&mut self, v: f32) {
        self.settings.volume = v;
        self.player.set_volume(v);
        self.save_settings();
    }

    pub fn download(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        let busy = {
            let mut d = self.downloads.lock().unwrap();
            let busy = d.iter().any(|d| !d.finished && d.error.is_none());
            if !busy {
                d.clear();
                self.dl_seen = (0, 0);
            }
            for n in names {
                if let Some(e) = models::catalog().iter().find(|e| e.name == n)
                    && !d.iter().any(|d| d.name == n && d.error.is_none())
                {
                    d.push(Download { name: n, total: e.size, ..Default::default() });
                }
            }
            busy
        };
        if busy {
            return;
        }
        self.dl_cancel.store(false, Ordering::Relaxed);
        let (list, cancel, dir) = (self.downloads.clone(), self.dl_cancel.clone(), self.settings.models_dir.clone());
        std::thread::spawn(move || {
            loop {
                let next = list.lock().unwrap().iter().position(|d| !d.finished && d.error.is_none());
                let Some(i) = next else { break };
                let name = list.lock().unwrap()[i].name.clone();
                let Some(entry) = models::catalog().iter().find(|e| e.name == name) else { break };
                let r = models::download(entry, &dir, &cancel, |done, _| list.lock().unwrap()[i].done = done);
                let mut l = list.lock().unwrap();
                match r {
                    Ok(_) => {
                        l[i].done = l[i].total;
                        l[i].finished = true;
                    }
                    Err(e) => l[i].error = Some(format!("{e:#}")),
                }
                if cancel.load(Ordering::Relaxed) {
                    l.retain(|d| d.finished);
                    break;
                }
            }
        });
        cx.notify();
    }

    pub fn stop_downloads(&mut self) {
        self.dl_cancel.store(true, Ordering::Relaxed);
    }

    /// 終わるときに、動かしたものを片付ける。
    pub fn shutdown(&mut self) {
        self.api = None;
        self.cancel.store(true, Ordering::Relaxed);
        self.dl_cancel.store(true, Ordering::Relaxed);
        self.up_cancel.store(true, Ordering::Relaxed);
        self.trainer.stop();
        self.engine.stop();
    }
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

fn worker(engine: Engine, rx: Receiver<(Work, EngineConfig, Library)>, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    while let Ok((work, config, lib)) = rx.recv() {
        let r = engine.ensure(&config).and_then(|_| run(&engine, &lib, work, &tx, &cancel));
        let _ = tx.send(Msg::Done(r.err().map(|e| format!("{e:#}"))));
    }
}

fn run(engine: &Engine, lib: &Library, work: Work, tx: &Sender<Msg>, cancel: &AtomicBool) -> anyhow::Result<()> {
    match work {
        Work::Make { plan, variant, pick } => {
            let from = plan.job.source.as_ref().and_then(|s| s.song.clone()).filter(|_| variant);
            let mut last = Instant::now();
            let mut made = 0;
            generate::run(engine, &plan.job, cancel, |i, out| {
                let took = last.elapsed().as_secs_f32();
                last = Instant::now();
                match (&from, &plan.splice, &plan.base) {
                    (Some(song), splice, Some(base)) => {
                        let f = Fixed { song: song.clone(), out, splice: *splice, base: base.clone(), origin: plan.job.origin.clone(), pick: pick && i == 0 };
                        let _ = tx.send(Msg::Fixed(Box::new(f)));
                    }
                    (None, Some(sp), Some(base)) => {
                        // 一部だけの結果は、元の曲へはめて 1 曲にする
                        let doc = sp.apply(base, &out.pcm);
                        let lines = if out.lines.is_empty() { (doc.lines.clone(), doc.sections.clone()) } else { (out.lines, out.sections) };
                        let mut req = out.request;
                        // 位置が分からない曲では、頼んだ歌詞をそのまま残す
                        if !lines.0.is_empty() {
                            req.lyrics = generate::lyrics_text(&lines.0, &lines.1);
                        }
                        req.duration = doc.seconds();
                        let out = Output { pcm: doc.render(), latent: vec![], request: req, lines: lines.0, sections: lines.1, score: None };
                        let mut s = generate::store(lib, &plan.job, i, out, took)?;
                        s.edited = true;
                        lib.save(&s)?;
                        let _ = tx.send(Msg::Song(Box::new(s)));
                    }
                    _ => {
                        let s = generate::store(lib, &plan.job, i, out, took)?;
                        let _ = tx.send(Msg::Song(Box::new(s)));
                    }
                }
                made += 1;
                let _ = tx.send(Msg::Made(made));
                Ok(())
            })
        }
        Work::Assist { kind, mut req, writer: Some(w), .. } => {
            match kind {
                Assist::Draft => {
                    let idea = if req.caption.is_empty() { req.lyrics.clone() } else { req.caption.clone() };
                    req.lyrics = writer::lyrics(engine, &w, &idea, &req.vocal_language, req.duration, random_seed(), cancel)?;
                    let bpm = writer::to_prompt(engine, &w, &idea, cancel)?.1;
                    if req.bpm == 0 {
                        req.bpm = bpm;
                    }
                }
                Assist::Caption => req.caption = writer::enrich(engine, &w, &req.caption, cancel)?,
                Assist::Lyrics => req.lyrics = writer::arrange(engine, &w, &req.lyrics, cancel)?,
                Assist::Read => *req = engine.understand(&req, Source::None, cancel)?,
            }
            let _ = tx.send(Msg::Drafted(kind, req));
            Ok(())
        }
        Work::Assist { kind: Assist::Read, req, .. } => {
            let _ = tx.send(Msg::Drafted(Assist::Read, Box::new(engine.understand(&req, Source::None, cancel)?)));
            Ok(())
        }
        Work::Encode { from, models, .. } => {
            let pcm = match from {
                Sound::File(p) => Pcm::load(&p)?,
                Sound::Doc(d) => d.render(),
            };
            let _ = tx.send(Msg::Coded(engine.encode(&models, Source::Pcm(&pcm), cancel)?));
            Ok(())
        }
        Work::Assist { kind, req, .. } => {
            let had = req.lyrics.clone();
            let mut r = engine.lm(&[*req], cancel)?.remove(0);
            // 整えるだけのつもりが歌詞を消されることがあるので、そのときは元に戻す
            let empty = |t: &str| t.trim().is_empty() || t.trim() == kanadeic_core::request::INSTRUMENTAL;
            if kind != Assist::Draft && empty(&r.lyrics) && !empty(&had) {
                r.lyrics = had;
            }
            let _ = tx.send(Msg::Drafted(kind, Box::new(r)));
            Ok(())
        }
        Work::Inspect { mut song, score } => {
            generate::reinspect(engine, lib, &mut song, score, cancel)?;
            let _ = tx.send(Msg::Updated(song));
            Ok(())
        }
        Work::Transcribe { mut song, models } => {
            generate::transcribe(engine, lib, &mut song, &models, cancel)?;
            if !song.is_instrumental() {
                generate::reinspect(engine, lib, &mut song, None, cancel)?;
            }
            let _ = tx.send(Msg::Updated(song));
            Ok(())
        }
        Work::Label { samples, models, metas } => {
            for (n, (i, mut s)) in samples.into_iter().enumerate() {
                let pcm = Pcm::load(std::path::Path::new(&s.audio_path))?;
                let r = engine.understand(&models, Source::Pcm(&pcm), cancel)?;
                s.caption = r.caption;
                if metas {
                    s.bpm = (r.bpm > 0).then_some(r.bpm);
                    s.keyscale = r.keyscale;
                    s.timesignature = r.timesignature;
                }
                s.duration = pcm.seconds() as u32;
                if s.raw_lyrics.is_empty() {
                    s.is_instrumental = r.lyrics.trim() == kanadeic_core::request::INSTRUMENTAL;
                    s.lyrics = r.lyrics;
                    s.language = r.vocal_language;
                } else if s.language == "unknown" {
                    s.language = kanadeic_core::form::guess_language(&s.raw_lyrics).into();
                }
                s.labeled = true;
                let _ = tx.send(Msg::Labeled(i, Box::new(s)));
                let _ = tx.send(Msg::Made(n + 1));
            }
            Ok(())
        }
    }
}
