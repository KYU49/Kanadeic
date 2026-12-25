//! 生成の流れ。設計図(LM)→音(DiT)→仕上げ→歌詞の位置→採点 を順に進める。

use crate::align;
use crate::edit::{Doc, Line, Section, Take, samples};
use crate::engine::{Engine, Rendered, Source};
use crate::library::{Library, Score, Song, auto_title};
use crate::pcm::{Pcm, db_to_gain};
use crate::form::{Splice, guess_language};
use crate::request::{INSTRUMENTAL, Request, random_seed};
use crate::writer;
use anyhow::{Result, bail};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq)]
pub struct Finish {
    /// 最大音量をそろえる dB。None ならそのまま
    pub normalize: Option<f32>,
    pub fade_in: f32,
    pub fade_out: f32,
    /// この範囲(秒)の外を無音にする
    pub only: Option<(f32, f32)>,
}

impl Default for Finish {
    fn default() -> Self {
        Self { normalize: Some(-1.0), fade_in: 0.0, fade_out: 0.0, only: None }
    }
}

/// 元にする音。
#[derive(Clone, Default)]
pub struct Input {
    pub pcm: Pcm,
    pub latent: Option<Vec<u8>>,
    pub song: Option<String>,
}

impl Input {
    fn source(&self) -> Source<'_> {
        match &self.latent {
            Some(l) => Source::Latent(l),
            None => Source::Pcm(&self.pcm),
        }
    }
}

#[derive(Clone)]
pub struct Job {
    pub title: String,
    pub origin: String,
    pub request: Request,
    /// 曲ごとの seed。数がそのまま作る曲数になる
    pub seeds: Vec<i64>,
    pub source: Option<Input>,
    pub references: Vec<Pcm>,
    /// LM に設計図を作らせるか
    pub think: bool,
    /// 曲ごとに別の設計図を作るか(false なら 1 つを使い回す)
    pub think_each: bool,
    /// LM に一度に渡す曲数
    pub lm_chunk: usize,
    pub max_batch: usize,
    pub finish: Finish,
    pub align: bool,
    pub score: bool,
    pub score_scale: f32,
    /// 生成後に歌声だけを抜き出す(伴奏なしの指定)。使う base モデル名
    pub vocals_only: Option<String>,
    /// 元の曲と時間が同じなので、調べずに写す歌詞の位置と区間
    pub timed: Option<(Vec<Line>, Vec<Section>)>,
    /// 説明の英訳と作詞に使うモデル名
    pub writer: Option<String>,
}

impl Default for Job {
    fn default() -> Self {
        Self {
            title: String::new(),
            origin: "生成".into(),
            request: Request::default(),
            seeds: vec![random_seed()],
            source: None,
            references: vec![],
            think: true,
            think_each: true,
            lm_chunk: 8,
            max_batch: 1,
            finish: Finish::default(),
            align: true,
            score: false,
            score_scale: 0.5,
            vocals_only: None,
            timed: None,
            writer: None,
        }
    }
}

pub struct Output {
    pub pcm: Pcm,
    pub latent: Vec<u8>,
    pub request: Request,
    pub lines: Vec<Line>,
    pub sections: Vec<Section>,
    pub score: Option<Score>,
}

/// この作業では LM の設計図を使わない(元の音が設計図になる)。
pub fn lm_applies(task: &str) -> bool {
    task == "text2music"
}

