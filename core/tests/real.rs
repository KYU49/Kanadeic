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
                adapters: std::env::var("KANADEIC_ADAPTERS").map(PathBuf::from).unwrap_or_else(|_| out.join("adapters")),
                device: String::new(),
                keep_loaded: std::env::var("KANADEIC_KEEP").is_ok(),
                vae_chunk: 0,
                max_batch: 2,
            })
            .unwrap();
        let n = |s: &str| format!("acestep-v15-xl-{s}-Q8_0.gguf");
        Self { engine, out, turbo: n("turbo"), base: "acestep-v15-base-Q8_0.gguf".into(), sft: n("sft"), lm: "acestep-5Hz-lm-4B-Q8_0.gguf".into() }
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

/// 120 Hz より下の音が占める割合。歌声だけならほとんど無い。
fn low_share(p: &Pcm) -> f32 {
    let k = 1.0 - (-2.0 * std::f32::consts::PI * 120.0 / 48000.0).exp();
    let (mut a, mut b, mut low, mut all) = (0f32, 0f32, 0f32, 0f32);
    for &[x, _] in p.iter() {
        a += k * (x - a);
        b += k * (a - b);
        low += b * b;
        all += x * x;
    }
    low / all.max(1e-9)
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
    let mix = b.go("acapella-mix", Job { request: b.req(&b.turbo), seeds: vec![43], ..Default::default() });
    let a = b.go("acapella", Job { request: b.req(&b.turbo), vocals_only: Some(b.base.clone()), seeds: vec![43], ..Default::default() });
    b.hear("acapella", &a[0].pcm);
    let (m, v) = (low_share(&mix[0].pcm), low_share(&a[0].pcm));
    println!("  低音の割合 {:.0}% → {:.0}%", m * 100.0, v * 100.0);
    assert!(v < m * 0.3, "伴奏が残っている");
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

#[test]
#[ignore]
fn 日本語の説明から英訳と作詞をして歌ものを作れる() {
    let b = Bench::new();
    let (w, no) = ("Qwen3-4B-Q4_K_M.gguf", AtomicBool::new(false));
    for (t, want) in [
        ("深夜のクラブで鳴る、重い低音のテクノ。だんだん盛り上がる", "techno"),
        ("和太鼓と三味線、尺八を重ねた勇ましい和風ロック", "shamisen"),
        ("J-POP, バラード, piano, 女性ボーカル", "ballad"),
        ("小さなバーのジャズトリオ。ウォーキングベースとブラシのドラム、気だるい歌", "jazz"),
        ("森の中で目を覚ますような、アンビエント。鳥の声と温かいパッド", "ambient"),
    ] {
        let (p, bpm) = kanadeic_core::writer::to_prompt(&b.engine, w, t, &no).unwrap();
        println!("{t}\n  → {p} [{bpm}]");
        assert!(p.to_lowercase().contains(want), "{want} が抜けている");
        assert!((40..=220).contains(&bpm));
        assert!(want != "ballad" || bpm <= 95, "バラードなのに {bpm}");
        assert!(want != "techno" || (115..=150).contains(&bpm), "テクノなのに {bpm}");
    }
    let mut r = b.req(&b.turbo);
    r.caption = "夏祭りの帰り道、少し切ない歌もの。花火、女性ボーカル".into();
    r.lyrics.clear();
    r.vocal_language.clear();
    let o = b.go("writer", Job { request: r, seeds: vec![1], writer: Some(w.into()), max_batch: 1, ..Default::default() });
    println!("{}", o[0].request.lyrics);
    assert_eq!(o[0].request.vocal_language, "ja");
    assert!(o[0].lines.len() >= 3 && !o[0].sections.is_empty());
}

/// KANADEIC_ADAPTERS に、2B 版 turbo で学習したアダプターを入れておく。
#[test]
#[ignore]
fn 学習したアダプターが音に効く() {
    let b = Bench::new();
    let dir = PathBuf::from(std::env::var("KANADEIC_ADAPTERS").expect("KANADEIC_ADAPTERS を指定してください"));
    let make = |name: &str, adapter: &str, scale: f32| {
        let mut r = b.req("acestep-v15-turbo-Q8_0.gguf");
        r.duration = 20.0;
        r.adapter = adapter.into();
        r.adapter_scale = scale;
        // 設計図の違いに惑わされないよう、LM は使わない
        b.go(name, Job { request: r, seeds: vec![7], think: false, max_batch: 1, ..Default::default() }).remove(0).pcm
    };
    let plain = make("adapter-none", "", 1.0);
    for a in kanadeic_core::train::adapters(&dir) {
        assert_eq!(kanadeic_core::train::adapter_is_xl(&dir, &a), Some(false), "{a}");
        let p = make(&format!("adapter-{a}"), &a, 1.0);
        let d: f32 = plain.iter().zip(p.iter()).map(|(x, y)| (x[0] - y[0]).abs()).sum::<f32>() / plain.len() as f32;
        println!("{a}: 付けないときとの差 {d:.5}、最大音量 {:.2}", p.peak());
        assert!(d > 1e-4, "{a} が効いていない");
        assert!(p.peak() > 0.05);
    }
}

/// 前奏を短くする書き方を比べる。
#[test]
#[ignore]
fn 前奏の比較() {
    let b = Bench::new();
    let cap = "City pop with a cool, late-night highway mood. Smooth synths, slap bass and a steady groove. A female vocal leads.";
    let ly = "[Verse]\n夜の風が走る道を\nメロディが冷たい\n街の灯りが流れて\nリズムは電気のように\n\n[Pre-Chorus]\n流れ続けている\n都市の息が鼓動を\n\n[Chorus]\n夜の高速路に\n君が映る\n電波と風が交わる\n冷たいメロディ";
    let v: Vec<(&str, String, String)> = vec![
        ("そのまま", cap.into(), ly.into()),
        ("短い前奏の見出し", cap.into(), format!("[Intro - short]\n\n{ly}")),
        ("説明で頼む", format!("{cap} The vocal enters right away after a very short intro."), ly.into()),
        ("見出しと説明", format!("{cap} The vocal enters right away after a very short intro."), format!("[Intro - short]\n\n{ly}")),
    ];
    // 時間がかかるので、KANADEIC_ONLY で 1 つだけ試せるようにする
    let only = std::env::var("KANADEIC_ONLY").unwrap_or_default();
    for (name, c, l) in v.into_iter().filter(|v| v.0.contains(&only)) {
        let mut r = b.req(&b.turbo);
        (r.caption, r.lyrics, r.duration, r.bpm) = (c, l, 60.0, 108);
        for o in b.go("intro", Job { request: r, seeds: vec![1, 2, 3], max_batch: 2, ..Default::default() }) {
            let sung = o.lines.iter().filter(|l| l.sung()).count();
            let at: Vec<String> = o.lines.iter().map(|l| format!("{:.0}-{:.0}", l.start, l.end)).collect();
            println!("＞{name}: 歌われた行 {sung}/{} {}", o.lines.len(), at.join(" "));
        }
    }
}
