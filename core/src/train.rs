//! LoRA / LoKr の学習。計算は公式の ACE-Step-1.5(Python)に任せ、ここでは
//! データの用意・起動・進み具合の読み取り・結果の取り込みを行う。

use crate::engine::Tied;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// 学習に使う 1 曲。項目名は公式のデータセット形式に合わせる。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Sample {
    pub audio_path: String,
    pub filename: String,
    pub caption: String,
    pub genre: String,
    pub lyrics: String,
    pub raw_lyrics: String,
    pub formatted_lyrics: String,
    pub bpm: Option<i32>,
    pub keyscale: String,
    pub timesignature: String,
    pub duration: u32,
    pub language: String,
    pub is_instrumental: bool,
    pub custom_tag: String,
    pub labeled: bool,
    pub prompt_override: Option<String>,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            audio_path: String::new(),
            filename: String::new(),
            caption: String::new(),
            genre: String::new(),
            lyrics: "[Instrumental]".into(),
            raw_lyrics: String::new(),
            formatted_lyrics: String::new(),
            bpm: None,
            keyscale: String::new(),
            timesignature: String::new(),
            duration: 0,
            language: "unknown".into(),
            is_instrumental: true,
            custom_tag: String::new(),
            labeled: false,
            prompt_override: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Meta {
    pub name: String,
    pub custom_tag: String,
    pub tag_position: String,
    pub num_samples: usize,
    pub all_instrumental: bool,
    pub genre_ratio: u32,
}