/// 1 件の依頼を最後まで進める。1 曲できるごとに each を呼ぶ。
pub fn run(engine: &Engine, job: &Job, cancel: &AtomicBool, mut each: impl FnMut(usize, Output) -> Result<()>) -> Result<()> {
    if job.seeds.is_empty() {
        return Ok(());
    }
    let mut reqs: Vec<Request> = job
        .seeds
        .iter()
        .map(|s| Request { seed: *s, lm_batch_size: 1, synth_batch_size: 1, output_format: "wav32".into(), ..job.request.clone() })
        .collect();

    if let Some(w) = &job.writer {
        prepare(engine, job, w, &mut reqs, cancel)?;
    }
    // 長さが自動なら、歌詞を全部歌える長さにする(歌が無い曲は LM が決める)
    let fitted = job.request.duration <= 0.0 && job.request.task_type == "text2music" && job.request.audio_codes.is_empty();
    for r in reqs.iter_mut().filter(|r| r.duration <= 0.0 && r.task_type == "text2music" && has_words(&r.lyrics)) {
        r.duration = writer::span(&r.lyrics, r.bpm, &r.timesignature);
        engine.note(&format!("歌詞の量から、長さを {} 秒にしました", r.duration));
    }
    let reference = Pcm::reference(&job.references);
    let rf = reference.as_ref().map_or(Source::None, Source::Pcm);
    let mut redo = vec![];
    let made = make(engine, job, &reqs, rf, cancel, |i, r, out| {
        if fitted && missed(&out.lines) > 0 {
            // 作り直しは時間がかかるので後に回し、歌えている曲から先に渡す
            redo.push((i, r.clone(), out));
            return Ok(());
        }
        each(i, out)
    });
    for (i, r, out) in redo {
        // 途中で止まっても、できている曲は残す
        each(i, if made.is_ok() { sing_all(engine, job, &r, rf, out, cancel) } else { out })?;
    }
    made?;
    if cancel.load(Ordering::Relaxed) {
        bail!("中止しました");
    }
    Ok(())
}

