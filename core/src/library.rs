//! 曲の保存場所。1 曲 = 1 フォルダで、中身は song.json・audio.wav・latent.bin。

use crate::edit::{Line, Section};
use crate::pcm::{Pcm, WavKind};
use crate::request::Request;
use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Score {
    /// 0〜1 の総合点
    pub total: f32,
    pub caption: Option<f32>,
    pub lyrics: Option<f32>,
    pub metadata: Option<f32>,
    pub alignment: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub created: DateTime<Local>,
    pub duration: f32,
    pub favorite: bool,
    /// 作ってから一度も再生していない
    pub fresh: bool,
    /// どうやって作ったか(生成・カバー・取り込みなど)
    pub origin: String,
    pub parent: Option<String>,
    pub request: Request,
    pub lines: Vec<Line>,
    pub sections: Vec<Section>,
    pub score: Option<Score>,
    /// 音を書き換えた(latent とは一致しない)
    pub edited: bool,
    pub note: String,
    /// 利用者が書いた説明(英語に直す前のもの)
    pub prompt: String,
    /// 使ったモデルの記録
    pub models: Vec<String>,
    /// かかった秒数
    pub took: f32,
    /// 一覧に描く小さな波形(0〜255)
    pub wave: Vec<u8>,
}

impl Default for Song {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            created: Local::now(),
            duration: 0.0,
            favorite: false,
            fresh: false,
            origin: String::new(),
            parent: None,
            request: Request::default(),
            lines: vec![],
            sections: vec![],
            score: None,
            edited: false,
            note: String::new(),
            prompt: String::new(),
            models: vec![],
            took: 0.0,
            wave: vec![],
        }
    }
}

impl Song {
    /// 裏で書き換えている間に利用者が変えたものは、今の値を残す。
    pub fn keeping(self, now: &Song) -> Self {
        Self { title: now.title.clone(), favorite: now.favorite, fresh: now.fresh, note: now.note.clone(), ..self }
    }

    pub fn is_instrumental(&self) -> bool {
        self.request.lyrics.trim().is_empty() || self.request.lyrics.trim() == crate::request::INSTRUMENTAL
    }
}

#[derive(Clone, Debug)]
pub struct Library {
    pub root: PathBuf,
}

impl Library {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn audio_path(&self, id: &str) -> PathBuf {
        self.dir(id).join("audio.wav")
    }

    /// 新しい順の一覧。壊れた曲は飛ばす。
    pub fn list(&self) -> Vec<Song> {
        let mut v: Vec<Song> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let mut s: Song = serde_json::from_slice(&std::fs::read(e.path().join("song.json")).ok()?).ok()?;
                // フォルダ名を正とする(手で写したフォルダにも対応)
                s.id = e.file_name().to_string_lossy().to_string();
                e.path().join("audio.wav").is_file().then_some(s)
            })
            .collect();
        v.sort_by(|a, b| b.created.cmp(&a.created).then(b.id.cmp(&a.id)));
        v
    }

    pub fn new_id() -> String {
        let r = uuid::Uuid::new_v4().simple().to_string();
        format!("{}-{}", Local::now().format("%Y%m%d-%H%M%S"), &r[..6])
    }

    fn write_audio(path: &Path, pcm: &Pcm) -> Result<()> {
        // 0 dB を超える音は、つぶさないよう浮動小数で残す
        let kind = if pcm.peak() > 0.99999 { WavKind::F32 } else { WavKind::I24 };
        crate::write_atomic(path, &pcm.to_wav(kind)?).with_context(|| format!("保存できません: {}", path.display()))
    }

    /// 新しい曲として保存する。
    pub fn add(&self, mut song: Song, pcm: &Pcm, latent: Option<&[u8]>) -> Result<Song> {
        if song.id.is_empty() {
            song.id = Self::new_id();
        }
        song.duration = pcm.seconds();
        song.wave = thumbnail(pcm);
        let dir = self.dir(&song.id);
        std::fs::create_dir_all(&dir).with_context(|| format!("フォルダを作れません: {}", dir.display()))?;
        Self::write_audio(&dir.join("audio.wav"), pcm)?;
        if let Some(l) = latent {
            crate::write_atomic(&dir.join("latent.bin"), l)?;
        }
        self.save(&song)?;
        Ok(song)
    }

    pub fn save(&self, song: &Song) -> Result<()> {
        crate::write_atomic(&self.dir(&song.id).join("song.json"), &serde_json::to_vec_pretty(song)?)?;
        Ok(())
    }

    /// 編集結果で上書きする。最初の音は original.wav として残す。
    pub fn overwrite(&self, song: &mut Song, pcm: &Pcm) -> Result<()> {
        let dir = self.dir(&song.id);
        let (audio, orig) = (dir.join("audio.wav"), dir.join("original.wav"));
        if !orig.exists() && audio.exists() {
            std::fs::copy(&audio, &orig)?;
            std::fs::copy(dir.join("song.json"), dir.join("original.json"))?;
        }
        Self::write_audio(&audio, pcm)?;
        song.duration = pcm.seconds();
        song.wave = thumbnail(pcm);
        song.edited = true;
        self.save(song)
    }

    pub fn has_original(&self, id: &str) -> bool {
        self.dir(id).join("original.wav").is_file()
    }

    /// 上書き前の音と歌詞の時刻に戻す。題名やお気に入りは今のまま。
    pub fn restore(&self, song: &mut Song) -> Result<()> {
        let dir = self.dir(&song.id);
        let old: Song = serde_json::from_slice(&std::fs::read(dir.join("original.json"))?)?;
        std::fs::copy(dir.join("original.wav"), dir.join("audio.wav"))?;
        song.lines = old.lines;
        song.sections = old.sections;
        song.duration = old.duration;
        song.edited = old.edited;
        song.wave = old.wave;
        self.save(song)?;
        std::fs::remove_file(dir.join("original.wav"))?;
        std::fs::remove_file(dir.join("original.json"))?;
        Ok(())
    }

    pub fn load_audio(&self, id: &str) -> Result<Pcm> {
        Pcm::from_wav(&std::fs::read(self.audio_path(id)).context("曲の音が見つかりません")?)
    }

    /// 音と一致する latent。編集済みの曲では使えない。
    pub fn latent(&self, song: &Song) -> Option<Vec<u8>> {
        if song.edited { None } else { std::fs::read(self.dir(&song.id).join("latent.bin")).ok() }
    }

    /// ごみ箱へ移す。
    pub fn delete(&self, id: &str) -> Result<()> {
        let dir = self.dir(id);
        if !id.is_empty() && dir.join("song.json").is_file() {
            trash::delete(&dir).context("ごみ箱へ移せません")?;
        }
        Ok(())
    }
}

