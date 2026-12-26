//! アプリの更新。GitHub のリリースを調べ、許しを得てから取得し、今のフォルダの中身と入れ替える。

use crate::models::save_url;
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/KYU49/Kanadeic/releases/latest";
/// 取得したものと、入れ替えた古いものを置く所(アプリのフォルダの中)
const WORK: &str = ".update";
pub const EXE: &str = "Kanadeic.exe";

/// 新しいバージョン。
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// 変更点のページ
    pub page: String,
    pub name: String,
    pub size: u64,
    url: String,
    sha256: String,
}

#[derive(Deserialize)]
struct Found {
    tag_name: String,
    html_url: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    digest: Option<String>,
}

/// 配った形のまま置かれていれば、そのフォルダ。自分で組み立てた途中のものは更新しない。
pub fn app_dir() -> Option<PathBuf> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    (cfg!(windows) && dir.join("engine/ace-server.exe").is_file()).then_some(dir)
}

/// 今より新しいバージョンがあれば返す。
pub fn check(app: &Path) -> Result<Option<Release>> {
    let url = std::env::var("KANADEIC_UPDATE_URL").unwrap_or_else(|_| LATEST.into());
    let http: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(20))).user_agent("Kanadeic").build().into();
    let found: Found = match http.get(&url).header("Accept", "application/vnd.github+json").call() {
        Ok(mut r) => r.body_mut().read_json().context("更新の情報を読めません")?,
        // まだ何も公開されていない
        Err(ureq::Error::StatusCode(404)) => return Ok(None),
        Err(e) => return Err(anyhow!(e).context("更新を確認できません")),
    };
    pick(found, VERSION, |n| has_cuda(app, n))
}

fn numbers(v: &str) -> Option<Vec<u32>> {
    v.trim_start_matches('v').split('.').map(|n| n.parse().ok()).collect()
}

fn pick(f: Found, now: &str, has_cuda: impl Fn(&str) -> bool) -> Result<Option<Release>> {
    let version = f.tag_name.trim_start_matches('v').to_string();
    if numbers(&version) <= numbers(now) {
        return Ok(None);
    }
    // CUDA の DLL がもう手元にあれば、それを含まない小さい方で足りる
    let need = |a: &Asset| a.name.strip_suffix(".zip").and_then(|n| n.split_once("-needs-cuda")).map(|n| n.1.to_string());
    let a = f
        .assets
        .iter()
        .find(|a| need(a).is_some_and(|n| has_cuda(&n)))
        .or_else(|| f.assets.iter().find(|a| a.name.ends_with(".zip") && need(a).is_none()))
        .ok_or_else(|| anyhow!("新しいバージョンのファイルが見つかりません"))?;
    let sha256 = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).ok_or_else(|| anyhow!("新しいバージョンが正しいものか確かめられません"))?;
    Ok(Some(Release { version, page: f.html_url, name: a.name.clone(), size: a.size, url: a.browser_download_url.clone(), sha256: sha256.into() }))
}

fn has_cuda(app: &Path, version: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::iter::once(app.join("engine")).chain(std::env::split_paths(&path)).collect();
    ["cublas64", "cublasLt64"].iter().all(|n| dirs.iter().any(|d| d.join(format!("{n}_{version}.dll")).is_file()))
}

/// 取得して中身を確かめ、入れ替えられるように広げる。途中で止めたら、次は続きから取る。
pub fn fetch(r: &Release, app: &Path, cancel: &AtomicBool, progress: impl FnMut(u64, u64)) -> Result<()> {
    let work = app.join(WORK);
    fs::create_dir_all(&work).context("アプリのフォルダに書き込めません。書き込める場所へ移してください")?;
    let part = format!("{}.part", r.name);
    for f in fs::read_dir(&work)?.flatten().filter(|f| f.path().is_file() && f.file_name() != *part) {
        fs::remove_file(f.path()).ok();
    }
    let zip = save_url(&r.url, &r.name, r.size, &r.sha256, &work, cancel, progress)?;
    let new = work.join("new");
    if new.exists() {
        fs::remove_dir_all(&new)?;
    }
    let out = extract(&zip, &new, cancel);
    fs::remove_file(&zip).ok();
    out?;
    if !new.join(EXE).is_file() || !new.join("engine/ace-server.exe").is_file() {
        bail!("新しいバージョンの中身が足りません");
    }
    Ok(())
}

/// zip の一番上のフォルダを外して広げる。
fn extract(zip: &Path, to: &Path, cancel: &AtomicBool) -> Result<()> {
    let mut z = zip::ZipArchive::new(fs::File::open(zip)?).context("新しいバージョンを展開できません")?;
    for i in 0..z.len() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            bail!("中止しました");
        }
        let mut f = z.by_index(i)?;
        // 外へ書き出そうとする名前は受け付けない
        let name = f.enclosed_name().ok_or_else(|| anyhow!("新しいバージョンの中身がおかしいため、中止しました"))?;
        let rel: PathBuf = name.components().skip(1).collect();
        if f.is_dir() || rel.as_os_str().is_empty() {
            continue;
        }
        let dst = to.join(rel);
        fs::create_dir_all(dst.parent().unwrap_or(to))?;
        std::io::copy(&mut f, &mut fs::File::create(&dst)?).context("ディスクに書けません")?;
    }
    Ok(())
}

fn files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for e in fs::read_dir(dir.join(rel))? {
        let e = e?;
        let r = rel.join(e.file_name());
        if e.file_type()?.is_dir() { files(dir, &r, out)? } else { out.push(r) }
    }
    Ok(())
}