/// 設計図から音までを、できた曲から順に渡す。
fn make(engine: &Engine, job: &Job, reqs: &[Request], rf: Source, cancel: &AtomicBool, mut each: impl FnMut(usize, &Request, Output) -> Result<()>) -> Result<()> {
    let plan = job.think && lm_applies(&job.request.task_type) && job.request.audio_codes.is_empty();
    // 設計図は、エンジンの受け取れる数(--max-batch)ずつ作っては音にする。使い回すなら全部で 1 つ
    let chunk = if plan && job.think_each { job.lm_chunk.clamp(1, job.max_batch.max(1)) } else { reqs.len() };
    let mut max = job.max_batch;
    let mut done = 0;
    for (c, part) in reqs.chunks(chunk).enumerate() {
        let planned = if plan { think(engine, job, part, (c * job.lm_chunk) as i64, cancel)? } else { part.to_vec() };
        let mut rest = &planned[..];
        while let Some(first) = rest.first() {
            let long = first.duration.max(job.source.as_ref().map_or(0.0, |s| s.pcm.seconds()));
            // エンジンは 1 回にひとつの長さしか作れないので、同じ長さの曲だけをまとめる
            let n = rest.iter().take(together(long, first.inference_steps, max)).take_while(|r| r.duration == first.duration).count();
            let src = job.source.as_ref().map_or(Source::None, Input::source);
            let made = match synth_sound(engine, &rest[..n], src, rf, cancel) {
                Ok(m) => m,
                // まとめて作れなかったら 1 曲ずつに落としてやり直す
                Err(e) if n > 1 && !cancel.load(Ordering::Relaxed) && format!("{e}").contains("メモリ") => {
                    max = 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if made.len() != n {
                bail!("頼んだ曲数と返ってきた曲数が違います");
            }
            for (r, m) in rest.iter().zip(made) {
                each(done, r, finish(engine, job, r, m, cancel)?)?;
                done += 1;
            }
            rest = &rest[n..];
        }
    }
    Ok(())
}

/// 一度に音にする曲数。まとめて速くなるのは数秒で終わる曲だけで、ほかは最初の曲が待たされるだけになる。
fn together(seconds: f32, steps: i32, max: usize) -> usize {
    if seconds * steps.max(8) as f32 > 500.0 { 1 } else { max.max(1) }
}

/// 歌われなかった行の数。
pub fn missed(lines: &[Line]) -> usize {
    lines.iter().filter(|l| !l.sung()).count()
}

/// 長さが自動の曲で歌い残しがあれば、少し長くして作り直し、一番よく歌えたものを選ぶ。
fn sing_all(engine: &Engine, job: &Job, r: &Request, rf: Source, first: Output, cancel: &AtomicBool) -> Output {
    let base = first.pcm.seconds();
    let mut best = first;
    for k in 1..=2 {
        let n = missed(&best.lines);
        if n == 0 {
            break;
        }
        let long = ((base * (1.0 + 0.08 * k as f32) / 5.0).ceil() * 5.0).min(600.0);
        engine.note(&format!("歌われなかった行が {n} 行あるので、{long} 秒で作り直します({k} 回目)"));
        let mut ask = Request { duration: long, seed: (r.seed + k * 7919) & 0xffff_ffff, ..r.clone() };
        let mut again = || -> Result<Output> {
            if job.think {
                // 設計図も別の種で考え直す
                ask.audio_codes.clear();
                ask.lm_seed = job.request.lm_seed;
                ask = think(engine, job, std::slice::from_ref(&ask), 0, cancel)?.remove(0);
            }
            let m = synth_sound(engine, std::slice::from_ref(&ask), Source::None, rf, cancel)?.remove(0);
            finish(engine, job, &ask, m, cancel)
        };
        match again() {
            Ok(out) if !out.lines.is_empty() && missed(&out.lines) < n => best = out,
            Ok(_) => {}
            // 作り直せなくても、先にできた曲は残す
            Err(e) => {
                engine.note(&format!("作り直せませんでした: {e:#}"));
                break;
            }
        }
    }
    best
}

/// 説明を英語に直し、おまかせの歌詞を書く。
fn prepare(engine: &Engine, job: &Job, writer: &str, reqs: &mut [Request], cancel: &AtomicBool) -> Result<()> {
    let mut one = job.request.clone();
    writer::localize(engine, writer, &mut one, cancel)?;
    let auto = one.lyrics.trim().is_empty() && lm_applies(&one.task_type);
    let mut shared = None;
    for r in reqs.iter_mut() {
        r.caption = one.caption.clone();
        r.source_caption = one.source_caption.clone();
        r.lm_negative_prompt = one.lm_negative_prompt.clone();
        r.dit_negative_prompt = one.dit_negative_prompt.clone();
        r.bpm = one.bpm;
        if auto {
            // 設計図を使い回すなら歌詞も同じにする
            if shared.is_none() || job.think_each {
                shared = Some(writer::lyrics(engine, writer, &job.request.caption, &r.vocal_language, r.duration, r.seed, cancel)?);
            }
            r.lyrics = shared.clone().unwrap_or_default();
            if r.vocal_language.is_empty() {
                r.vocal_language = guess_language(&r.lyrics).into();
            }
        }
    }
    Ok(())
}

/// 波形が片側へ張り付いた、壊れた音か。
fn broken(pcm: &Pcm) -> bool {
    let n = pcm.0.len().max(1) as f64;
    let (l, r) = pcm.0.iter().fold((0f64, 0f64), |t, f| (t.0 + f[0] as f64, t.1 + f[1] as f64));
    (l / n).abs().max((r / n).abs()) > 0.05
}

/// 音を作る。抜き出しはまれに種によって音が壊れるので、そのときは種を変えて数回やり直す。
fn synth_sound(engine: &Engine, reqs: &[Request], src: Source, rf: Source, cancel: &AtomicBool) -> Result<Vec<Rendered>> {
    let mut made = engine.synth(reqs, src, rf, cancel)?;
    for (r, m) in reqs.iter().zip(&mut made) {
        if !matches!(r.task_type.as_str(), "extract" | "lego" | "complete") {
            continue;
        }
        for k in 1..=3 {
            if !broken(&m.pcm) {
                break;
            }
            engine.note(&format!("音が壊れていたので、種を変えてやり直します({k} 回目)"));
            let ask = Request { seed: (r.seed + k * 7919) & 0xffff_ffff, ..r.clone() };
            *m = engine.synth(&[ask], src, rf, cancel)?.remove(0);
        }
        if broken(&m.pcm) {
            bail!("うまく取り出せませんでした。別の seed や、別のモデルを試してください");
        }
    }
    Ok(made)
}

/// 設計図を作る。first は、この組の先頭が全体の何番目の種にあたるか。
fn think(engine: &Engine, job: &Job, reqs: &[Request], first: i64, cancel: &AtomicBool) -> Result<Vec<Request>> {
    let plan = |r: &Request| Request { lm_seed: if r.lm_seed >= 0 { r.lm_seed } else { r.seed }, ..r.clone() };
    if !job.think_each {
        let one = engine.lm(&[plan(&reqs[0])], cancel)?.remove(0);
        return Ok(reqs.iter().map(|r| Request { seed: r.seed, ..one.clone() }).collect());
    }
    let mut ask: Vec<Request> = reqs.iter().map(plan).collect();
    if job.request.lm_seed >= 0 {
        ask.iter_mut().zip(first..).for_each(|(r, k)| r.lm_seed += k);
    }
    let got = engine.lm(&ask, cancel)?;
    if got.len() != reqs.len() {
        bail!("設計図の数が合いません");
    }
    Ok(got.into_iter().zip(reqs).map(|(g, r)| Request { seed: r.seed, ..g }).collect())
}

fn finish(engine: &Engine, job: &Job, r: &Request, m: Rendered, cancel: &AtomicBool) -> Result<Output> {
    let (mut pcm, mut latent) = (m.pcm, m.latent);
    if let Some(base) = &job.vocals_only {
        let ask = Request {
            task_type: "extract".into(),
            track: "vocals".into(),
            synth_model: base.clone(),
            vae: r.vae.clone(),
            // 作ったときと同じ種にすると、同じノイズから元の曲へ戻ってしまい、何も抜けない
            seed: r.seed.wrapping_add(1),
            ..Default::default()
        };
        let v = synth_sound(engine, &[ask], Source::Latent(&latent), Source::None, cancel)?.remove(0);
        (pcm, latent) = (v.pcm, v.latent);
    }
    pcm = polish(&pcm, &job.finish);
    if job.finish.only.is_some() {
        // 潜在表現には範囲の外の音も入っているので、残さない
        latent.clear();
    }
    let mut out = Output { pcm, latent, request: r.clone(), lines: vec![], sections: vec![], score: None };
    if let Some((l, s)) = &job.timed {
        (out.lines, out.sections) = (l.clone(), s.clone());
    }
    out.request.duration = out.pcm.seconds();
    if job.align || job.score {
        // 位置調べと採点は、うまくいかなくても曲は残す
        if let Err(e) = inspect(engine, &mut out, job.align, job.score.then_some(job.score_scale), cancel) {
            if cancel.load(Ordering::Relaxed) {
                return Err(e);
            }
            engine.note(&format!("歌詞の位置調べに失敗: {e:#}"));
        }
    }
    Ok(out)
}

/// 範囲の外を無音にし、端は短くなめらかにする。
fn keep_only(pcm: &Pcm, (a, b): (f32, f32)) -> Pcm {
    let edge = 0.02 * 48000.0;
    let (a, b) = (a * 48000.0, b * 48000.0);
    pcm.map(|k, v| {
        let k = k as f32;
        let g = ((k - a).min(b - k) / edge).clamp(0.0, 1.0);
        [v[0] * g, v[1] * g]
    })
}

/// 音量そろえとフェード。
pub fn polish(pcm: &Pcm, f: &Finish) -> Pcm {
    let cut = f.only.map(|r| keep_only(pcm, r));
    let pcm = cut.as_ref().unwrap_or(pcm);
    let peak = pcm.peak();
    let g = match f.normalize {
        Some(db) if peak > 1e-6 => db_to_gain(db) / peak,
        _ => 1.0,
    };
    let n = pcm.len();
    let (i, o) = ((f.fade_in * 48000.0) as usize, (f.fade_out * 48000.0) as usize);
    if g == 1.0 && i == 0 && o == 0 {
        return pcm.clone();
    }
    pcm.map(|k, v| {
        let mut g = g;
        if k < i {
            g *= k as f32 / i as f32;
        }
        if n - k <= o {
            g *= (n - 1 - k) as f32 / o as f32;
        }
        [v[0] * g, v[1] * g]
    })
}

fn has_words(lyrics: &str) -> bool {
    let l = lyrics.trim();
    !l.is_empty() && l != INSTRUMENTAL
}

/// 歌詞の時刻・区間・点数を調べて書き込む。
fn inspect(engine: &Engine, out: &mut Output, align_on: bool, score: Option<f32>, cancel: &AtomicBool) -> Result<()> {
    let r = &out.request;
    let mut s = Score::default();
    if has_words(&r.lyrics) {
        let a = engine.align(r, Source::Latent(&out.latent), cancel)?;
        if align_on {
            (out.lines, out.sections) = align::timestamps(&a, &r.lyrics, out.pcm.seconds());
        }
        s.alignment = Some(align::lyric_score(&a, &r.lyrics));
    }
    if let Some(scale) = score {
        if !r.audio_codes.is_empty() && !r.lm_model.is_empty() {
            let v = engine.score(r, cancel)?;
            out.score = Some(total(&v, scale, s.alignment));
        } else if let Some(a) = s.alignment {
            s.total = a;
            out.score = Some(s);
        }
    }
    Ok(())
}

/// 公式と同じ重み(説明文 5・歌詞 3・BPM など 2)で総合点にする。
fn total(v: &Value, scale: f32, alignment: Option<f32>) -> Score {
    let get = |k: &str| v[k].as_f64().map(|x| x as f32);
    let pmi = |k: &str| get(k).map(|x| 1.0 / (1.0 + (-x / scale.max(0.01)).exp()));
    let metas: Vec<f32> = ["bpm", "duration", "keyscale", "language", "timesignature"].iter().filter_map(|k| get(k)).collect();
    let meta = (!metas.is_empty()).then(|| metas.iter().sum::<f32>() / metas.len() as f32);
    let (c, l) = (pmi("caption_pmi"), pmi("lyrics_pmi"));
    let parts = [(c, 0.5), (l, 0.3), (meta, 0.2)];
    let w: f32 = parts.iter().filter(|p| p.0.is_some()).map(|p| p.1).sum();
    let sum: f32 = parts.iter().filter_map(|p| p.0.map(|v| v * p.1)).sum();
    Score { total: if w > 0.0 { sum / w } else { 0.0 }, caption: c, lyrics: l, metadata: meta, alignment }
}

/// 保存済みの曲について、歌詞の時刻(と点数)を調べ直す。
pub fn reinspect(engine: &Engine, lib: &Library, song: &mut Song, score: Option<f32>, cancel: &AtomicBool) -> Result<()> {
    let pcm = lib.load_audio(&song.id)?;
    if !has_words(&song.request.lyrics) {
        bail!("歌詞がないので調べられません");
    }
    let latent = lib.latent(song);
    let src = latent.as_deref().map_or(Source::Pcm(&pcm), Source::Latent);
    let a = engine.align(&song.request, src, cancel)?;
    (song.lines, song.sections) = align::timestamps(&a, &song.request.lyrics, pcm.seconds());
    let al = align::lyric_score(&a, &song.request.lyrics);
    if let Some(scale) = score {
        song.score = Some(if !song.request.audio_codes.is_empty() && !song.request.lm_model.is_empty() {
            total(&engine.score(&song.request, cancel)?, scale, Some(al))
        } else {
            Score { total: al, alignment: Some(al), ..Default::default() }
        });
    }
    lib.save(song)
}

/// 取り込んだ音から、説明文・歌詞・BPM などを読み取って埋める。
pub fn transcribe(engine: &Engine, lib: &Library, song: &mut Song, models: &Request, cancel: &AtomicBool) -> Result<()> {
    let pcm = lib.load_audio(&song.id)?;
    let r = engine.understand(models, Source::Pcm(&pcm), cancel)?;
    let q = &mut song.request;
    q.caption = r.caption;
    q.lyrics = r.lyrics;
    q.bpm = r.bpm;
    q.keyscale = r.keyscale;
    q.timesignature = r.timesignature;
    q.vocal_language = r.vocal_language;
    q.audio_codes = r.audio_codes;
    q.duration = pcm.seconds();
    q.synth_model = models.synth_model.clone();
    q.lm_model = models.lm_model.clone();
    q.vae = models.vae.clone();
    lib.save(song)
}

/// 直した結果を、元の曲の、直した所のバリアントにする。doc は作り始めたときと同じ長さであること。
pub fn land(doc: &Doc, out: &Output, splice: Option<Splice>, take: &Take, pick: bool) -> Doc {
    let mut base = doc.clone();
    if base.sections.is_empty() {
        base.sections = out.sections.clone();
    }
    let all = 0..base.len();
    let (mut new, r) = match splice {
        Some(s) => (s.apply(&base, &out.pcm), samples(s.start)..samples(s.end)),
        None => (base.replace(&all, &out.pcm, 0.0), all),
    };
    if !out.lines.is_empty() {
        new.lines = out.lines.clone();
    }
    let core = splice.map_or(r.clone(), |s| samples(s.core.0)..samples(s.core.1));
    let mut d = base.add_take(&r, &core, &new, take, pick);
    // 前後のなじませる分は、実際に変わった所までにする
    d.tighten();
    d
}

/// できた曲を一覧へ保存する。
pub fn store(lib: &Library, job: &Job, index: usize, out: Output, took: f32) -> Result<Song> {
    let r = &out.request;
    let base = if job.title.trim().is_empty() { auto_title(if job.request.caption.is_empty() { &r.caption } else { &job.request.caption }, &r.lyrics) } else { job.title.trim().to_string() };
    let title = if job.seeds.len() > 1 { format!("{base} #{}", index + 1) } else { base };
    let mut models = vec![r.synth_model.clone()];
    if job.think && lm_applies(&r.task_type) {
        models.push(r.lm_model.clone());
    }
    let song = Song {
        title,
        fresh: true,
        origin: job.origin.clone(),
        parent: job.source.as_ref().and_then(|s| s.song.clone()),
        lines: out.lines,
        sections: out.sections,
        score: out.score,
        models,
        took,
        prompt: job.request.caption.clone(),
        request: out.request,
        ..Default::default()
    };
    lib.add(song, &out.pcm, (!out.latent.is_empty()).then_some(&out.latent))
}

/// 曲を取り込む。
pub fn import(lib: &Library, path: &std::path::Path) -> Result<Song> {
    let pcm = Pcm::load(path)?;
    if pcm.seconds() < 0.1 {
        bail!("短すぎる音です");
    }
    let title = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    lib.add(Song { title, origin: "取り込み".into(), ..Default::default() }, &pcm, None)
}

/// 時刻付きの行と区間から、歌詞の全文を組み立てる。
pub fn lyrics_text(lines: &[Line], sections: &[Section]) -> String {
    let mut out = String::new();
    let mut k = 0;
    for l in lines {
        while k < sections.len() && sections[k].start <= l.start + 0.5 {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[{}]\n", sections[k].name));
            k += 1;
        }
        out.push_str(&l.text);
        out.push('\n');
    }
    for s in &sections[k..] {
        out.push_str(&format!("\n[{}]\n", s.name));
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 仕上げは音量をそろえて端を絞る() {
        let p: Pcm = vec![[0.5, -0.25]; 48000].into();
        let q = polish(&p, &Finish { normalize: Some(0.0), fade_in: 0.1, fade_out: 0.1, only: None });
        assert_eq!((q[0][0], q[24000][0], q[47999][0]), (0.0, 1.0, 0.0));
        assert!((q[2400][0] - 0.5).abs() < 0.01);
    }

    #[test]
    fn まとめて作るのは短く済む曲だけ() {
        assert_eq!((together(30.0, 8, 2), together(180.0, 8, 2), together(30.0, 60, 2), together(30.0, 8, 0)), (2, 1, 1, 1));
    }

    #[test]
    fn 範囲の外は無音にする() {
        let p: Pcm = vec![[0.5, 0.5]; 48000].into();
        let q = polish(&p, &Finish { normalize: None, only: Some((0.25, 0.5)), ..Default::default() });
        assert_eq!((q[0][0], q[18000][0], q[40000][0]), (0.0, 0.5, 0.0));
    }

    #[test]
    fn 総合点は無い項目を除いて重みづけする() {
        let v = serde_json::json!({"caption_pmi": 0.0, "bpm": 1.0});
        let s = total(&v, 0.1, None);
        assert!((s.total - (0.25 + 0.2) / 0.7).abs() < 1e-5 && s.lyrics.is_none());
    }

    #[test]
    fn 歌詞を時刻から組み立てられる() {
        let l = |t: &str, a| Line { text: t.into(), start: a, end: a + 1.0 };
        let s = |t: &str, a| Section { name: t.into(), start: a, end: a + 5.0 };
        let t = lyrics_text(&[l("a", 3.0), l("b", 4.0), l("c", 10.0)], &[s("Intro", 0.0), s("Verse", 2.0), s("Chorus", 9.0), s("Outro", 15.0)]);
        assert_eq!(t, "[Intro]\n\n[Verse]\na\nb\n\n[Chorus]\nc\n\n[Outro]");
    }
}
