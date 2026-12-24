//! アプリの中心。設定・曲の一覧・再生・作業の待ち行列を持ち、重い仕事を裏のスレッドへ渡す。

use crate::lang::{tr, trf};
use gpui::{prelude::*, *};
use kanadeic_core::edit::Doc;
use kanadeic_core::engine::{Engine, EngineConfig, Progress, Source};
use kanadeic_core::form::{Models, Plan, Splice};
use kanadeic_core::generate::{self, Output};
use kanadeic_core::gpu::{self, Gpu, Tier};
use kanadeic_core::library::{Library, Song};
use kanadeic_core::models::{self, Local};
use kanadeic_core::pcm::Pcm;
use kanadeic_core::player::Player;
use kanadeic_core::request::{Request, random_seed};
use kanadeic_core::settings::Settings;
use kanadeic_core::train::{Sample, Trainer};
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
}

pub enum Work {
    Make { plan: Box<Plan>, edit: Option<String> },
    Assist { kind: Assist, req: Box<Request>, writer: Option<String> },
    Inspect { song: Box<Song>, score: Option<f32> },
    Transcribe { song: Box<Song>, models: Box<Request> },
    Label { samples: Vec<(usize, Sample)>, models: Box<Request>, metas: bool },
}

enum Msg {
    Song(Box<Song>),
    Updated(Box<Song>),
    Edit { song: String, out: Box<Output>, splice: Option<Splice>, base_len: usize },
    Drafted(Assist, Box<Request>),
    Labeled(usize, Box<Sample>),
    Made(usize),
    Done(Option<String>),
    Imported(Result<Box<Song>, String>),
}

pub enum Event {
    /// 曲の内容が変わった
    Changed(String),
    Edit { song: String, out: Box<Output>, splice: Option<Splice>, base_len: usize },
    Drafted(Assist, Box<Request>),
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
}

#[derive(Clone, Default)]
pub struct Download {
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub error: Option<String>,
    pub finished: bool,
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
    pub progress: Progress,
    pub deck: Option<String>,
    pub toast: Option<Toast>,
    pub downloads: Arc<Mutex<Vec<Download>>>,
    dl_cancel: Arc<AtomicBool>,
    dl_seen: (usize, u64),
    was_busy: bool,
    cancel: Arc<AtomicBool>,
    tx: Sender<(Work, EngineConfig, Library)>,
    back: Sender<Msg>,
    rx: Receiver<Msg>,
    next_id: u64,
    load_seq: u64,
    save_at: Option<Instant>,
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
        Self {
            gpu: gpu::detect(),
            settings,
            engine,
            player,
            trainer: Trainer::default(),
            songs,
            local,
            jobs: vec![],
            progress: Progress::default(),
            deck: None,
            toast: None,
            downloads: Default::default(),
            dl_cancel: Default::default(),
            dl_seen: (0, 0),
            was_busy: false,
            cancel,
            tx,
            back,
            rx,
            next_id: 0,
            load_seq: 0,
            save_at: None,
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

    /// 続けざまの変更をまとめて、少し後に保存する。
    pub fn save_settings(&mut self) {
        self.save_at.get_or_insert(Instant::now() + Duration::from_millis(700));
    }

    pub fn flush(&mut self) {
        if self.save_at.take().is_some()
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
        let (total, batch, codes) = match &work {
            Work::Make { plan, .. } => (plan.job.seeds.len(), plan.job.max_batch, (plan.job.request.duration * 5.0) as u32),
            Work::Label { samples, .. } => (samples.len(), 1, 0),
            _ => (1, 1, 0),
        };
        let config = match self.config(batch) {
            Ok(c) => c,
            Err(e) => return self.say_error(e),
        };
        self.next_id += 1;
        self.jobs.push(Job { id: self.next_id, title: title.into(), total, made: 0, codes, work: Some((work, config)), running: false, started: None });
        self.pump();
        cx.notify();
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
            self.jobs.retain(|j| j.id != id);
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
        dirty |= busy || self.was_busy;
        self.was_busy = busy;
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
            Msg::Song(s) => {
                self.songs.insert(0, *s);
            }
            Msg::Updated(s) => {
                let id = s.id.clone();
                if let Some(o) = self.songs.iter_mut().find(|o| o.id == id) {
                    // 裏で調べている間に変えた題名などは、今のものを残す
                    *o = Song { title: o.title.clone(), favorite: o.favorite, note: o.note.clone(), ..*s };
                    let _ = Library::new(&self.settings.library_dir).save(o);
                }
                cx.emit(Event::Changed(id));
            }
            Msg::Edit { song, out, splice, base_len } => cx.emit(Event::Edit { song, out, splice, base_len }),
            Msg::Drafted(k, r) => cx.emit(Event::Drafted(k, r)),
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
                if !self.jobs.is_empty() {
                    self.jobs.remove(0);
                }
                let ok = err.is_none();
                if let Some(e) = err {
                    let stopped = self.cancel.load(Ordering::Relaxed);
                    if stopped { self.say(tr("中止しました")) } else { self.say_error(tr(&e)) }
                }
                self.pump();
                cx.emit(Event::Finished(ok));
            }
        }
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
        self.cancel.store(true, Ordering::Relaxed);
        self.dl_cancel.store(true, Ordering::Relaxed);
        self.trainer.stop();
        self.engine.stop();
        self.save_at.get_or_insert(Instant::now());
        self.flush();
    }
}

fn worker(engine: Engine, rx: Receiver<(Work, EngineConfig, Library)>, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    while let Ok((work, config, lib)) = rx.recv() {
        let r = engine.ensure(&config).and_then(|_| run(&engine, &lib, work, &tx, &cancel));
        let _ = tx.send(Msg::Done(r.err().map(|e| format!("{e:#}"))));
    }
}

fn run(engine: &Engine, lib: &Library, work: Work, tx: &Sender<Msg>, cancel: &AtomicBool) -> anyhow::Result<()> {
    match work {
        Work::Make { plan, edit } => {
            let mut last = Instant::now();
            generate::run(engine, &plan.job, cancel, |i, out| {
                let took = last.elapsed().as_secs_f32();
                last = Instant::now();
                match (&edit, &plan.splice, &plan.base) {
                    (Some(song), splice, base) => {
                        let base_len = base.as_ref().map_or(0, Doc::len);
                        let _ = tx.send(Msg::Edit { song: song.clone(), out: Box::new(out), splice: *splice, base_len });
                    }
                    (None, Some(sp), Some(base)) => {
                        // 一部だけの結果は、元の曲へはめてから新しい曲にする
                        let doc = sp.apply(base, &out.pcm);
                        let lines = if out.lines.is_empty() { (doc.lines.clone(), doc.sections.clone()) } else { (out.lines, out.sections) };
                        let mut req = out.request;
                        req.lyrics = generate::lyrics_text(&lines.0, &lines.1);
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
                let _ = tx.send(Msg::Made(i + 1));
                Ok(())
            })
        }
        Work::Assist { kind, mut req, writer: Some(w) } => {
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
            }
            let _ = tx.send(Msg::Drafted(kind, req));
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