/// 広げた新しいバージョンと入れ替える。動いている exe も、名前なら変えられる。1 つでも失敗したら全部戻す。
pub fn install(app: &Path) -> Result<()> {
    let (new, old) = (app.join(WORK).join("new"), app.join(WORK).join("old"));
    if old.exists() {
        fs::remove_dir_all(&old).context("前の更新の片付けが終わっていません。少し待ってからもう一度試してください")?;
    }
    let mut list = vec![];
    files(&new, Path::new(""), &mut list)?;
    // exe を最後にして、途中で電源が落ちても起動できるようにする
    list.sort_by_key(|f| f == Path::new(EXE));
    let mut moved: Vec<(PathBuf, PathBuf)> = vec![];
    let mut mv = |a: PathBuf, b: PathBuf| -> Result<()> {
        fs::create_dir_all(b.parent().unwrap_or(app))?;
        fs::rename(&a, &b).with_context(|| format!("入れ替えられません: {}", b.display()))?;
        moved.push((a, b));
        Ok(())
    };
    let r = list.iter().try_for_each(|f| {
        if app.join(f).exists() {
            mv(app.join(f), old.join(f))?;
        }
        mv(new.join(f), app.join(f))
    });
    if r.is_err() {
        for (a, b) in moved.iter().rev() {
            fs::rename(b, a).ok();
        }
    }
    r
}

/// 入れ替えた後の古いファイルを消す。更新した直後だけ true。
pub fn clean(app: &Path) -> bool {
    let work = app.join(WORK);
    let updated = work.join("old").join(EXE).is_file();
    // 前のアプリが終わりきるまで少し待つ
    for _ in 0..20 {
        let done = ["old", "new"].iter().all(|n| !work.join(n).exists() || fs::remove_dir_all(work.join(n)).is_ok());
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    // 取りかけが無ければ、入れ物も消える
    fs::remove_dir(&work).ok();
    updated
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn found(tag: &str) -> Found {
        let a = |n: &str| Asset { name: n.into(), size: 1, browser_download_url: String::new(), digest: Some("sha256:ab".into()) };
        Found { tag_name: tag.into(), html_url: String::new(), assets: vec![a("Kanadeic-0.10.0-needs-cuda13.zip"), a("Kanadeic-0.10.0.zip")] }
    }

    fn temp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("kanadeic-update-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: PathBuf, s: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, s).unwrap();
    }

    #[test]
    fn 新しいバージョンだけを手元に合う形で選ぶ() {
        assert!(pick(found("v0.9.0"), "0.9.0", |_| true).unwrap().is_none());
        assert!(pick(found("v0.9.0"), "0.10.0", |_| true).unwrap().is_none());
        assert!(pick(found("nightly"), "0.1.0", |_| true).unwrap().is_none());
        let r = pick(found("v0.10.0"), "0.9.0", |n| n == "13").unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.name.as_str()), ("0.10.0", "Kanadeic-0.10.0-needs-cuda13.zip"));
        assert_eq!(pick(found("v0.10.0"), "0.9.0", |_| false).unwrap().unwrap().name, "Kanadeic-0.10.0.zip");
        let mut f = found("v0.10.0");
        f.assets.iter_mut().for_each(|a| a.digest = None);
        assert!(pick(f, "0.9.0", |_| true).is_err());
    }

    #[test]
    fn 入れ替えて片付ける() {
        let app = temp();
        put(app.join(EXE), "古い");
        put(app.join("engine/a.dll"), "古い");
        put(app.join("engine/cublas64_13.dll"), "残す");
        put(app.join(".update/new").join(EXE), "新しい");
        put(app.join(".update/new/engine/a.dll"), "新しい");
        put(app.join(".update/new/docs/b.md"), "増えた");
        install(&app).unwrap();
        for (f, s) in [(EXE, "新しい"), ("engine/a.dll", "新しい"), ("docs/b.md", "増えた"), ("engine/cublas64_13.dll", "残す")] {
            assert_eq!(fs::read_to_string(app.join(f)).unwrap(), s);
        }
        assert!(clean(&app) && !app.join(WORK).exists() && !clean(&app));
        fs::remove_dir_all(app).unwrap();
    }

    #[test]
    fn 失敗したら全部元に戻る() {
        let app = temp();
        put(app.join(EXE), "古い");
        put(app.join("a.txt"), "古い");
        // 新しいフォルダを作れないよう、同じ名前のファイルを置いておく
        put(app.join("z"), "邪魔");
        put(app.join(".update/new/a.txt"), "新しい");
        put(app.join(".update/new/z/b.txt"), "新しい");
        put(app.join(".update/new").join(EXE), "新しい");
        assert!(install(&app).is_err());
        for (f, s) in [(EXE, "古い"), ("a.txt", "古い"), ("z", "邪魔"), (".update/new/a.txt", "新しい")] {
            assert_eq!(fs::read_to_string(app.join(f)).unwrap(), s);
        }
        fs::remove_dir_all(app).unwrap();
    }

    #[test]
    fn 外へ書き出す名前は断る() {
        let dir = temp();
        let make = |name: &str| {
            let mut z = zip::ZipWriter::new(fs::File::create(dir.join("a.zip")).unwrap());
            z.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(b"x").unwrap();
            z.finish().unwrap();
            extract(&dir.join("a.zip"), &dir.join("out"), &AtomicBool::new(false))
        };
        assert!(make("Kanadeic/engine/x.txt").is_ok() && dir.join("out/engine/x.txt").is_file());
        assert!(make("../../x.txt").is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
