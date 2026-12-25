//! 生成エンジン(ace-server)の起動と通信。

use crate::pcm::Pcm;
use crate::request::Request;
use crate::text::TextServer;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct EngineConfig {
    pub dir: PathBuf,
    pub models: PathBuf,
    pub adapters: PathBuf,
    pub device: String,
    pub keep_loaded: bool,
    pub vae_chunk: u32,
    pub max_batch: usize,
}

/// 今どの段階か。エンジンのログから読み取る。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    pub stage: String,
    pub step: u32,
    pub total: u32,
}

struct Running {
    child: Child,
    port: u16,
    config: EngineConfig,
    _job: JobGuard,
}

#[derive(Clone)]
pub struct Engine {
    run: Arc<Mutex<Option<Running>>>,
    /// 英訳と作詞の間だけ動かす
    text: Arc<Mutex<Option<TextServer>>>,
    progress: Arc<Mutex<Progress>>,
    log: Arc<Mutex<Vec<String>>>,
    http: ureq::Agent,
}

/// 生成された 1 曲分。
pub struct Rendered {
    pub pcm: Pcm,
    pub latent: Vec<u8>,
}

/// 歌詞トークンごとの注目度(整列の元データ)。
pub struct Attention {
    pub heads: usize,
    pub tokens: usize,
    pub frames: usize,
    pub fps: f32,
    /// 各トークンの UTF-8 バイト長
    pub bytes: Vec<usize>,
    pub data: Vec<f32>,
}

