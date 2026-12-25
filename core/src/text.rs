//! 文章用のモデル(Gemma 4)を llama-server で動かす。
//!
//! VRAM を音のモデルと取り合わないように、使うときに起動し、音を作る前に止める。
//! VRAM に収まらない分は、llama.cpp が自動で CPU に回す。

use crate::engine::JobGuard;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub struct TextServer {
    child: Child,
    port: u16,
    pub model: PathBuf,
    log: Arc<Mutex<VecDeque<String>>>,
    _job: JobGuard,
}

pub fn exe(dir: &Path) -> PathBuf {
    dir.join(format!("llama-server{}", std::env::consts::EXE_SUFFIX))
}

impl TextServer {
    pub fn start(dir: &Path, model: &Path, device: &str, http: &ureq::Agent, cancel: &AtomicBool) -> Result<Self> {
        let exe = exe(dir);
        if !exe.is_file() {
            bail!("文章用のエンジンが見つかりません: {}", exe.display());
        }
        if !model.is_file() {
            bail!("モデル {} がありません。設定の「モデル」から入れてください", model.display());
        }
        let port = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut cmd = crate::quiet_command(&exe);
        cmd.current_dir(dir).arg("-m").arg(model).args(["--host", "127.0.0.1", "--port", &port.to_string()]);
        cmd.args(["-c", "8192", "-np", "1", "--cache-ram", "0", "--no-warmup", "--jinja", "--offline"]);
        match device {
            "" => {}
            "CPU" => {
                cmd.args(["--device", "none"]);
            }
            d => {
                cmd.args(["--device", d]);
            }
        }
        let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().context("文章用のエンジンを起動できません")?;
        let job = JobGuard::new(&child);
        let err = child.stderr.take().unwrap();
        let log = Arc::new(Mutex::new(VecDeque::new()));
        let keep = log.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(err).split(b'\n').map_while(|l| l.ok()) {
                let mut k = keep.lock().unwrap();
                k.push_back(String::from_utf8_lossy(&l).trim_end().to_string());
                if k.len() > 200 {
                    k.pop_front();
                }
            }
        });
        let mut me = Self { child, port, model: model.to_path_buf(), log, _job: job };
        let start = Instant::now();
        // 大きなモデルを遅いディスクから読むと、数分かかることがある
        while !http.get(format!("http://127.0.0.1:{port}/health")).call().is_ok_and(|r| r.status().is_success()) {
            if cancel.load(Ordering::Relaxed) {
                bail!("中止しました");
            }
            if let Ok(Some(st)) = me.child.try_wait() {
                bail!("文章用のエンジンが起動できませんでした({st})。\n{}", me.tail());
            }
            if start.elapsed() > Duration::from_secs(300) {
                bail!("文章用のエンジンが応答しません");
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        Ok(me)
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn tail(&self) -> String {
        let l = self.log.lock().unwrap();
        l.iter().skip(l.len().saturating_sub(8)).cloned().collect::<Vec<_>>().join("\n")
    }

    /// 決まり(system)と文(user)を渡して書いてもらう。
    pub fn chat(&self, http: &ureq::Agent, system: &str, user: &str, temperature: f32, seed: i64, cancel: &AtomicBool) -> Result<String> {
        let ask = json!({
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
            "temperature": temperature, "top_p": 0.95, "top_k": 64, "seed": seed & 0x7fff_ffff, "max_tokens": 2048,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        let (tx, rx) = mpsc::channel();
        let (http, url) = (http.clone(), format!("http://127.0.0.1:{}/v1/chat/completions", self.port));
        std::thread::spawn(move || {
            let _ = tx.send((|| {
                let mut r = http.post(url).content_type("application/json").send(serde_json::to_vec(&ask)?)?;
                let b = r.body_mut().with_config().limit(u64::MAX).read_to_vec()?;
                anyhow::Ok((r.status().is_success(), serde_json::from_slice::<Value>(&b)?))
            })());
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(80)) {
                Ok(r) => {
                    let (ok, v) = r.with_context(|| format!("文章用のエンジンから返事がありません。\n{}", self.tail()))?;
                    if !ok {
                        bail!("文章用のエンジンに断られました: {}", v["error"]["message"].as_str().unwrap_or_default());
                    }
                    return Ok(v["choices"][0]["message"]["content"].as_str().ok_or_else(|| anyhow!("文章用のエンジンの返事が読めません"))?.to_string());
                }
                // 止めるのは呼び出し側(終わるとサーバーごと片付ける)
                Err(mpsc::RecvTimeoutError::Timeout) if cancel.load(Ordering::Relaxed) => bail!("中止しました"),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => bail!("文章用のエンジンから返事がありません"),
            }
        }
    }
}

impl Drop for TextServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