impl Default for Meta {
    fn default() -> Self {
        Self { name: "my_lora".into(), custom_tag: String::new(), tag_position: "prepend".into(), num_samples: 0, all_instrumental: false, genre_ratio: 0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Dataset {
    pub metadata: Meta,
    pub samples: Vec<Sample>,
}

const AUDIO_EXT: [&str; 6] = ["wav", "mp3", "flac", "ogg", "opus", "m4a"];

impl Dataset {
    /// フォルダの中の音を集める。同名の .lyrics.txt / .txt は歌詞、.caption.txt は説明文、
    /// .json は公式と同じ項目として読む。
    pub fn scan(&mut self, dir: &Path) -> Result<usize> {
        let mut files = vec![];
        walk(dir, 0, &mut files);
        files.sort();
        let before = self.samples.len();
        for f in files {
            let path = f.to_string_lossy().to_string();
            if self.samples.iter().any(|s| s.audio_path == path) {
                continue;
            }
            let read = |ext: &str| std::fs::read_to_string(f.with_extension(ext)).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
            let lyrics = read("lyrics.txt").or_else(|| read("txt"));
            let mut s: Sample = read("json").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
            if let Some(l) = lyrics {
                s.raw_lyrics = l.clone();
                s.is_instrumental = l == "[Instrumental]";
                s.lyrics = l;
            }
            if let Some(c) = read("caption.txt") {
                s.caption = c;
            }
            s.labeled = !s.caption.is_empty();
            s.filename = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            s.audio_path = path;
            self.samples.push(s);
        }
        Ok(self.samples.len() - before)
    }

    pub fn load(path: &Path) -> Result<Self> {
        serde_json::from_slice(&std::fs::read(path)?).context("データセットとして読めません")
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut d = self.clone();
        d.metadata.num_samples = d.samples.len();
        d.metadata.all_instrumental = d.samples.iter().all(|s| s.is_instrumental);
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        Ok(crate::write_atomic(path, &serde_json::to_vec_pretty(&d)?)?)
    }
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() && depth < 6 {
            walk(&p, depth + 1, out);
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| AUDIO_EXT.contains(&x.to_lowercase().as_str())) {
            out.push(p);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Params {
    /// turbo / base / sft / xl_turbo / xl_base / xl_sft
    pub variant: String,
    pub lokr: bool,
    pub rank: u32,
    pub alpha: u32,
    pub dropout: f32,
    pub lr: f32,
    pub epochs: u32,
    pub batch: u32,
    pub accumulation: u32,
    pub warmup: u32,
    pub weight_decay: f32,
    pub max_grad_norm: f32,
    pub save_every: u32,
    pub seed: u32,
    pub cfg_ratio: f32,
    pub optimizer: String,
    pub scheduler: String,
    pub checkpointing: bool,
    pub offload: bool,
    pub max_duration: u32,
    pub resume: String,
    pub lokr_factor: i32,
    pub lokr_decompose_both: bool,
    pub lokr_tucker: bool,
    pub lokr_scalar: bool,
    pub lokr_dora: bool,
    /// 教材を LoKr 用に変換する(曲の音そのものも手がかりに入れる)
    pub lokr_source: bool,
    /// LoRA に添えて記録するシフト。0 = モデルに合わせる
    pub shift: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            variant: "turbo".into(),
            lokr: false,
            rank: 32,
            alpha: 64,
            dropout: 0.1,
            lr: 1e-4,
            epochs: 100,
            batch: 1,
            accumulation: 4,
            warmup: 100,
            weight_decay: 0.01,
            max_grad_norm: 1.0,
            save_every: 10,
            seed: 42,
            cfg_ratio: 0.15,
            optimizer: "adamw".into(),
            scheduler: "cosine".into(),
            checkpointing: true,
            offload: true,
            max_duration: 240,
            resume: String::new(),
            lokr_factor: -1,
            lokr_decompose_both: false,
            lokr_tucker: false,
            lokr_scalar: false,
            lokr_dora: false,
            lokr_source: false,
            shift: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub running: bool,
    pub stage: String,
    pub epoch: u32,
    pub epochs: u32,
    pub losses: Vec<(u32, f32)>,
    pub log: Vec<String>,
    pub error: Option<String>,
    /// できあがったアダプターの名前
    pub done: Option<String>,
}

#[derive(Clone, Default)]
pub struct Trainer {
    status: Arc<Mutex<Status>>,
    cancel: Arc<AtomicBool>,
}

fn python(root: &Path) -> PathBuf {
    if cfg!(windows) { root.join(".venv/Scripts/python.exe") } else { root.join(".venv/bin/python") }
}

/// 変換後のデータは音のファイル名で保存されるので、同じ名前があると上書きされてしまう。
/// 重なる曲は、番号を付けた写しを作ってそちらを使う。
fn unique_names(d: &mut Dataset, dir: &Path) -> Result<()> {
    let stem = |p: &str| Path::new(p).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    let names: Vec<String> = d.samples.iter().map(|s| stem(&s.audio_path)).collect();
    for (i, s) in d.samples.iter_mut().enumerate() {
        if names.iter().filter(|n| **n == names[i]).count() < 2 {
            continue;
        }
        std::fs::create_dir_all(dir)?;
        let src = PathBuf::from(&s.audio_path);
        let ext = src.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|| "wav".into());
        let dst = dir.join(format!("song-{:03}.{ext}", i + 1));
        std::fs::copy(&src, &dst).with_context(|| format!("曲の音が見つかりません: {}", src.display()))?;
        s.filename = dst.file_name().unwrap_or_default().to_string_lossy().into_owned();
        s.audio_path = dst.display().to_string();
    }
    Ok(())
}

/// 端末の色指定(ESC [ … 英字)を取り除く。
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            it.by_ref().find(|c| c.is_ascii_alphabetic());
        } else {
            out.push(c);
        }
    }
    out
}

/// 公式の一式が使える状態か。
pub fn is_ready(root: &Path) -> bool {
    root.join("train.py").is_file() && python(root).is_file()
}

/// 学習元モデルのフォルダ名。
pub fn variant_dir(v: &str) -> String {
    format!("acestep-v15-{}", v.replace('_', "-"))
}

pub fn has_checkpoint(root: &Path, variant: &str) -> bool {
    let c = root.join("checkpoints");
    let full = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().any(|e| e.path().extension().is_some_and(|x| x == "safetensors"));
    full(c.join(variant_dir(variant))) && full(c.join("vae")) && full(c.join("Qwen3-Embedding-0.6B"))
}

impl Trainer {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
    }

    fn begin(&self, work: impl FnOnce(&Trainer) -> Result<Option<String>> + Send + 'static) -> Result<()> {
        {
            let mut s = self.status.lock().unwrap();
            if s.running {
                bail!("別の作業が動いています");
            }
            *s = Status { running: true, stage: "準備中".into(), ..Default::default() };
        }
        self.cancel.store(false, Ordering::Relaxed);
        let me = self.clone();
        std::thread::spawn(move || {
            let r = work(&me);
            me.set(|s| {
                s.running = false;
                match r {
                    Ok(d) => {
                        s.done = d;
                        s.stage = "完了".into();
                    }
                    Err(e) => {
                        s.stage = "止まりました".into();
                        s.error = Some(format!("{e:#}"));
                    }
                }
            });
        });
        Ok(())
    }