#[derive(Clone, Copy)]
pub enum Source<'a> {
    None,
    Pcm(&'a Pcm),
    Latent(&'a [u8]),
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine {
    pub fn new() -> Self {
        let http = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(3)))
            .timeout_global(Some(Duration::from_secs(300)))
            .proxy(None)
            .build()
            .into();
        Self { run: Default::default(), text: Default::default(), progress: Default::default(), log: Default::default(), http }
    }

    pub fn progress(&self) -> Progress {
        self.progress.lock().unwrap().clone()
    }

    pub fn log_tail(&self, n: usize) -> Vec<String> {
        let l = self.log.lock().unwrap();
        l[l.len().saturating_sub(n)..].to_vec()
    }

    /// ログに一言残す。
    pub fn note(&self, s: &str) {
        self.log.lock().unwrap().push(format!("[Kanadeic] {s}"));
    }

    pub fn is_running(&self) -> bool {
        self.run.lock().unwrap().as_mut().is_some_and(|r| matches!(r.child.try_wait(), Ok(None)))
    }

    /// 文章用のモデルを片付けて、VRAM を空ける。
    pub fn rest(&self) {
        self.text.lock().unwrap().take();
    }

    pub fn stop(&self) {
        // 使っている最中なら、使い終わったところで片付く
        if let Ok(mut t) = self.text.try_lock() {
            t.take();
        }
        if let Some(mut r) = self.run.lock().unwrap().take() {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }

    /// 設定に合うエンジンを動かす。設定が変わっていれば入れ直す。
    pub fn ensure(&self, config: &EngineConfig) -> Result<()> {
        let mut run = self.run.lock().unwrap();
        if let Some(r) = run.as_mut() {
            // 常駐させているときは、受け取れる曲数が足りていれば使い続ける
            let same = r.config == *config
                || (config.keep_loaded && r.config.max_batch > config.max_batch && EngineConfig { max_batch: config.max_batch, ..r.config.clone() } == *config);
            if matches!(r.child.try_wait(), Ok(None)) && same {
                return Ok(());
            }
            let _ = r.child.kill();
            let _ = r.child.wait();
            *run = None;
        }
        self.set_stage("エンジンを起動中");
        let exe = crate::settings::server_exe(&config.dir);
        if !exe.is_file() {
            bail!("生成エンジンが見つかりません: {}", exe.display());
        }
        std::fs::create_dir_all(&config.adapters).ok();
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut cmd = crate::quiet_command(&exe);
        cmd.current_dir(&config.dir)
            .arg("--models")
            .arg(&config.models)
            .arg("--adapters")
            .arg(&config.adapters)
            .args(["--host", "127.0.0.1", "--port", &port.to_string(), "--max-batch", &config.max_batch.max(1).to_string()]);
        if config.keep_loaded {
            cmd.arg("--keep-loaded");
        }
        if config.vae_chunk > 0 {
            cmd.args(["--vae-chunk", &config.vae_chunk.to_string()]);
        }
        if !config.device.is_empty() {
            cmd.args(["--device", &config.device]);
        }
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().context("エンジンを起動できません")?;
        let job = JobGuard::new(&child);
        let err = child.stderr.take().unwrap();
        let (log, prog) = (self.log.clone(), self.progress.clone());
        std::thread::spawn(move || {
            let mut r = BufReader::new(err);
            let mut raw = vec![];
            while r.read_until(b'\n', &mut raw).is_ok_and(|n| n > 0) {
                let line = String::from_utf8_lossy(&raw).trim_end().to_string();
                raw.clear();
                if let Some(p) = parse_progress(&line) {
                    *prog.lock().unwrap() = p;
                }
                let mut l = log.lock().unwrap();
                l.push(line);
                if l.len() > 4000 {
                    l.drain(..1000);
                }
            }
        });
        let start = Instant::now();
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                bail!("エンジンが起動直後に止まりました({st})。\n{}", self.log_tail(8).join("\n"));
            }
            if self.http.get(format!("http://127.0.0.1:{port}/health")).call().is_ok_and(|r| r.status().is_success()) {
                break;
            }
            if start.elapsed() > Duration::from_secs(40) {
                let _ = child.kill();
                bail!("エンジンが応答しません");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        *run = Some(Running { child, port, config: config.clone(), _job: job });
        Ok(())
    }

    pub fn set_stage(&self, s: &str) {
        *self.progress.lock().unwrap() = Progress { stage: s.into(), ..Default::default() };
    }

    fn url(&self, path: &str) -> Result<String> {
        let r = self.run.lock().unwrap();
        let r = r.as_ref().ok_or_else(|| anyhow!("エンジンが動いていません"))?;
        Ok(format!("http://127.0.0.1:{}{path}", r.port))
    }

    fn body(res: &mut ureq::http::Response<ureq::Body>) -> Result<Vec<u8>> {
        Ok(res.body_mut().with_config().limit(u64::MAX).read_to_vec()?)
    }

    pub fn props(&self) -> Result<Value> {
        let mut res = self.http.get(self.url("/props")?).call()?;
        Ok(serde_json::from_slice(&Self::body(&mut res)?)?)
    }

    /// 仕事を投げて終わりまで待つ。cancel が立ったらエンジン側も止める。
    fn job(&self, path: &str, content_type: &str, body: &[u8], cancel: &AtomicBool) -> Result<(String, Vec<u8>)> {
        self.rest();
        let mut res = self.http.post(self.url(path)?).content_type(content_type).send(body).context("エンジンに送れません")?;
        let b = Self::body(&mut res)?;
        let v: Value = serde_json::from_slice(&b).unwrap_or_default();
        if !res.status().is_success() {
            bail!("エンジンに断られました: {}", v["error"].as_str().unwrap_or(&String::from_utf8_lossy(&b)));
        }
        let id = v["id"].as_str().ok_or_else(|| anyhow!("エンジンの返事が読めません"))?.to_string();
        let mut asked = false;
        let mut misses = 0;
        loop {
            if cancel.load(Ordering::Relaxed) && !asked {
                asked = true;
                let _ = self.http.post(self.url(&format!("/job?id={id}&cancel=1"))?).send_empty();
            }
            let st = self.http.get(self.url(&format!("/job?id={id}"))?).call().map_err(anyhow::Error::from).and_then(|mut r| {
                Ok(serde_json::from_slice::<Value>(&Self::body(&mut r)?)?)
            });
            match st {
                Ok(v) => {
                    misses = 0;
                    match v["status"].as_str().unwrap_or("") {
                        "done" => break,
                        "cancelled" => bail!("中止しました"),
                        "failed" => bail!("{}", self.explain()),
                        _ => {}
                    }
                }
                Err(e) => {
                    misses += 1;
                    if !self.is_running() {
                        bail!("エンジンが止まってしまいました。{}", self.explain());
                    }
                    if misses > 40 {
                        return Err(e);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        let mut res = self.http.get(self.url(&format!("/job?id={id}&result=1"))?).call()?;
        let ct = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        Ok((ct, Self::body(&mut res)?))
    }

    /// 失敗の理由をログから拾って、分かる言葉で返す。
    fn explain(&self) -> String {
        let tail = self.log_tail(40);
        let all = tail.join("\n").to_lowercase();
        if all.contains("out of memory") || all.contains("failed to allocate") || all.contains("alloc_buffer") {
            return "GPU のメモリが足りません。曲を短くする、同時に作る数を減らす、他の GPU 利用アプリを閉じる、小さいモデルにする、のどれかを試してください。".into();
        }
        let line = tail.iter().rev().find(|l| l.contains("ERROR") || l.contains("FATAL")).cloned();
        format!("エンジンで失敗しました。{}", line.unwrap_or_default())
    }

    pub fn lm(&self, reqs: &[Request], cancel: &AtomicBool) -> Result<Vec<Request>> {
        self.set_stage("モデルを読み込み中");
        let (_, b) = self.job("/lm", "application/json", &serde_json::to_vec(reqs)?, cancel)?;
        let out: Vec<Value> = serde_json::from_slice(&b)?;
        // エンジンは既定値と同じ項目を省いて返すので、元の要求へ上書きする
        out.into_iter().zip(reqs.iter().cycle()).map(|(v, base)| merge(base, v)).collect()
    }

    /// 文章用のモデルに、決まり(system)と文(user)を渡して書いてもらう。
    pub fn chat(&self, model: &str, system: &str, user: &str, temperature: f32, seed: i64, cancel: &AtomicBool) -> Result<String> {
        let config = self.run.lock().unwrap().as_ref().map(|r| r.config.clone()).ok_or_else(|| anyhow!("エンジンが動いていません"))?;
        let path = config.models.join(model);
        let mut text = self.text.lock().unwrap();
        if !text.as_mut().is_some_and(|t| t.model == path && t.alive()) {
            text.take();
            let stage = self.progress().stage;
            self.set_stage("モデルを読み込み中");
            *text = Some(TextServer::start(&config.dir, &path, &config.device, &self.http, cancel)?);
            self.set_stage(&stage);
        }
        let r = text.as_ref().unwrap().chat(&self.http, system, user, temperature, seed, cancel);
        if r.is_err() {
            text.take();
        }
        r
    }

    pub fn score(&self, req: &Request, cancel: &AtomicBool) -> Result<Value> {
        self.set_stage("出来栄えを採点中");
        let r = Request { lm_mode: "score".into(), ..req.clone() };
        let (_, b) = self.job("/lm", "application/json", &serde_json::to_vec(&r)?, cancel)?;
        Ok(serde_json::from_slice(&b)?)
    }

    fn form(req: &Value, src: &Source, reference: &Source) -> Result<Vec<u8>> {
        let mut parts: Vec<(&str, Vec<u8>)> = vec![("request", serde_json::to_vec(req)?)];
        match src {
            Source::Pcm(p) => parts.push(("audio", p.to_wav(crate::pcm::WavKind::F32)?)),
            Source::Latent(l) => parts.push(("src_latents", l.to_vec())),
            Source::None => {}
        }
        match reference {
            Source::Pcm(p) => parts.push(("ref_audio", p.to_wav(crate::pcm::WavKind::F32)?)),
            Source::Latent(l) => parts.push(("ref_latents", l.to_vec())),
            Source::None => {}
        }
        let mut out = Vec::with_capacity(parts.iter().map(|p| p.1.len() + 200).sum());
        for (name, data) in parts {
            out.extend_from_slice(
                format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes(),
            );
            out.extend_from_slice(&data);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
        Ok(out)
    }

    pub fn synth(&self, reqs: &[Request], src: Source, reference: Source, cancel: &AtomicBool) -> Result<Vec<Rendered>> {
        self.set_stage("モデルを読み込み、音を準備中");
        let body = Self::form(&serde_json::to_value(reqs)?, &src, &reference)?;
        let (ct, b) = self.job("/synth", &format!("multipart/form-data; boundary={BOUNDARY}"), &body, cancel)?;
        let parts = split_multipart(&ct, &b)?;
        let mut out = vec![];
        for pair in parts.chunks(2) {
            if pair.len() == 2 {
                out.push(Rendered { pcm: Pcm::from_wav(pair[0])?, latent: pair[1].to_vec() });
            }
        }
        if out.is_empty() {
            bail!("エンジンから音が返ってきませんでした");
        }
        Ok(out)
    }

    /// 音を音声コード(曲の設計図)に変える。
    pub fn encode(&self, req: &Request, src: Source, cancel: &AtomicBool) -> Result<String> {
        self.set_stage("音声コードに変換中");
        let ask = serde_json::json!({ "synth_model": req.synth_model, "lm_model": req.lm_model, "vae": req.vae });
        let body = Self::form(&ask, &src, &Source::None)?;
        let (ct, b) = self.job("/understand?codes=1", &format!("multipart/form-data; boundary={BOUNDARY}"), &body, cancel)?;
        let parts = split_multipart(&ct, &b)?;
        let v: Vec<Value> = serde_json::from_slice(parts.first().ok_or_else(|| anyhow!("変換の結果が空です"))?)?;
        match v.first().and_then(|v| v["audio_codes"].as_str()) {
            Some(c) if !c.is_empty() => Ok(c.into()),
            _ => bail!("変換の結果が空です"),
        }
    }

    /// 音(無ければ req の音声コード)から説明文・歌詞・BPM などを読み取る。
    pub fn understand(&self, req: &Request, src: Source, cancel: &AtomicBool) -> Result<Request> {
        self.set_stage("音を聴き取り中");
        // 聴き取りは生成より低い温度が既定なので、使う項目だけ送る
        let mut mini = serde_json::json!({
            "synth_model": req.synth_model, "lm_model": req.lm_model, "vae": req.vae,
            "lm_seed": 42, "lm_temperature": 0.3, "lm_top_p": 1.0,
            // 分かっている項目は先に教える(言語の取り違えを防ぐ)
            "vocal_language": req.vocal_language, "bpm": req.bpm, "keyscale": req.keyscale,
        });
        if matches!(src, Source::None) {
            // 音が無ければ、音声コードだけを手がかりにする
            mini["audio_codes"] = req.audio_codes.clone().into();
        }
        let body = Self::form(&mini, &src, &Source::None)?;
        let (ct, b) = self.job("/understand", &format!("multipart/form-data; boundary={BOUNDARY}"), &body, cancel)?;
        let parts = split_multipart(&ct, &b)?;
        let v: Vec<Value> = serde_json::from_slice(parts.first().ok_or_else(|| anyhow!("聴き取り結果が空です"))?)?;
        merge(&Request::default(), v.into_iter().next().unwrap_or_default())
    }

    pub fn align(&self, req: &Request, src: Source, cancel: &AtomicBool) -> Result<Attention> {
        self.set_stage("歌詞の位置を調べ中");
        let r = Request { task_type: "align".into(), audio_codes: String::new(), ..req.clone() };
        let body = Self::form(&serde_json::to_value(&r)?, &src, &Source::None)?;
        let (_, b) = self.job("/synth", &format!("multipart/form-data; boundary={BOUNDARY}"), &body, cancel)?;
        let n = u32::from_le_bytes(b.get(..4).ok_or_else(|| anyhow!("整列の結果が空です"))?.try_into()?) as usize;
        let h: Value = serde_json::from_slice(b.get(4..4 + n).ok_or_else(|| anyhow!("整列の結果が壊れています"))?)?;
        let num = |k: &str| h[k].as_u64().unwrap_or(0) as usize;
        let a = Attention {
            heads: num("heads"),
            tokens: num("tokens"),
            frames: num("frames"),
            fps: h["fps"].as_f64().unwrap_or(12.5) as f32,
            bytes: h["bytes"].as_array().into_iter().flatten().filter_map(|v| v.as_u64()).map(|v| v as usize).collect(),
            data: b[4 + n..].chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect(),
        };
        if a.data.len() != a.heads * a.tokens * a.frames || a.bytes.len() != a.tokens {
            bail!("整列の結果の大きさが合いません");
        }
        Ok(a)
    }

    /// latent から音へ戻す。
    pub fn decode(&self, req: &Request, latent: &[u8], cancel: &AtomicBool) -> Result<Pcm> {
        let body = Self::form(&serde_json::json!({"vae": req.vae, "output_format": "wav32"}), &Source::Latent(latent), &Source::None)?;
        let (ct, b) = self.job("/vae", &format!("multipart/form-data; boundary={BOUNDARY}"), &body, cancel)?;
        match split_multipart(&ct, &b) {
            Ok(p) if !p.is_empty() => Pcm::from_wav(p[0]),
            _ => Pcm::from_wav(&b),
        }
    }
}

const BOUNDARY: &str = "----kanadeic-form-7d1c0b";

fn merge(base: &Request, v: Value) -> Result<Request> {
    let mut m = serde_json::to_value(base)?;
    if let (Some(a), Value::Object(b)) = (m.as_object_mut(), v) {
        a.extend(b);
    }
    Ok(serde_json::from_value(m)?)
}

fn split_multipart<'a>(content_type: &str, body: &'a [u8]) -> Result<Vec<&'a [u8]>> {
    let b = content_type.split("boundary=").nth(1).ok_or_else(|| anyhow!("エンジンの返事の形が違います"))?;
    let sep = format!("--{}", b.split(';').next().unwrap_or(b).trim_matches('"'));
    let sep = sep.as_bytes();
    let mut at = vec![];
    let mut i = 0;
    while i + sep.len() <= body.len() {
        // 区切りは行頭にしか現れないので、最初の 1 バイトで素早く飛ばす
        match body[i..].iter().position(|c| *c == b'-') {
            Some(p) => i += p,
            None => break,
        }
        if body[i..].starts_with(sep) && (i == 0 || body[i - 1] == b'\n') {
            at.push(i);
            i += sep.len();
        } else {
            i += 1;
        }
    }
    let mut out = vec![];
    for w in at.windows(2) {
        let p = &body[w[0]..w[1]];
        if let Some(h) = p.windows(4).position(|x| x == b"\r\n\r\n") {
            out.push(&p[h + 4..p.len().saturating_sub(2)]);
        }
    }
    Ok(out)
}

fn parse_progress(line: &str) -> Option<Progress> {
    let p = |stage: &str, step: u32, total: u32| Some(Progress { stage: stage.into(), step, total });
    if let Some(r) = line.strip_prefix("[DiT] Step ") {
        let (a, b) = r.split_whitespace().next()?.split_once('/')?;
        return p("音を描画中", a.parse().ok()?, b.parse().ok()?);
    }
    if let Some(r) = line.strip_prefix("[LM-Phase2] Step ") {
        return p("音の下書き中", r.split(',').next()?.parse().ok()?, 0);
    }
    // モデルを読み終えると出る行
    if line.starts_with("[LM-Generate] mode=") {
        return p("曲の設計図を考え中", 0, 0);
    }
    if let Some(r) = line.strip_prefix("[LM-Phase1] Step ") {
        return p("曲の設計図を考え中", r.split(',').next()?.parse().ok()?, 0);
    }
    if line.starts_with("[LM-Phase2] N=") {
        return p("音の下書き中", 0, 0);
    }
    if line.starts_with("[Load] VAE backend") {
        return p("音に変換中", 0, 0);
    }
    None
}

/// アプリが落ちてもエンジンが残らないように、同じジョブに入れる。
#[cfg(windows)]
pub(crate) struct JobGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for JobGuard {}

#[cfg(windows)]
impl JobGuard {
    pub(crate) fn new(child: &Child) -> Self {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let job = CreateJobObjectW(None, None).unwrap_or_default();
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let _ = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            );
            let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
            Self(job)
        }
    }
}

#[cfg(windows)]
impl Drop for JobGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
pub(crate) struct JobGuard;

#[cfg(not(windows))]
impl JobGuard {
    fn new(_: &Child) -> Self {
        Self
    }
}

/// 子プロセスを今のプログラムと一緒に終わらせるための入れ物(学習でも使う)。
pub struct Tied {
    pub child: Child,
    _job: JobGuard,
}

impl Tied {
    pub fn new(child: Child) -> Self {
        let _job = JobGuard::new(&child);
        Self { child, _job }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 進み具合を読み取れる() {
        assert_eq!(parse_progress("[DiT] Step 3/8 t=0.900").unwrap(), Progress { stage: "音を描画中".into(), step: 3, total: 8 });
        assert_eq!(parse_progress("[LM-Phase2] Step 100, 1 active, 100 total codes, 50.0 tok/s").unwrap().step, 100);
        assert_eq!(parse_progress("[LM-Generate] mode=full lyrics=yes").unwrap().stage, "曲の設計図を考え中");
        assert!(parse_progress("[GGUF] x").is_none());
    }

    #[test]
    fn 複数の部分を分けられる() {
        let b = b"--B\r\nContent-Type: a\r\n\r\nAB--Bx\r\n--B\r\nC: d\r\n\r\n\x00\n\r\n--B--\r\n";
        let p = split_multipart("multipart/mixed; boundary=B", b).unwrap();
        assert_eq!(p, vec![&b"AB--Bx"[..], &b"\x00\n"[..]]);
    }
}
