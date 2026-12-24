//! 本物のエンジンとモデルを使う通し試験。時間と GPU を使うので普段は動かさない。
//!   KANADEIC_MODELS=<GGUF のフォルダ> cargo test -p kanadeic-core --test real -- --ignored --nocapture

use kanadeic_core::engine::{Engine, EngineConfig, Source};
use kanadeic_core::generate::{self, Input, Job, Output};
use kanadeic_core::pcm::{Pcm, WavKind};
use kanadeic_core::request::Request;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const LYRICS: &str = "[Intro]\n\n[Verse]\n朝の光が窓を叩く\n新しい風が頬をなでる\n\n[Chorus]\n走り出せ 空の向こうへ\n歌声を乗せて どこまでも\n\n[Outro]";

struct Bench {
    engine: Engine,
    out: PathBuf,
    turbo: String,
    base: String,
    sft: String,
    lm: String,
}

impl Bench {
    fn new() -> Self {
        let engine = Engine::new();
        let bin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/bin");
        let out = PathBuf::from(std::env::var("KANADEIC_OUT").unwrap_or_else(|_| std::env::temp_dir().join("kanadeic-real").to_string_lossy().into()));
        std::fs::create_dir_all(&out).unwrap();
        engine
            .ensure(&EngineConfig {
                dir: bin.canonicalize().unwrap(),
                models: std::env::var("KANADEIC_MODELS").expect("KANADEIC_MODELS を指定してください").into(),
                adapters: out.join("adapters"),
                device: String::new(),
                keep_loaded: false,
                vae_chunk: 0,
                max_batch: 2,
            })
            .unwrap();
        let n = |s: &str| format!("acestep-v15-xl-{s}-Q8_0.gguf");
        Self { engine, out, turbo: n("turbo"), base: n("base"), sft: n("sft"), lm: "acestep-5Hz-lm-4B-Q8_0.gguf".into() }
    }

    fn req(&self, model: &str) -> Request {
        Request {
            caption: "明るいJ-POP, 女性ボーカル, アコースティックギター, ピアノ, bright j-pop, female vocal".into(),
            lyrics: LYRICS.into(),
            vocal_language: "ja".into(),
            duration: 40.0,
            synth_model: model.into(),
            lm_model: self.lm.clone(),
            vae: "vae-BF16.gguf".into(),
            ..Default::default()
        }
    }