/// 一覧用に、全体を 96 本の棒に縮める。
fn thumbnail(pcm: &Pcm) -> Vec<u8> {
    let n = pcm.len().div_ceil(96).max(1);
    let v: Vec<f32> = pcm.chunks(n).map(|c| (c.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / c.len() as f32).sqrt()).collect();
    let top = v.iter().fold(1e-6f32, |m, x| m.max(*x));
    v.iter().map(|x| (x / top * 255.0) as u8).collect()
}

/// 題名が無いときの仮の名前。歌詞の最初の行か、説明文の頭を使う。
pub fn auto_title(caption: &str, lyrics: &str) -> String {
    let line = lyrics.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('['));
    let src = line.unwrap_or_else(|| caption.split([',', '.', '。', '、', '\n']).next().unwrap_or("").trim());
    let t: String = src.chars().take(28).collect();
    if t.is_empty() { "無題".into() } else { t }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 保存して上書きして元に戻せる() {
        let root = std::env::temp_dir().join(format!("kanadeic-{}", uuid::Uuid::new_v4()));
        let lib = Library::new(&root);
        let a: Pcm = vec![[0.25, -0.25]; 4800].into();
        let mut s = lib.add(Song { title: "試し".into(), ..Default::default() }, &a, Some(b"abc")).unwrap();
        assert_eq!(lib.list(), vec![s.clone()]);
        assert_eq!(lib.latent(&s).unwrap(), b"abc");
        lib.overwrite(&mut s, &vec![[1.5, 0.0]; 2400].into()).unwrap();
        assert!(lib.latent(&s).is_none() && lib.has_original(&s.id));
        assert_eq!(lib.load_audio(&s.id).unwrap()[0][0], 1.5);
        let heard = Song { title: "聴いた".into(), fresh: false, ..s.clone() };
        let late = Song { fresh: true, duration: 9.0, ..s.clone() }.keeping(&heard);
        assert_eq!((late.title.as_str(), late.fresh, late.duration), ("聴いた", false, 9.0));
        s.title = "新しい名".into();
        lib.restore(&mut s).unwrap();
        let l = &lib.list()[0];
        assert_eq!((l.title.as_str(), l.duration, l.edited, lib.has_original(&l.id)), ("新しい名", 0.1, false, false));
        assert_eq!(lib.load_audio(&s.id).unwrap().len(), 4800);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(auto_title("pop, bright", "[Verse]\n朝が来る\n"), "朝が来る");
        assert_eq!(auto_title("pop, bright", "[Instrumental]"), "pop");
    }
}