    fn exec(&self, mut cmd: std::process::Command, what: &str) -> Result<()> {
        self.set(|s| {
            s.stage = what.into();
            s.log.push(format!("── {what}"));
        });
        // 標準出力と標準エラーを 1 本にまとめて順に読む
        let (r, w) = std::io::pipe()?;
        cmd.stdin(Stdio::null()).stdout(w.try_clone()?).stderr(w);
        cmd.env("PYTHONUTF8", "1").env("PYTHONUNBUFFERED", "1").env("NO_COLOR", "1");
        let mut child = Tied::new(cmd.spawn().with_context(|| format!("起動できません: {:?}", cmd.get_program()))?);
        drop(cmd); // 書き込み側を閉じ、子の終わりで読み取りが終わるようにする
        let me = self.clone();
        let reader = std::thread::spawn(move || {
            let mut r = BufReader::new(r);
            let mut raw = vec![];
            while r.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&raw).to_string();
                raw.clear();
                // 進捗棒は \r で上書きされるので最後だけ見る
                let line = plain(text.trim_end().rsplit('\r').next().unwrap_or(""));
                if line.trim().is_empty() {
                    continue;
                }
                me.set(|s| {
                    read_line(s, &line);
                    s.log.push(line);
                    if s.log.len() > 3000 {
                        s.log.drain(..500);
                    }
                });
            }
        });
        let status = loop {
            if self.cancel.load(Ordering::Relaxed) {
                let _ = child.child.kill();
                let _ = child.child.wait();
                bail!("中止しました");
            }
            if let Some(s) = child.child.try_wait()? {
                break s;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        // 孫が出力を握ったまま残ることがあるので、読み終わりは待ちすぎない
        for _ in 0..30 {
            if reader.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if !status.success() {
            let s = self.status();
            let last = s.log.iter().rev().find(|l| l.contains("Error") || l.contains("[FAIL]")).or(s.log.last()).cloned();
            bail!("{what}に失敗しました: {}", last.unwrap_or_default());
        }
        if let Some(f) = self.status().log.iter().rev().take(60).find(|l| l.contains("[FAIL]")) {
            bail!("{what}に失敗しました: {f}");
        }
        Ok(())
    }

    /// 公式の一式(Python 環境ごと)を用意する。
    pub fn setup(&self, root: PathBuf) -> Result<()> {
        self.begin(move |t| {
            if !root.join("train.py").is_file() {
                if std::fs::read_dir(&root).is_ok_and(|mut d| d.next().is_some()) {
                    bail!("空でないフォルダです。別の場所を選んでください: {}", root.display());
                }
                let mut c = crate::quiet_command("git");
                c.args(["clone", "--depth", "1", "https://github.com/ace-step/ACE-Step-1.5.git"]).arg(&root);
                t.exec(c, "公式ツールをダウンロード")?;
            }
            let mut c = crate::quiet_command("uv");
            c.arg("sync").current_dir(&root);
            t.exec(c, "Python 環境の用意")?;
            Ok(None)
        })
    }

    pub fn download(&self, root: PathBuf, variant: String) -> Result<()> {
        self.begin(move |t| {
            t.fetch(&root, &variant)?;
            Ok(None)
        })
    }

    fn fetch(&self, root: &Path, variant: &str) -> Result<()> {
        if has_checkpoint(root, variant) {
            return Ok(());
        }
        let py = |args: &[&str]| {
            let mut c = crate::quiet_command(python(root));
            c.args(["-m", "acestep.model_downloader"]).args(args).current_dir(root);
            c
        };
        if !has_checkpoint(root, "turbo") {
            self.exec(py(&[]), "学習用の基本モデルをダウンロード")?;
        }
        if variant != "turbo" {
            self.exec(py(&["--model", &variant_dir(variant), "--skip-main"]), "学習用モデルをダウンロード")?;
        }
        Ok(())
    }

    /// 前処理から学習、アダプターの取り込みまでを続けて行う。
    pub fn start(&self, root: PathBuf, work: PathBuf, adapters: PathBuf, data: Dataset, p: Params, reuse: bool) -> Result<()> {
        if !is_ready(&root) {
            bail!("学習の準備ができていません");
        }
        if data.samples.is_empty() {
            bail!("学習に使う曲がありません");
        }
        let name = crate::export::safe_name(&data.metadata.name);
        self.begin(move |t| {
            t.set(|s| s.epochs = p.epochs);
            t.fetch(&root, &p.variant)?;
            let dir = work.join(&name);
            // 変換のしかたが違う教材は混ぜられないので、置き場所を分ける
            let special = p.lokr && p.lokr_source;
            let (json, tensors, out) = (dir.join("dataset.json"), dir.join(format!("tensors-{}{}", p.variant, if special { "-lokr" } else { "" })), dir.join("output"));
            let mut data = data;
            unique_names(&mut data, &dir.join("audio"))?;
            data.save(&json)?;
            let common = |c: &mut std::process::Command| {
                // 公式の学習は、実行した場所より外のファイルを受け付けない決まりなので、この学習のフォルダで動かす
                c.args(["--plain", "--yes", "fixed", "--checkpoint-dir"]).arg(root.join("checkpoints"));
                c.args(["--model-variant", &p.variant]).current_dir(&dir);
            };
            let ready = std::fs::read_dir(&tensors).into_iter().flatten().flatten().any(|e| is_tensor(&e.path()));
            if !(reuse && ready) {
                // 古いデータが混ざらないよう、自分で作った .pt だけを消してから作り直す
                for e in std::fs::read_dir(&tensors).into_iter().flatten().flatten() {
                    if e.path().extension().is_some_and(|x| x == "pt") {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
                let mut c = crate::quiet_command(python(&root));
                if special {
                    let script = dir.join("lokr_preprocess.py");
                    std::fs::write(&script, include_str!("lokr_preprocess.py"))?;
                    c.arg(script).arg(&root);
                } else {
                    c.arg(root.join("train.py"));
                }
                common(&mut c);
                c.arg("--preprocess").arg("--dataset-json").arg(&json).arg("--tensor-output").arg(&tensors);
                // 変換だけのときも、この 2 つは必須になっている
                c.arg("--dataset-dir").arg(&tensors).arg("--output-dir").arg(&out);
                c.args(["--max-duration", &p.max_duration.to_string()]);
                t.exec(c, "曲を学習用に変換")?;
            }
            let turbo = p.variant.ends_with("turbo");
            let mut c = crate::quiet_command(python(&root));
            c.arg(root.join("train.py"));
            common(&mut c);
            c.arg("--dataset-dir").arg(&tensors).arg("--output-dir").arg(&out);
            let mut a = |k: &str, v: String| {
                c.arg(k).arg(v);
            };
            // prodigy は学習率を自分で決めるので、公式の指示どおり 1.0 を渡す
            let auto = p.optimizer == "prodigy";
            a("--lr", if auto { 1.0 } else { p.lr }.to_string());
            a("--epochs", p.epochs.to_string());
            a("--batch-size", p.batch.to_string());
            a("--gradient-accumulation", p.accumulation.to_string());
            a("--warmup-steps", p.warmup.to_string());
            a("--weight-decay", p.weight_decay.to_string());
            a("--max-grad-norm", p.max_grad_norm.to_string());
            a("--seed", p.seed.to_string());
            a("--save-every", p.save_every.to_string());
            a("--cfg-ratio", p.cfg_ratio.to_string());
            a("--optimizer-type", p.optimizer.clone());
            a("--scheduler-type", p.scheduler.clone());
            a("--shift", if p.shift > 0.0 { p.shift } else if turbo { 3.0 } else { 1.0 }.to_string());
            a("--num-inference-steps", if turbo { "8" } else { "50" }.into());
            a("--log-every", "1".into());
            // Windows では読み込みを別プロセスにすると固まりやすい
            a("--num-workers", "0".into());
            if !p.resume.is_empty() {
                a("--resume-from", p.resume.clone());
            }
            if p.lokr {
                a("--adapter-type", "lokr".into());
                a("--lokr-linear-dim", p.rank.to_string());
                a("--lokr-linear-alpha", p.alpha.to_string());
                a("--lokr-factor", p.lokr_factor.to_string());
            } else {
                a("--rank", p.rank.to_string());
                a("--alpha", p.alpha.to_string());
                a("--dropout", p.dropout.to_string());
            }
            c.arg(if p.checkpointing { "--gradient-checkpointing" } else { "--no-gradient-checkpointing" });
            c.arg(if p.offload { "--offload-encoder" } else { "--no-offload-encoder" });
            if p.lokr {
                for (on, flag) in [
                    (p.lokr_decompose_both, "--lokr-decompose-both"),
                    (p.lokr_tucker, "--lokr-use-tucker"),
                    (p.lokr_scalar, "--lokr-use-scalar"),
                    (p.lokr_dora, "--lokr-weight-decompose"),
                ] {
                    if on {
                        c.arg(flag);
                    }
                }
            }
            t.exec(c, "学習中")?;
            Ok(Some(install(&find_final(&out).ok_or_else(|| anyhow!("学習結果が見つかりません"))?, &adapters, &name)?))
        })
    }
}

/// 学習ログの 1 行から進み具合を読む。
fn read_line(s: &mut Status, l: &str) {
    let num = |key: &str| -> Option<&str> {
        let r = l.split(key).nth(1)?.trim_start();
        Some(r.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).next().unwrap_or(""))
    };
    if let (Some(e), Some(st), Some(loss)) = (num("Epoch "), num("Step "), num("Loss: "))
        && let (Ok(e), Ok(st), Ok(loss)) = (e.parse(), st.parse(), loss.parse())
    {
        s.epoch = e;
        s.losses.push((st, loss));
    }
}

/// 変換し終えた教材か。途中で止めると残る `.tmp.pt` は数えない。
fn is_tensor(p: &Path) -> bool {
    let n = p.file_name().unwrap_or_default().to_string_lossy();
    n.ends_with(".pt") && !n.ends_with(".tmp.pt")
}

fn weights(dir: &Path) -> Option<PathBuf> {
    ["adapter_model.safetensors", "lokr_weights.safetensors"].iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

/// 学習の出力先から、最後の重みがあるフォルダを探す。
pub fn find_final(out: &Path) -> Option<PathBuf> {
    [out.join("final"), out.join("final").join("adapter"), out.to_path_buf()].into_iter().find(|d| weights(d).is_some())
}

/// 途中保存(エポックごと)の一覧。
pub fn checkpoints(work: &Path, name: &str) -> Vec<PathBuf> {
    let root = work.join(crate::export::safe_name(name)).join("output").join("checkpoints");
    let mut v: Vec<PathBuf> = std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| weights(p).is_some()).collect();
    v.sort_by_key(|p| p.metadata().and_then(|m| m.modified()).ok());
    v
}

/// 途中保存のフォルダ名(epoch_10_loss_0.1234)から、回数と誤差を読む。
pub fn checkpoint_info(p: &Path) -> Option<(u32, f32)> {
    let n = p.file_name()?.to_str()?.strip_prefix("epoch_")?;
    let (e, l) = n.split_once("_loss_")?;
    Some((e.parse().ok()?, l.parse().ok()?))
}

/// 学習結果を、生成で選べる場所へ写す。同名があれば番号をつける。
pub fn install(from: &Path, adapters: &Path, name: &str) -> Result<String> {
    let w = weights(from).ok_or_else(|| anyhow!("アダプターの重みがありません: {}", from.display()))?;
    std::fs::create_dir_all(adapters)?;
    let mut id = name.to_string();
    let mut n = 2;
    while adapters.join(&id).exists() || adapters.join(format!("{id}.safetensors")).exists() {
        id = format!("{name}-{n}");
        n += 1;
    }
    if w.ends_with("lokr_weights.safetensors") {
        id += ".safetensors";
        std::fs::copy(&w, adapters.join(&id))?;
    } else {
        let d = adapters.join(&id);
        std::fs::create_dir_all(&d)?;
        std::fs::copy(&w, d.join("adapter_model.safetensors"))?;
        std::fs::copy(from.join("adapter_config.json"), d.join("adapter_config.json"))?;
    }
    Ok(id)
}

/// アダプターが XL 版(幅 2560)用か 2B 版(幅 2048)用か。読み取れなければ None。
/// 大きさの違うモデルに付けると、何も起きないまま無視されてしまう。
pub fn adapter_is_xl(dir: &Path, name: &str) -> Option<bool> {
    static SEEN: Mutex<Vec<(PathBuf, Option<bool>)>> = Mutex::new(vec![]);
    let p = dir.join(name);
    let p = if p.is_dir() { p.join("adapter_model.safetensors") } else { p };
    let mut seen = SEEN.lock().unwrap();
    if let Some((_, v)) = seen.iter().find(|(q, _)| *q == p) {
        return *v;
    }
    let v = output_width(&p).ok().map(|w| w > 2048);
    seen.push((p, v));
    v
}

/// safetensors の見出しから、o_proj の出力の幅を求める。
fn output_width(p: &Path) -> Result<u64> {
    let mut f = std::fs::File::open(p)?;
    let mut n = [0u8; 8];
    f.read_exact(&mut n)?;
    let mut head = vec![];
    f.take(u64::from_le_bytes(n).min(64 << 20)).read_to_end(&mut head)?;
    let v: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&head)?;
    let rows = |k: &str| v.get(k)?.get("shape")?.get(0)?.as_u64();
    v.keys()
        .filter(|k| k.contains("o_proj"))
        .find_map(|k| {
            if let Some(b) = k.strip_suffix(".lokr_w1").or_else(|| k.strip_suffix(".lokr_w1_a")) {
                Some(rows(k)? * rows(&format!("{b}.lokr_w2")).or_else(|| rows(&format!("{b}.lokr_w2_a")))?)
            } else if k.contains("lora_B") || k.contains("lora_up") {
                rows(k)
            } else {
                None
            }
        })
        .ok_or_else(|| anyhow!("幅を読み取れません"))
}

/// 生成で選べるアダプターの一覧(エンジンと同じ規則)。
pub fn adapters(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let p = e.path();
            if p.is_dir() { p.join("adapter_model.safetensors").is_file() } else { p.extension().is_some_and(|x| x == "safetensors") }
        })
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 同じ名前の曲は別名の写しにする() {
        let t = std::env::temp_dir().join(format!("kanadeic-names-{}", std::process::id()));
        let mut d = Dataset::default();
        for (a, b) in [("a/audio.wav", "1"), ("b/audio.wav", "2"), ("c/other.wav", "3")] {
            let p = t.join(a);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, b).unwrap();
            d.samples.push(Sample { audio_path: p.display().to_string(), ..Default::default() });
        }
        unique_names(&mut d, &t.join("out")).unwrap();
        let read = |i: usize| std::fs::read_to_string(&d.samples[i].audio_path).unwrap();
        assert_eq!((read(0), read(1), read(2)), ("1".into(), "2".into(), "3".into()));
        assert_ne!(d.samples[0].audio_path, d.samples[1].audio_path);
        assert!(d.samples[2].audio_path.contains("other.wav"));
        // LoRA と LoKr の幅を読める
        let file = |name: &str, head: &str| {
            let mut b = (head.len() as u64).to_le_bytes().to_vec();
            b.extend(head.as_bytes());
            std::fs::write(t.join(name), b).unwrap();
        };
        file("a.safetensors", r#"{"m.o_proj.lora_A.weight":{"shape":[8,2560]},"m.o_proj.lora_B.weight":{"shape":[2560,8]}}"#);
        file("b.safetensors", r#"{"x_o_proj.alpha":{"shape":[]},"x_o_proj.lokr_w1":{"shape":[32,32]},"x_o_proj.lokr_w2_a":{"shape":[64,8]}}"#);
        assert_eq!(adapter_is_xl(&t, "a.safetensors"), Some(true));
        assert_eq!(adapter_is_xl(&t, "b.safetensors"), Some(false));
        assert_eq!(adapter_is_xl(&t, "none.safetensors"), None);
        assert!(is_tensor(Path::new("a/song.pt")) && !is_tensor(Path::new("a/song.tmp.pt")));
        assert_eq!(plain("\u{1b}[1mあ\u{1b}[0mい"), "あい");
        let _ = std::fs::remove_dir_all(t);
    }

    #[test]
    fn 学習ログを読める() {
        let mut s = Status::default();
        read_line(&mut s, "Epoch 3/100, Step 12, Loss: 0.4321");
        read_line(&mut s, "[INFO] Epoch なし");
        assert_eq!((s.epoch, s.losses), (3, vec![(12, 0.4321)]));
        assert_eq!(checkpoint_info(Path::new("a/epoch_10_loss_0.5000")), Some((10, 0.5)));
        assert_eq!(checkpoint_info(Path::new("a/final")), None);
    }

    #[test]
    fn 音と歌詞を集められる() {
        let d = std::env::temp_dir().join(format!("kanadeic-t-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(d.join("sub")).unwrap();
        for (f, t) in [("a.wav", ""), ("a.txt", "歌"), ("a.caption.txt", "pop"), ("sub/b.mp3", ""), ("c.md", "")] {
            std::fs::write(d.join(f), t).unwrap();
        }
        let mut s = Dataset::default();
        assert_eq!(s.scan(&d).unwrap(), 2);
        assert_eq!(s.scan(&d).unwrap(), 0);
        assert_eq!((s.samples[0].lyrics.as_str(), s.samples[0].caption.as_str(), s.samples[0].is_instrumental), ("歌", "pop", false));
        s.save(&d.join("x.json")).unwrap();
        assert_eq!(Dataset::load(&d.join("x.json")).unwrap().samples, s.samples);
        std::fs::remove_dir_all(d).unwrap();
    }
}