    fn go(&self, name: &str, job: Job) -> Vec<Output> {
        let t = Instant::now();
        let mut v = vec![];
        generate::run(&self.engine, &job, &AtomicBool::new(false), |_, o| {
            v.push(o);
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{name}: {e:#}"));
        for (i, o) in v.iter().enumerate() {
            let rms = (o.pcm.iter().map(|f| f[0] * f[0]).sum::<f32>() / o.pcm.len() as f32).sqrt();
            println!(
                "{name}[{i}] {:.1}秒の処理 長さ{:.1} 実効値{rms:.3} 行{} 区間{:?} 点{:?}",
                t.elapsed().as_secs_f32(),
                o.pcm.seconds(),
                o.lines.len(),
                o.sections.iter().map(|s| format!("{}@{:.1}", s.name, s.start)).collect::<Vec<_>>(),
                o.score.as_ref().map(|s| (s.total, s.lyrics, s.alignment)),
            );
            std::fs::write(self.out.join(format!("{name}_{i}.wav")), o.pcm.to_wav(WavKind::I16).unwrap()).unwrap();
            assert!(rms > 0.003, "{name}: 無音");
        }
        v
    }

    fn hear(&self, name: &str, p: &Pcm) {
        let q = Request { bpm: 0, ..self.req(&self.turbo) };
        let r = self.engine.understand(&q, Source::Pcm(p), &AtomicBool::new(false)).unwrap();
        println!("  聴き取り {name}: bpm{} {} | {} | {}", r.bpm, r.keyscale, r.caption.chars().take(150).collect::<String>(), r.lyrics.replace('\n', " / "));
    }
}

#[test]
#[ignore]
fn 生成と採点と聴き取り() {
    let b = Bench::new();
    let v = b.go("gen", Job { request: b.req(&b.turbo), seeds: vec![11, 12], max_batch: 2, score: true, ..Default::default() });
    for l in &v[0].lines {
        println!("  {:.2}-{:.2} {}", l.start, l.end, l.text);
    }
    assert!(v[0].lines.len() == 4 && v[0].sections.len() >= 3);
    b.hear("gen", &v[0].pcm);
    std::fs::write(b.out.join("gen.lat"), &v[0].latent).unwrap();
    let no = AtomicBool::new(false);
    let r = Request { lm_mode: "inspire".into(), caption: "夏の終わりの切ない歌".into(), lyrics: String::new(), vocal_language: "ja".into(), ..b.req(&b.turbo) };
    let r = b.engine.lm(&[r], &no).unwrap().remove(0);
    println!("  おまかせ: {} / {}秒 bpm{} / {}", r.caption, r.duration, r.bpm, r.lyrics.replace('\n', " / "));
    assert!(!r.lyrics.is_empty() && r.audio_codes.is_empty());
    let r = Request { lm_mode: "format".into(), caption: "ロック".into(), ..b.req(&b.turbo) };
    let r = b.engine.lm(&[r], &no).unwrap().remove(0);
    println!("  整え: {} / {}", r.caption, r.lyrics.replace('\n', " / "));
}

fn made(b: &Bench) -> Input {
    let lat = std::fs::read(b.out.join("gen.lat")).expect("先に 生成と採点と聴き取り を動かしてください");
    Input { pcm: Pcm::load(&b.out.join("gen_0.wav")).unwrap(), latent: Some(lat), song: None }
}

#[test]
#[ignore]
fn 元の音を使う機能() {
    let b = Bench::new();
    let src = made(&b);
    let job = |task: &str, r: Request| Job { request: Request { task_type: task.into(), ..r }, source: Some(src.clone()), seeds: vec![21], ..Default::default() };
    let rock = "激しいロック, 男性ボーカル, 歪んだギター, heavy rock, male vocal";
    let t = b.req(&b.turbo);
    b.go("cover", job("cover", Request { caption: rock.into(), audio_cover_strength: 0.8, ..t.clone() }));
    let r = b.go("remix", Job { references: vec![src.pcm.clone()], ..job("cover-nofsq", Request { caption: rock.into(), cover_noise_strength: 0.2, ..t.clone() }) });
    b.hear("remix", &r[0].pcm);
    let new = LYRICS.replace("走り出せ 空の向こうへ", "踊り出せ 星の彼方へ");
    let mut q = Request { lyrics: new, repainting_start: 18.0, repainting_end: 28.0, ..t.clone() };
    q.set_repaint_mode("balanced", 0.5);
    let r = b.go("repaint", job("repaint", q));
    b.hear("repaint", &r[0].pcm);
    b.go("extend", job("repaint", Request { repainting_start: 40.0, repainting_end: 60.0, ..t }));
}

#[test]
#[ignore]
fn 基本モデルの機能() {
    let b = Bench::new();
    let src = made(&b);
    let q = |task: &str, track: &str| Request { task_type: task.into(), track: track.into(), inference_steps: 32, guidance_scale: 7.0, ..b.req(&b.base) };
    let job = |r: Request| Job { request: r, source: Some(src.clone()), seeds: vec![31], align: false, ..Default::default() };
    let v = b.go("vocals", job(q("extract", "vocals"))).remove(0);
    b.hear("vocals", &v.pcm);
    let d = b.go("drums", job(q("extract", "drums"))).remove(0);
    b.hear("drums", &d.pcm);
    let c = Input { pcm: v.pcm.clone(), latent: None, song: None };
    let c = b.go("complete", Job { source: Some(c), ..job(q("complete", "drums | bass | guitar | keyboard")) }).remove(0);
    b.hear("complete", &c.pcm);
    b.go("lego", job(q("lego", "strings")));
}

#[test]
#[ignore]
fn 高品質モデルの機能() {
    let b = Bench::new();
    let src = made(&b);
    b.go("sft", Job { request: Request { inference_steps: 50, guidance_scale: 7.0, dit_negative_prompt: "low quality, noise".into(), ..b.req(&b.sft) }, seeds: vec![41], ..Default::default() });
    let e = Request {
        task_type: "flow-edit".into(),
        caption: "ジャズ, 女性ボーカル, サックス, スウィング, jazz".into(),
        source_caption: b.req("").caption,
        source_lyrics: LYRICS.into(),
        inference_steps: 40,
        edit_n_max: 0.8,
        ..b.req(&b.sft)
    };
    b.go("flowedit", Job { request: e, source: Some(src), seeds: vec![42], ..Default::default() });
    let a = b.go("acapella", Job { request: b.req(&b.turbo), vocals_only: Some(b.base.clone()), seeds: vec![43], ..Default::default() });
    b.hear("acapella", &a[0].pcm);
}

#[test]
#[ignore]
fn 途中で止められる() {
    let b = Bench::new();
    let c = std::sync::Arc::new(AtomicBool::new(false));
    let d = c.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(4));
        d.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let t = Instant::now();
    let r = generate::run(&b.engine, &Job { request: Request { duration: 180.0, ..b.req(&b.turbo) }, ..Default::default() }, &c, |_, _| Ok(()));
    println!("中止 {:.1}秒 {:?}", t.elapsed().as_secs_f32(), r.as_ref().err().map(|e| e.to_string()));
    assert!(r.is_err() && t.elapsed().as_secs() < 15);
}
