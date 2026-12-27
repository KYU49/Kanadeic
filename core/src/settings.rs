//! 利用者の設定。`%USERPROFILE%\.kanadeic\settings.json` に保存する。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 初回の案内を終えたか
    pub ready: bool,
    pub models_dir: PathBuf,
    pub library_dir: PathBuf,
    pub adapters_dir: PathBuf,
    /// 空なら自動で探す
    pub engine_dir: PathBuf,
    /// ggml の装置名。空なら自動
    pub device: String,
    pub keep_loaded: bool,
    pub vae_chunk: u32,
    pub volume: f32,
    /// 再生の速さ(倍)
    pub speed: f32,
    /// 画面の言語 ja / en / zh / ko
    pub language: String,
    pub dark: bool,
    /// 曲が終わったら次の曲へ進む
    pub play_next: bool,
    /// 編集画面で止めたら、再生を始めた位置へ戻る
    pub play_back: bool,
    /// 段階ごとに使うモデル(空なら GPU から自動)
    pub turbo_model: String,
    pub sft_model: String,
    pub base_model: String,
    pub lm_model: String,
    pub vae_model: String,
    /// 英訳と作詞に使う Gemma 4。まだ持っていないものも選べる
    pub text_model: String,
    /// GPU 階層の手動指定(空なら自動)
    pub tier: String,
    /// 英語以外の説明を、英語に直してから渡す
    pub translate: bool,
    pub auto_lrc: bool,
    pub auto_score: bool,
    /// 書き出しを 44.1 kHz にする(切なら作ったままの 48 kHz)
    pub cd_rate: bool,
    /// 書き出した音の隣に、作り方を JSON で添える
    pub export_json: bool,
    pub score_scale: f32,
    /// 前回の生成フォーム
    pub form: serde_json::Value,
    pub train: serde_json::Value,
    /// 画面ごとの続き(選んだ曲、書きかけ、検索の言葉など)
    pub view: serde_json::Map<String, serde_json::Value>,
    pub trainer_dir: PathBuf,
    /// 外のプログラムや AI からの依頼を受け付けるか(この PC の中だけ)
    pub api: bool,
    pub api_port: u16,
    /// 起動したとき、新しいバージョンが出ていないか調べる(1 日 1 回まで)
    pub update_check: bool,
    /// 最後に調べた日
    pub update_seen: String,
}

impl Default for Settings {
    fn default() -> Self {
        let home = home();
        Self {
            ready: false,
            models_dir: home.join("Kanadeic").join("models"),
            library_dir: home.join("Music").join("Kanadeic"),
            adapters_dir: home.join("Kanadeic").join("adapters"),
            engine_dir: PathBuf::new(),
            device: String::new(),
            keep_loaded: false,
            vae_chunk: 0,
            volume: 0.5,
            speed: 1.0,
            language: "ja".into(),
            dark: false,
            play_next: false,
            play_back: false,
            turbo_model: String::new(),
            sft_model: String::new(),
            base_model: String::new(),
            lm_model: String::new(),
            vae_model: String::new(),
            text_model: String::new(),
            tier: String::new(),
            translate: true,
            auto_lrc: true,
            auto_score: false,
            cd_rate: false,
            export_json: false,
            score_scale: 0.5,
            form: serde_json::Value::Null,
            train: serde_json::Value::Null,
            view: Default::default(),
            trainer_dir: config_dir().join("ACE-Step-1.5"),
            api: false,
            api_port: 17860,
            update_check: true,
            update_seen: String::new(),
        }
    }
}

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 設定の置き場所。試験では KANADEIC_HOME で差し替える。
pub fn config_dir() -> PathBuf {
    std::env::var_os("KANADEIC_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".kanadeic"))
}

impl Settings {
    pub fn export_rate(&self) -> u32 {
        if self.cd_rate { 44100 } else { crate::pcm::RATE }
    }

    pub fn load() -> Self {
        let path = config_dir().join("settings.json");
        match std::fs::read(&path) {
            Ok(b) => {
                let mut s: Self = serde_json::from_slice(&b).unwrap_or_else(|_| {
                    // 壊れた設定は消さずに退避する
                    let _ = std::fs::rename(&path, path.with_extension("broken.json"));
                    Self::default()
                });
                if s.trainer_dir.as_os_str().is_empty() {
                    s.trainer_dir = Self::default().trainer_dir;
                }
                s
            }
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        crate::write_atomic(&dir.join("settings.json"), &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// エンジン(ace-server)のフォルダを探す。
    pub fn find_engine(&self) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let here = exe.parent()?;
        let mut dirs = vec![self.engine_dir.clone(), here.join("engine"), here.to_path_buf()];
        for up in here.ancestors().skip(1).take(4) {
            dirs.push(up.join("engine").join("bin"));
        }
        dirs.into_iter().find(|d| !d.as_os_str().is_empty() && server_exe(d).is_file())
    }
}

pub fn server_exe(dir: &Path) -> PathBuf {
    dir.join(format!("ace-server{}", std::env::consts::EXE_SUFFIX))
}
