//! モデルの一覧・手元の確認・ダウンロード。

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

const REPO: &str = "https://huggingface.co/Serveurperso/ACE-Step-1.5-GGUF/resolve/main/";

/// 配布元の URL。翻訳と作詞に使う Gemma 4(Apache 2.0)は、大きさごとに置き場が分かれている。
fn url(name: &str) -> String {
    match name.split_once("-UD-") {
        Some((repo, _)) if kind_of(name) == Some(Kind::Text) => format!("https://huggingface.co/unsloth/{repo}-GGUF/resolve/main/{name}"),
        _ => format!("{REPO}{name}"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Dit,
    Lm,
    TextEnc,
    Vae,
    /// 翻訳と作詞に使う、ふつうの言語モデル
    Text,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// 配布元にある全モデル(名前・大きさ・ハッシュ)。
pub fn catalog() -> &'static [Entry] {
    static C: OnceLock<Vec<Entry>> = OnceLock::new();
    C.get_or_init(|| {
        include_str!("../assets/models.txt")
            .lines()
            .filter_map(|l| {
                let mut p = l.split_whitespace();
                Some(Entry { name: p.next()?.into(), size: p.next()?.parse().ok()?, sha256: p.next()?.into() })
            })
            .collect()
    })
}

pub fn kind_of(name: &str) -> Option<Kind> {
    let n = name.to_lowercase();
    // 画像用の部品(mmproj)や先読み用の部品(mtp)は、単体では使えない
    if !n.ends_with(".gguf") || n.starts_with("mmproj") || n.starts_with("mtp-") || n.contains("assistant") {
        None
    } else if n.contains("gemma-4") || n.contains("gemma4") {
        Some(Kind::Text)
    } else if n.contains("vae") {
        Some(Kind::Vae)
    } else if n.contains("embedding") {
        Some(Kind::TextEnc)
    } else if n.contains("-lm-") {
        Some(Kind::Lm)
    } else if n.starts_with("qwen") {
        None
    } else {
        Some(Kind::Dit)
    }
}

pub fn is_turbo(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("turbo") && !n.contains("sftturbo50")
}

/// base 系だけがパート抜き出し・追加・伴奏付けを学習している。
pub fn is_base(name: &str) -> bool {
    name.to_lowercase().contains("-base")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    pub name: String,
    pub path: PathBuf,
    pub kind: Kind,
    pub size: u64,
}

/// フォルダにある GGUF を調べる(エンジンと同じく直下だけ)。
pub fn scan(dir: &Path) -> Vec<Local> {
    let mut v: Vec<Local> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            Some(Local { kind: kind_of(&name)?, path: e.path(), size: e.metadata().ok()?.len(), name })
        })
        .collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// 既にモデルがありそうな場所。指定フォルダの直下も 1 段だけ見る。
pub fn find_model_dirs(root: &Path) -> Vec<PathBuf> {
    let has = |d: &Path| scan(d).iter().any(|m| m.kind == Kind::Dit && m.name.contains("acestep"));
    let mut out = vec![];
    if has(root) {
        out.push(root.to_path_buf());
    }
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        if e.path().is_dir() && has(&e.path()) {
            out.push(e.path());
        }
    }
    out
}

/// 1 ファイルを取得する。途中からの再開と sha256 の照合つき。
/// progress には (取得済み, 全体) を渡す。
pub fn download(entry: &Entry, dir: &Path, cancel: &AtomicBool, progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    save_url(&url(&entry.name), &entry.name, entry.size, &entry.sha256, dir, cancel, progress)
}

pub fn save_url(url: &str, name: &str, size: u64, sha256: &str, dir: &Path, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("フォルダを作れません: {}", dir.display()))?;
    let dst = dir.join(name);
    if dst.metadata().is_ok_and(|m| m.len() == size) {
        progress(size, size);
        return Ok(dst);
    }
    let part = dir.join(format!("{name}.part"));
    let mut fails = 0;
    loop {
        let have = part.metadata().map(|m| m.len()).unwrap_or(0);
        if have >= size {
            break;
        }
        match fetch(url, size, &part, have, cancel, &mut progress) {
            Ok(()) => {}
            Err(e) if cancel.load(Ordering::Relaxed) => return Err(e),
            Err(e) => {
                // 進んでいる間は粘り、進まない失敗が続いたら諦める
                let now = part.metadata().map(|m| m.len()).unwrap_or(0);
                fails = if now > have { 0 } else { fails + 1 };
                if fails >= 5 {
                    return Err(e);
                }
                std::thread::sleep(std::time::Duration::from_secs(1 << fails));
            }
        }
    }
    if hash_file(&part, cancel)? != sha256 {
        std::fs::remove_file(&part).ok();
        bail!("{} の中身が配布元と一致しません。もう一度ダウンロードしてください", name);
    }
    std::fs::rename(&part, &dst)?;
    Ok(dst)
}

fn fetch(url: &str, size: u64, part: &Path, have: u64, cancel: &AtomicBool, progress: &mut impl FnMut(u64, u64)) -> Result<()> {
    let mut req = ureq::get(url);
    if have > 0 {
        req = req.header("Range", format!("bytes={have}-"));
    }
    let mut res = req.call().context("ダウンロードを始められません")?;
    let resumed = res.status().as_u16() == 206;
    let mut f = std::fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(part)?;
    let mut got = if resumed { have } else { 0 };
    let mut r = res.body_mut().with_config().limit(u64::MAX).reader();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("ダウンロードを中止しました");
        }
        let n = r.read(&mut buf).context("通信が切れました")?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).context("ディスクに書けません")?;
        got += n as u64;
        progress(got, size);
    }
    Ok(())
}

pub fn hash_file(path: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("中止しました");
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
