//! 本物のエンジンとモデルを使う通し試験。時間と GPU を使うので普段は動かさない。
//!   KANADEIC_MODELS=<GGUF のフォルダ> cargo test -p kanadeic-core --test real -- --ignored --nocapture

use kanadeic_core::edit::{Doc, Take};
use kanadeic_core::engine::{Engine, EngineConfig, Source};
use kanadeic_core::form::{Form, Models, SourceSong, Task};
use kanadeic_core::generate::{self, Input, Job, Output};
use kanadeic_core::gpu::{detect, tier};
use kanadeic_core::models::scan;
use kanadeic_core::pcm::{Pcm, WavKind};
use kanadeic_core::request::Request;
use kanadeic_core::settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

const LYRICS: &str = "[Intro]\n\n[Verse]\n朝の光が窓を叩く\n新しい風が頬をなでる\n\n[Chorus]\n走り出せ 空の向こうへ\n歌声を乗せて どこまでも\n\n[Outro]";

/// 英訳と作詞に使うモデル(KANADEIC_WRITER で別の大きさも試せる)。
fn writer() -> String {
    std::env::var("KANADEIC_WRITER").unwrap_or_else(|_| kanadeic_core::gpu::text_file("12B"))
}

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
fn とても短い範囲も作り直せる() {
    let b = Bench::new();
    let src = made(&b);
    let pcm = src.pcm.clone();
    let doc = Doc::new(&pcm, vec![], vec![]);
    let models = Models { local: scan(Path::new(&std::env::var("KANADEIC_MODELS").unwrap())), tier: *tier(detect().as_ref(), ""), settings: Settings::default() };
    let loud = |v: &[[f32; 2]]| (v.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / v.len() as f32).sqrt();
    for latent in [true, false] {
        for (a, z) in [(20.0f32, 20.05f32), (25.01, 25.2), (30.0, 30.3)] {
            let input = Input { latent: src.latent.clone().filter(|_| latent), ..src.clone() };
            let song = SourceSong { input, request: b.req(&b.turbo), ..Default::default() };
            let form = Form { task: Task::Repaint, range: Some((a, z)), count: 1.0, seeds: "5".into(), ..Default::default() };
            let p = form.plan(&models, Some(&song), vec![], &Settings::default()).unwrap();
            let out = b.go("short", Job { align: false, score: false, ..p.job }).remove(0);
            let d = generate::land(&doc, &out, p.splice, &Take::default(), true);
            let new = d.render();
            let part = |x: f32, y: f32| {
                let r = (x * 48000.0) as usize..((y * 48000.0) as usize).min(pcm.len());
                let diff: Vec<[f32; 2]> = new[r.clone()].iter().zip(&pcm[r.clone()]).map(|(p, q)| [p[0] - q[0], p[1] - q[1]]).collect();
                loud(&diff) / loud(&pcm[r]).max(1e-6)
            };
            let bars: Vec<_> = d.spots.iter().flat_map(|s| s.bars()).map(|x| (x.start, x.end)).collect();
            println!("  潜在表現{latent} {a}〜{z}: 中の違い{:.2} 前{:.3} 後{:.3} 遠く{:.4} バー{bars:?}", part(a, z), part(a - 0.4, a - 0.05), part(z + 0.05, z + 0.4), part(1.0, a - 1.0));
            assert!(part(a, z) > 0.05 && part(1.0, a - 1.0) == 0.0);
        }
    }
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
fn 日本語の説明から英訳と作詞ができる() {
    let b = Bench::new();
    let (w, no) = (writer(), AtomicBool::new(false));
    let w = w.as_str();
    for (t, want) in [
        ("深夜のクラブで鳴る、重い低音のテクノ。だんだん盛り上がる", "techno"),
        ("和太鼓と三味線、尺八を重ねた勇ましい和風ロック", "shamisen"),
        ("J-POP, バラード, piano, 女性ボーカル", "ballad"),
        ("小さなバーのジャズトリオ。ウォーキングベースとブラシのドラム、気だるい歌", "jazz"),
        ("森の中で目を覚ますような、アンビエント。鳥の声と温かいパッド", "ambient"),
    ] {
        let at = Instant::now();
        let (p, bpm) = kanadeic_core::writer::to_prompt(&b.engine, w, t, &no).unwrap();
        println!("{t}\n  → {p} [{bpm}] {:.1}秒", at.elapsed().as_secs_f32());
        assert!(p.to_lowercase().contains(want), "{want} が抜けている");
        assert!((40..=220).contains(&bpm));
        assert!(want != "ballad" || bpm <= 95, "バラードなのに {bpm}");
        assert!(want != "techno" || (115..=150).contains(&bpm), "テクノなのに {bpm}");
    }
    for (idea, lang, sec) in [("真夜中の高速道路を走るシティポップ", "", 0.0), ("雨の日の失恋バラード", "ja", 60.0), ("朝のコーヒーのCMソング。30秒くらいで短く", "", 0.0), ("Punk rock about missing the last train", "", 0.0)] {
        let at = Instant::now();
        let l = kanadeic_core::writer::lyrics(&b.engine, w, idea, lang, if sec > 0.0 { sec } else { kanadeic_core::writer::asked(idea) }, 1, &no).unwrap();
        println!("--- {idea}: {} 行, 自動なら {} 秒, 書くのに {:.1}秒\n{l}\n", kanadeic_core::writer::count(&l), kanadeic_core::writer::span(&l, 0, ""), at.elapsed().as_secs_f32());
    }
}

/// writer::span の係数を決めるための測定。余裕のある長さで作り、1 行ごとの時間を出す。
#[test]
#[ignore]
fn 一行にかかる時間を測る() {
    let b = Bench::new();
    let only = std::env::var("KANADEIC_CASE").unwrap_or_default();
    let words = "[Verse]\n改札を抜けて 風が変わる\n知らない街の 匂いがした\n地図は閉じたまま 歩き出そう\n靴ひもをひとつ 結び直して\n\n[Chorus]\n走れ 走れ 朝の光へ\n昨日の涙は 置いていこう\n走れ 走れ 声が枯れても\n新しい歌が 待っている";
    for bpm in [72, 95, 120, 150, 175].into_iter().filter(|b| only.is_empty() || only.split(',').any(|o| o == b.to_string())) {
        let mut r = b.req(&b.turbo);
        (r.caption, r.lyrics, r.bpm, r.duration) = ("J-pop song with bright band sound, female vocal".into(), words.into(), bpm, 90.0);
        for o in b.go(&format!("pace-{bpm}"), Job { request: r, seeds: vec![1, 2], max_batch: 2, ..Default::default() }) {
            let t: Vec<String> = o.lines.iter().map(|l| format!("{:.1}-{:.1}{}", l.start, l.end, if l.sung() { "" } else { "×" })).collect();
            println!("BPM {bpm}: {}", t.join("  "));
        }
    }
}

/// 長さを自動にして、書いた歌詞がすべて歌われるか。
#[test]
#[ignore]
fn 自動の長さで歌詞を全部歌う() {
    let b = Bench::new();
    let short = "[Verse]\n改札を抜けて 風が変わる\n知らない街の 匂いがした\n地図は閉じたまま 歩き出そう\n靴ひもをひとつ 結び直して\n\n[Chorus]\n走れ 走れ 朝の光へ\n昨日の涙は 置いていこう\n走れ 走れ 声が枯れても\n新しい歌が 待っている";
    let long = format!("{short}\n\n[Verse 2]\n古い手紙を 読み返して\nあの日の約束 思い出した\n遠回りしても 構わないさ\n空はどこまでも 続いている\n\n[Chorus]\n走れ 走れ 朝の光へ\n昨日の涙は 置いていこう\n走れ 走れ 声が枯れても\n新しい歌が 待っている\n\n[Bridge]\n立ち止まる夜も あるけれど\n君の言葉が 灯りになる\n\n[Chorus]\n走れ 走れ 明日の先へ\n終わらない夢を 抱きしめて");
    let en = "[Verse]\nStreetlights hum a tired tune\nCoffee cold beneath the moon\nI keep your letter in my coat\nEvery word a paper boat\n\n[Chorus]\nSo sail me home, sail me home\nThrough the static and the foam\nIf the morning finds me slow\nSail me home before I go";
    // (名前, 説明, 歌詞, BPM)
    let cases = [
        ("auto-short", "J-pop rock with bright guitars, female vocal", short.to_string(), 140),
        ("auto-long", "J-pop rock with bright guitars, female vocal", long, 140),
        ("auto-ballad", "Slow piano ballad, male vocal, strings", short.to_string(), 72),
        ("auto-en", "Indie folk with acoustic guitar, soft male vocal", en.to_string(), 0),
        ("auto-all", "夏祭りの帰り道、少し切ない歌もの。花火、女性ボーカル", String::new(), 0),
    ];
    let only = std::env::var("KANADEIC_CASE").unwrap_or_default();
    let mut bad = vec![];
    for (name, caption, lyrics, bpm) in cases.into_iter().filter(|c| c.0.contains(&only)) {
        let mut r = b.req(&b.turbo);
        (r.caption, r.lyrics, r.bpm, r.duration) = (caption.into(), lyrics, bpm, 0.0);
        r.vocal_language.clear();
        let at = Instant::now();
        let o = b.go(name, Job { request: r, seeds: vec![1, 2], writer: Some(writer()), max_batch: 2, ..Default::default() });
        for o in &o {
            let miss = generate::missed(&o.lines);
            let end = o.lines.last().map_or(0.0, |l| l.end);
            println!("{name}: {} 行中 {} 行を歌わず / 長さ {:.0} 秒 / 最初の行 {:.1} 秒 / 最後の行の終わり {end:.1} 秒 / BPM {} / ここまで {:.0} 秒", o.lines.len(), miss, o.pcm.seconds(), o.lines[0].start, o.request.bpm, at.elapsed().as_secs_f32());
            if miss > 0 {
                bad.push(format!("{name}: {:?}", o.lines.iter().filter(|l| !l.sung()).map(|l| &l.text).collect::<Vec<_>>()));
            }
        }
        if name == "auto-all" {
            println!("{}", o[0].request.lyrics);
            assert_eq!(o[0].request.vocal_language, "ja");
        }
    }
    for l in b.engine.log_tail(100000).iter().filter(|l| l.contains("作り直し") || l.contains("長さを")) {
        println!("  {l}");
    }
    assert!(bad.is_empty(), "歌い残し: {bad:#?}");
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

#[test]
#[ignore]
fn 音声コードに変えて読み取りと作曲ができる() {
    let b = Bench::new();
    let cancel = AtomicBool::new(false);
    let src = made(&b);
    let models = b.req(&b.turbo);
    let codes = b.engine.encode(&models, Source::Pcm(&src.pcm), &cancel).unwrap();
    let n = codes.split(',').count();
    // 1 秒につき 5 個
    assert!((n as f32 / 5.0 - src.pcm.seconds()).abs() < 1.5, "{n} 個 / {} 秒", src.pcm.seconds());
    let read = b.engine.understand(&Request { audio_codes: codes.clone(), ..models.clone() }, Source::None, &cancel).unwrap();
    println!("説明: {}\n歌詞: {}", read.caption, read.lyrics);
    assert!(!read.caption.is_empty());
    let r = Request { audio_codes: codes, caption: "orchestral version, strings".into(), ..models };
    let v = b.go("codes", Job { request: r, seeds: vec![5], ..Default::default() });
    assert!(v[0].pcm.seconds() > 30.0);
}
