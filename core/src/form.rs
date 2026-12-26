//! 画面の入力(人が選ぶ言葉)を、エンジンへの依頼に直す。

use crate::edit::{Doc, Line, Section, samples};
use crate::generate::{Finish, Input, Job, lyrics_text};
use crate::gpu::{Role, Tier};
use crate::models::{self, Local};
use crate::pcm::Pcm;
use crate::request::{INSTRUMENTAL, Request, seeds};
use crate::settings::Settings;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Task {
    #[default]
    New,
    Cover,
    Remix,
    Extend,
    Repaint,
    Restyle,
    Complete,
    AddPart,
    Extract,
}

impl Task {
    pub const ALL: [Task; 9] =
        [Task::New, Task::Cover, Task::Remix, Task::Extend, Task::Repaint, Task::Restyle, Task::Complete, Task::AddPart, Task::Extract];

    pub fn label(self) -> &'static str {
        match self {
            Task::New => "新しく作る",
            Task::Cover => "カバー",
            Task::Remix => "リミックス",
            Task::Extend => "続きを作る",
            Task::Repaint => "一部を作り直す",
            Task::Restyle => "雰囲気を変える",
            Task::Complete => "伴奏・歌を付ける",
            Task::AddPart => "パートを足す",
            Task::Extract => "パートを抜き出す",
        }
    }

    pub fn needs_source(self) -> bool {
        self != Task::New
    }

    /// base モデルでしかできない作業。
    pub fn needs_base(self) -> bool {
        matches!(self, Task::Complete | Task::AddPart | Task::Extract)
    }

    /// 1 つの曲を直す作業か。範囲を選べ、結果を元の曲のバリアントにできる。
    pub fn uses_range(self) -> bool {
        matches!(self, Task::Repaint | Task::Restyle | Task::AddPart)
    }

    pub fn uses_lyrics(self) -> bool {
        self != Task::Extract
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Voice {
    #[default]
    Any,
    Female,
    Male,
    Duet,
    Choir,
    None,
}

impl Voice {
    pub const ALL: [Voice; 6] = [Voice::Any, Voice::Female, Voice::Male, Voice::Duet, Voice::Choir, Voice::None];

    pub fn label(self) -> &'static str {
        match self {
            Voice::Any => "おまかせ",
            Voice::Female => "女声",
            Voice::Male => "男声",
            Voice::Duet => "男女",
            Voice::Choir => "合唱",
            Voice::None => "歌なし",
        }
    }

    fn words(self) -> &'static str {
        match self {
            Voice::Any => "",
            Voice::Female => "female vocal",
            Voice::Male => "male vocal",
            Voice::Duet => "male and female duet vocals",
            Voice::Choir => "choir vocals",
            Voice::None => "instrumental, no vocals",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effort {
    Fast,
    #[default]
    Standard,
    High,
}

impl Effort {
    pub const ALL: [Effort; 3] = [Effort::Fast, Effort::Standard, Effort::High];

    pub fn label(self) -> &'static str {
        match self {
            Effort::Fast => "速い",
            Effort::Standard => "標準",
            Effort::High => "高品質",
        }
    }
}

/// 詳しい設定。0 や空は「自動」。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    pub model: String,
    pub lm: String,
    pub steps: f32,
    pub guidance: f32,
    pub shift: f32,
    pub solver: String,
    pub timesteps: String,
    pub cfg_start: f32,
    pub cfg_end: f32,
    pub adg: bool,
    pub norm_threshold: f32,
    pub ema: f32,
    /// "auto" / "off" / low / high / double / pix
    pub dcw: String,
    pub dcw_low: f32,
    pub dcw_high: f32,
    pub wavelet: String,
    pub latent_shift: f32,
    pub latent_rescale: f32,
    pub retake_seed: String,
    pub retake_variance: f32,

    pub think: bool,
    pub think_each: bool,
    pub lm_chunk: f32,
    pub cot_metas: bool,
    pub cot_caption: bool,
    pub cot_language: bool,
    pub lm_temperature: f32,
    pub lm_cfg: f32,
    pub lm_top_p: f32,
    pub lm_top_k: f32,
    pub lm_seed: String,
    pub codes: String,
    /// 設計図(音声コード)に従う度合い。下げるほど後半の仕上げを自由に作る
    pub codes_strength: f32,

    pub normalize: bool,
    pub normalize_db: f32,
    pub fade_in: f32,
    pub fade_out: f32,
}

impl Default for Advanced {
    fn default() -> Self {
        Self {
            model: String::new(),
            lm: String::new(),
            steps: 0.0,
            guidance: 0.0,
            shift: 0.0,
            solver: "euler".into(),
            timesteps: String::new(),
            cfg_start: 0.0,
            cfg_end: 1.0,
            adg: false,
            norm_threshold: 0.0,
            ema: 0.0,
            dcw: "auto".into(),
            dcw_low: 0.05,
            dcw_high: 0.02,
            wavelet: "haar".into(),
            latent_shift: 0.0,
            latent_rescale: 1.0,
            retake_seed: String::new(),
            retake_variance: 0.0,
            think: true,
            think_each: true,
            lm_chunk: 8.0,
            cot_metas: true,
            // LM が書き換えると頼んだ内容から離れやすいので、使うかは選んでもらう
            cot_caption: false,
            cot_language: true,
            lm_temperature: 0.85,
            lm_cfg: 2.0,
            lm_top_p: 0.9,
            lm_top_k: 0.0,
            lm_seed: String::new(),
            codes: String::new(),
            codes_strength: 1.0,
            normalize: true,
            normalize_db: -1.0,
            fade_in: 0.0,
            fade_out: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Form {
    pub task: Task,
    pub title: String,
    pub caption: String,
    pub negative: String,
    pub voice: Voice,
    /// 伴奏を付けない(歌声だけ)
    pub vocals_only: bool,
    pub lyrics: String,
    /// 歌詞を AI に書いてもらう
    pub auto_lyrics: bool,
    pub language: String,
    /// 0 = 自動
    pub duration: f32,
    /// 長さを歌詞の量に合わせて決めるか
    pub auto_length: bool,
    pub bpm: f32,
    pub key: String,
    pub time: String,
    pub effort: Effort,
    pub count: f32,
    pub seeds: String,

    /// 作り直す範囲(秒)
    pub range: Option<(f32, f32)>,
    /// 結果を元の曲のバリアントにする(false なら別の曲)
    pub apply: bool,
    pub cover_strength: f32,
    /// カバーで、元の音そのものをどれだけ残すか
    pub cover_keep: f32,
    pub remix_change: f32,
    /// リミックスで、元の流れにどれだけ従うか
    pub remix_follow: f32,
    pub repaint_mode: String,
    pub repaint_strength: f32,
    pub extend_before: bool,
    pub extend_len: f32,
    /// 継ぎ目を自然にするため、元の曲を何秒さかのぼって作り直すか
    pub extend_overlap: f32,
    pub restyle_change: f32,
    /// 流れを保つ方式(sft / base モデルを使う)
    pub restyle_flow: bool,
    /// 変え始める所(0 = 最初から)
    pub restyle_from: f32,
    /// 何回分を平均してならすか
    pub restyle_avg: f32,
    /// 元の曲の説明と歌詞。空なら曲に付いているものを使う
    pub source_caption: String,
    pub source_lyrics: String,
    pub tracks: Vec<String>,

    pub adapter: String,
    pub adapter_scale: f32,
    pub adv: Advanced,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            task: Task::New,
            title: String::new(),
            caption: String::new(),
            negative: String::new(),
            voice: Voice::Any,
            vocals_only: false,
            lyrics: String::new(),
            auto_lyrics: true,
            language: String::new(),
            duration: 120.0,
            auto_length: true,
            bpm: 0.0,
            key: String::new(),
            time: String::new(),
            effort: Effort::Standard,
            count: 2.0,
            seeds: String::new(),
            range: None,
            apply: true,
            cover_strength: 0.8,
            cover_keep: 0.0,
            remix_change: 0.8,
            remix_follow: 1.0,
            repaint_mode: "balanced".into(),
            repaint_strength: 0.5,
            extend_before: false,
            extend_len: 30.0,
            extend_overlap: 2.0,
            restyle_change: 0.7,
            restyle_flow: false,
            restyle_from: 0.0,
            restyle_avg: 1.0,
            source_caption: String::new(),
            source_lyrics: String::new(),
            tracks: vec!["vocals".into()],
            adapter: String::new(),
            adapter_scale: 1.0,
            adv: Advanced::default(),
        }
    }
}

/// 元にする曲。
#[derive(Clone, Default)]
pub struct SourceSong {
    pub input: Input,
    pub request: Request,
    pub lines: Vec<Line>,
    pub sections: Vec<Section>,
}

/// 結果を元の曲のどこへはめるか(秒)。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Splice {
    /// 結果の中の開始位置
    pub from: f32,
    pub start: f32,
    pub end: f32,
    /// 元の範囲と音量をそろえるか
    pub level: bool,
    /// 置き換えずに重ねるか
    pub add: bool,
    /// 利用者が選んだ範囲(start〜end は、なじませる分を足したもの)
    pub core: (f32, f32),
}

pub struct Plan {
    pub job: Job,
    pub splice: Option<Splice>,
    /// はめ込む先の曲
    pub base: Option<Doc>,
}

/// 手元のモデルから、役割に合うものを選ぶ。
pub struct Models {
    pub local: Vec<Local>,
    pub tier: Tier,
    pub settings: Settings,
}

impl Models {
    /// 音から説明や歌詞を読み取る依頼の下地。
    pub fn reader(&self) -> Result<Request> {
        Ok(Request { synth_model: self.pick(Role::Turbo)?, lm_model: self.pick(Role::Lm)?, vae: self.pick(Role::Vae)?, ..Default::default() })
    }

    /// 設定での指定 → 推奨 → 似た種類で一番大きいもの、の順で探す。
    pub fn pick(&self, role: Role) -> Result<String> {
        let s = &self.settings;
        let chosen = match role {
            Role::Turbo => s.turbo_model.clone(),
            Role::Sft => s.sft_model.clone(),
            Role::Base => s.base_model.clone(),
            Role::Lm => s.lm_model.clone(),
            Role::Vae => s.vae_model.clone(),
            Role::Text => s.text_model.clone(),
            _ => String::new(),
        };
        // 文章用のモデルは、ほかのフォルダのものもそのまま使える
        if role == Role::Text && std::path::Path::new(&chosen).is_absolute() && std::path::Path::new(&chosen).is_file() {
            return Ok(chosen);
        }
        let has = |n: &str| self.local.iter().any(|m| m.name == n);
        if has(&chosen) {
            return Ok(chosen);
        }
        let want = self.tier.file(role);
        if has(&want) {
            return Ok(want);
        }
        let like = |n: &str| match role {
            Role::Turbo => models::is_turbo(n),
            Role::Sft => n.contains("sft") && !models::is_turbo(n),
            Role::Base => models::is_base(n),
            _ => true,
        };
        let xl_base = |n: &str| role == Role::Base && n.contains("-xl-");
        let limit = (self.tier.min_gb.max(4.0) * 0.8 * (1u64 << 30) as f32) as u64;
        let mut v: Vec<&Local> = self.local.iter().filter(|m| m.kind == role.kind() && like(&m.name)).collect();
        // VRAM に収まる中で一番大きいもの。どれも大きすぎるなら一番小さいもの
        v.sort_by_key(|m| if m.size <= limit { (xl_base(&m.name) as u8, u64::MAX - m.size) } else { (2, m.size) });
        match v.first() {
            Some(m) => Ok(m.name.clone()),
            None => bail!("モデル {want} がありません。設定の「モデル」から入れてください"),
        }
    }

    /// LoRA の大きさに合わせて、同じ系統の XL 版 / 2B 版に差し替える。
    pub fn sized(&self, name: &str, xl: bool) -> Result<String> {
        if name.contains("-xl-") == xl {
            return Ok(name.to_string());
        }
        let want = if xl { name.replacen("acestep-v15-", "acestep-v15-xl-", 1) } else { name.replacen("-xl-", "-", 1) };
        // 量子化の違いは問わない
        let stem = |n: &str| n.split("-Q").next().unwrap_or(n).split("-BF16").next().unwrap_or(n).to_string();
        let mut v: Vec<&Local> = self.local.iter().filter(|l| l.kind == models::Kind::Dit && stem(&l.name) == stem(&want)).collect();
        v.sort_by_key(|l| (l.name != want, l.size));
        match v.first() {
            Some(l) => Ok(l.name.clone()),
            None => bail!("この LoRA は大きさの違うモデル用です。設定の「モデル」から {want} を入れてください"),
        }
    }

    /// すぐに使えるか(役割に合うものが 1 つでもあるか)。
    pub fn has(&self, role: Role) -> bool {
        self.pick(role).is_ok()
    }
}

/// 歌詞の文字から言語を見当づける。分からなければ空(LM に任せる)。
pub fn guess_language(text: &str) -> &'static str {
    let any = |f: fn(char) -> bool| text.chars().any(f);
    if any(|c| ('\u{3040}'..='\u{30ff}').contains(&c)) {
        "ja"
    } else if any(|c| ('\u{ac00}'..='\u{d7a3}').contains(&c)) {
        "ko"
    } else if any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        "zh"
    } else {
        ""
    }
}

/// 範囲の歌詞だけを書き換えた全文を作る。
pub fn replace_lyrics(lines: &[Line], sections: &[Section], range: (f32, f32), text: &str) -> String {
    let inside = |l: &Line| {
        let m = (l.start + l.end) / 2.0;
        m >= range.0 && m < range.1
    };
    let mut v: Vec<Line> = lines.iter().filter(|l| !inside(l)).cloned().collect();
    let new: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let step = (range.1 - range.0) / (new.len().max(1)) as f32;
    // 書き込んだ [Chorus] などの見出しは、そのままの位置に残す
    v.extend(new.iter().enumerate().map(|(i, t)| Line { text: t.to_string(), start: range.0 + step * i as f32, end: range.0 + step * (i + 1) as f32 }));
    v.sort_by(|a, b| a.start.total_cmp(&b.start));
    let tagged = new.iter().any(|t| t.starts_with('['));
    let secs: Vec<Section> = sections.iter().filter(|s| !(tagged && s.start >= range.0 && s.start < range.1)).cloned().collect();
    lyrics_text(&v, &secs)
}

/// モデルが作り直せる単位(0.04 秒)で、範囲をすべて含むように広げる。曲の終わりは越えない。
fn whole_frames((a, b): (f32, f32), total: f32) -> (f32, f32) {
    const HZ: f32 = 25.0;
    let last = (total * HZ + 0.01).floor();
    let a = (a * HZ + 0.01).floor().min(last - 1.0).max(0.0);
    let b = (b * HZ - 0.01).ceil().clamp(a + 1.0, last.max(a + 1.0));
    // エンジンは端数を切り捨てて読むので、わずかに先を指す
    (((a + 0.05) / HZ), ((b + 0.05) / HZ).min(total))
}

/// 範囲の中の歌詞。
pub fn lyrics_in(lines: &[Line], range: (f32, f32)) -> String {
    let v: Vec<&str> = lines
        .iter()
        .filter(|l| {
            let m = (l.start + l.end) / 2.0;
            m >= range.0 && m < range.1
        })
        .map(|l| l.text.as_str())
        .collect();
    v.join("\n")
}

fn join(parts: &[&str]) -> String {
    let mut out = String::new();
    for p in parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        // 文の終わりのあとに読点を重ねない
        out += if out.is_empty() { "" } else if out.ends_with(['。', '.', '!', '?', '!', '?']) { " " } else { ", " };
        out += p;
    }
    out
}

impl Form {
    fn words(&self) -> String {
        join(&[self.voice.words(), if self.vocals_only { "a cappella, solo voice, no instruments" } else { "" }])
    }

    pub fn full_caption(&self) -> String {
        join(&[&self.caption, &self.words()])
    }

    /// 実際に使うモデル名。
    pub fn model(&self, m: &Models) -> Result<String> {
        let name = self.model_plain(m)?;
        match crate::train::adapter_is_xl(&m.settings.adapters_dir, &self.adapter) {
            Some(xl) if !self.adapter.is_empty() => m.sized(&name, xl),
            _ => Ok(name),
        }
    }

    fn model_plain(&self, m: &Models) -> Result<String> {
        if !self.adv.model.is_empty() && !(self.task.needs_base() && !models::is_base(&self.adv.model)) {
            return Ok(self.adv.model.clone());
        }
        if self.task.needs_base() {
            return m.pick(Role::Base);
        }
        if self.task == Task::Restyle && self.restyle_flow {
            return m.pick(Role::Sft).or_else(|_| m.pick(Role::Base));
        }
        match self.effort {
            Effort::High => m.pick(Role::Sft).or_else(|_| m.pick(Role::Base)),
            _ => m.pick(Role::Turbo),
        }
    }

    /// 元の曲から作ったものの名前。「夜明け(カバー)」「夜明け(ドラム)」のように、何をしたかを添える。
    pub fn derived_title(&self, source: &str) -> String {
        let part = |t: &str| crate::request::TRACKS.iter().find(|x| x.0 == t).map(|x| x.1);
        let what = match self.task {
            Task::Extract | Task::AddPart => self.tracks.first().and_then(|t| part(t)).unwrap_or(self.task.label()),
            _ => self.task.label(),
        };
        // 作り直しを重ねても、かっこが増え続けないようにする
        let known = |s: &str| Task::ALL.iter().any(|t| t.label() == s) || crate::request::TRACKS.iter().any(|t| t.1 == s);
        let base = source.strip_suffix(')').and_then(|s| s.rsplit_once('(')).filter(|(_, l)| known(l)).map_or(source, |(b, _)| b);
        format!("{base}({what})")
    }

    pub fn lm(&self, m: &Models) -> Result<String> {
        if !self.adv.lm.is_empty() {
            Ok(self.adv.lm.clone())
        } else if self.effort == Effort::Fast {
            m.pick(Role::LmFast)
        } else {
            m.pick(Role::Lm)
        }
    }

    /// 自動のときのステップ数と guidance。
    pub fn auto_steps(&self, model: &str) -> (i32, f32) {
        if models::is_turbo(model) {
            (8, 1.0)
        } else {
            let s = match self.effort {
                Effort::Fast => 25,
                Effort::Standard => 40,
                Effort::High => 60,
            };
            (s, 7.0)
        }
    }

    /// 全タスクに共通の部分。
    fn base_request(&self, m: &Models) -> Result<Request> {
        let a = &self.adv;
        let model = self.model(m)?;
        let turbo = models::is_turbo(&model);
        let (steps, guidance) = self.auto_steps(&model);
        let int = |s: &str| s.trim().parse::<i64>().unwrap_or(-1);
        let mut r = Request {
            caption: self.full_caption(),
            vocal_language: self.language.clone(),
            bpm: self.bpm as i32,
            keyscale: self.key.clone(),
            timesignature: self.time.clone(),
            lm_seed: int(&a.lm_seed),
            lm_temperature: a.lm_temperature,
            lm_cfg_scale: a.lm_cfg,
            lm_top_p: a.lm_top_p,
            lm_top_k: a.lm_top_k as i32,
            lm_negative_prompt: self.negative.clone(),
            use_cot_caption: a.cot_caption,
            use_cot_metas: a.cot_metas,
            use_cot_language: a.cot_language,
            audio_codes: a.codes.trim().to_string(),
            inference_steps: if a.steps > 0.0 { a.steps as i32 } else { steps },
            guidance_scale: if a.guidance > 0.0 { a.guidance } else { guidance },
            shift: a.shift,
            solver: a.solver.clone(),
            custom_timesteps: a.timesteps.trim().to_string(),
            cfg_interval_start: a.cfg_start,
            cfg_interval_end: a.cfg_end,
            use_adg: a.adg,
            velocity_norm_threshold: a.norm_threshold,
            velocity_ema_factor: a.ema,
            dcw_wavelet: a.wavelet.clone(),
            latent_shift: a.latent_shift,
            latent_rescale: a.latent_rescale,
            retake_seed: int(&a.retake_seed),
            retake_variance: a.retake_variance,
            // turbo は guidance を使わないので、入れないものは LM 側だけに効く
            dit_negative_prompt: if turbo { String::new() } else { self.negative.clone() },
            synth_model: model,
            vae: m.pick(Role::Vae)?,
            adapter: self.adapter.clone(),
            adapter_scale: self.adapter_scale,
            ..Default::default()
        };
        // 公式と同じく、自動なら turbo のときだけ DCW を使う
        let dcw = if a.dcw == "auto" { if turbo { "double" } else { "off" } } else { a.dcw.as_str() };
        if dcw != "off" {
            r.dcw_mode = dcw.into();
            r.dcw_scaler = if a.dcw == "auto" { 0.05 } else { a.dcw_low };
            r.dcw_high_scaler = if a.dcw == "auto" { 0.02 } else { a.dcw_high };
        }
        Ok(r)
    }

    /// 作詞や説明の書き直しを LM に頼む依頼。mode は inspire(下書き)か format(整える)。
    pub fn assist(&self, m: &Models, mode: &str) -> Result<Request> {
        let mut r = self.base_request(m)?;
        r.lyrics = self.own_lyrics();
        r.duration = self.seconds();
        r.lm_model = self.lm(m)?;
        r.lm_mode = mode.into();
        r.caption = self.caption.trim().to_string();
        r.audio_codes = String::new();
        if r.vocal_language.is_empty() {
            r.vocal_language = guess_language(&format!("{}{}", self.lyrics, if mode == "inspire" { &self.caption } else { "" })).into();
        }
        if r.caption.is_empty() && r.lyrics.is_empty() {
            bail!("先に、どんな曲にするかを書いてください");
        }
        Ok(r)
    }

    /// 作る長さ。自動なら説明に書かれた長さ、それも無ければ 0(歌詞の量などで決める)。
    pub fn seconds(&self) -> f32 {
        if self.auto_length { crate::writer::asked(&self.caption) } else { self.duration.max(10.0) }
    }

    fn own_lyrics(&self) -> String {
        if self.voice == Voice::None { INSTRUMENTAL.into() } else { self.lyrics.trim().to_string() }
    }

    /// 入力をエンジンへの依頼にする。
    pub fn plan(&self, m: &Models, src: Option<&SourceSong>, refs: Vec<Pcm>, set: &Settings) -> Result<Plan> {
        m.pick(Role::TextEnc)?;
        let src = match (self.task.needs_source(), src) {
            (true, None) => bail!("元にする曲を選んでください"),
            (true, s) => s,
            (false, _) => None,
        };
        let total = src.map_or(0.0, |s| s.input.pcm.seconds());
        let n = (self.count as usize).clamp(1, 32);
        let mut r = self.base_request(m)?;
        let mut splice = None;
        let mut input = src.map(|s| s.input.clone());
        let mut align = set.auto_lrc;
        let mut score = set.auto_score;
        let mut timed = None;
        let mut vocals_only = None;
        let mut refs = refs;
        let a = &self.adv;
        let mut finish = Finish { normalize: a.normalize.then_some(a.normalize_db), fade_in: a.fade_in, fade_out: a.fade_out, only: None };

        match self.task {
            Task::New => {
                r.lyrics = self.own_lyrics();
                if self.voice != Voice::None && (self.auto_lyrics || r.lyrics.is_empty()) {
                    // 空のままにすると LM が歌詞から書く
                    r.lyrics = String::new();
                }
                r.duration = self.seconds();
                r.audio_cover_strength = a.codes_strength;
                if self.auto_length && !r.audio_codes.is_empty() {
                    // 設計図が決まっているなら、長さもそれに合わせる(1 秒に 5 個)
                    r.duration = r.audio_codes.split(',').filter(|c| !c.trim().is_empty()).count() as f32 / 5.0;
                }
                if r.lyrics.is_empty() && !a.think {
                    bail!("歌詞をおまかせにするには「設計図を考える(LM)」をオンにしてください");
                }
                if r.caption.is_empty() && r.lyrics.is_empty() {
                    bail!("どんな曲にするか、説明か歌詞を書いてください");
                }
                // 歌詞があれば generate が量に合わせて決める。無ければ LM に任せる
                if r.duration <= 0.0 && r.lyrics == INSTRUMENTAL && !(a.think && a.cot_metas) {
                    r.duration = 120.0;
                }
                if a.think || !r.lyrics.is_empty() {
                    r.lm_model = self.lm(m)?;
                }
                if self.vocals_only && self.voice != Voice::None {
                    vocals_only = Some(m.pick(Role::Base)?);
                }
            }
            Task::Cover | Task::Remix => {
                let s = src.unwrap();
                r.lyrics = if self.lyrics.trim().is_empty() && self.voice != Voice::None { s.request.lyrics.clone() } else { self.own_lyrics() };
                if r.caption.is_empty() {
                    r.caption = s.request.caption.clone();
                }
                if self.task == Task::Cover {
                    r.task_type = "cover".into();
                    r.audio_cover_strength = self.cover_strength;
                    r.cover_noise_strength = self.cover_keep;
                } else {
                    r.task_type = "cover-nofsq".into();
                    r.audio_cover_strength = self.remix_follow;
                    r.cover_noise_strength = 1.0 - self.remix_change;
                    if refs.is_empty() {
                        refs.push(s.input.pcm.clone());
                    }
                }
                if r.bpm == 0 {
                    r.bpm = s.request.bpm;
                }
            }
            Task::Extend => {
                let s = src.unwrap();
                let old = if s.lines.is_empty() { s.request.lyrics.clone() } else { lyrics_text(&s.lines, &s.sections) };
                let old = if old == INSTRUMENTAL { String::new() } else { old };
                let new = if self.voice == Voice::None { "[Instrumental]".to_string() } else { self.lyrics.trim().to_string() };
                let lap = self.extend_overlap.min(total / 2.0).max(0.0);
                let (before, after) = if self.extend_before {
                    r.repainting_start = -self.extend_len;
                    r.repainting_end = lap;
                    (new, old)
                } else {
                    r.repainting_start = total - lap;
                    r.repainting_end = total + self.extend_len;
                    (old, new)
                };
                r.lyrics = [before, after].iter().filter(|t| !t.is_empty()).cloned().collect::<Vec<_>>().join("\n\n");
                if r.lyrics.is_empty() {
                    r.lyrics = INSTRUMENTAL.into();
                }
                r.task_type = "repaint".into();
                r.set_repaint_mode("balanced", 0.5);
                self.inherit(&mut r, s);
                finish.normalize = None;
            }
            Task::Repaint => {
                let s = src.unwrap();
                let (start, end) = self.range_in(total)?;
                r.lyrics = if self.voice == Voice::None && s.lines.is_empty() {
                    INSTRUMENTAL.into()
                } else if s.lines.is_empty() {
                    // 位置が分からない曲では、欄の歌詞を全文として使う
                    if self.lyrics.trim().is_empty() { s.request.lyrics.clone() } else { self.lyrics.trim().into() }
                } else {
                    let new = if self.voice == Voice::None { "" } else { self.lyrics.trim() };
                    replace_lyrics(&s.lines, &s.sections, (start, end), new)
                };
                if r.lyrics.is_empty() {
                    r.lyrics = INSTRUMENTAL.into();
                }
                r.task_type = "repaint".into();
                (r.repainting_start, r.repainting_end) = whole_frames((start, end), total);
                r.set_repaint_mode(&self.repaint_mode, self.repaint_strength);
                self.inherit(&mut r, s);
                finish = Finish { normalize: None, fade_in: 0.0, fade_out: 0.0, only: None };
                if self.apply {
                    // 境目のなじませ分だけ広めに差し替える
                    let (a, b) = ((start - 0.5).max(0.0), (end + 0.5).min(total));
                    splice = Some(Splice { from: a, start: a, end: b, level: false, add: false, core: (start, end) });
                }
            }
            Task::Restyle => {
                let s = src.unwrap();
                let whole = (0.0, total);
                let (start, end) = if self.range.is_some() { self.range_in(total)? } else { whole };
                // 前後の流れも聴かせるため、少し広く切り出して作る
                let pad = ((20.0 - (end - start)) / 2.0).max(4.0);
                let (a, b) = ((start - pad).max(0.0), (end + pad).min(total));
                let part = (start, end) != whole;
                if part {
                    input = Some(Input { pcm: s.input.pcm.slice(a, b), latent: None, song: s.input.song.clone() });
                    splice = Some(Splice { from: start - a, start, end, level: true, add: false, core: (start, end) });
                    align = false;
                }
                let old = if s.lines.is_empty() {
                    s.request.lyrics.clone()
                } else if part {
                    let l = lyrics_in(&s.lines, (a, b));
                    if l.is_empty() { INSTRUMENTAL.into() } else { l }
                } else {
                    lyrics_text(&s.lines, &s.sections)
                };
                r.lyrics = if self.lyrics.trim().is_empty() && self.voice != Voice::None { old.clone() } else { self.own_lyrics() };
                if r.lyrics.is_empty() {
                    r.lyrics = INSTRUMENTAL.into();
                }
                if self.caption.trim().is_empty() {
                    bail!("どんな雰囲気に変えるか、説明を書いてください");
                }
                if r.bpm == 0 {
                    r.bpm = s.request.bpm;
                }
                if self.restyle_flow {
                    r.task_type = "flow-edit".into();
                    let or = |t: &str, d: String| if t.trim().is_empty() { d } else { t.trim().to_string() };
                    r.source_caption = or(&self.source_caption, s.request.caption.clone());
                    r.source_lyrics = or(&self.source_lyrics, if old.is_empty() { INSTRUMENTAL.into() } else { old });
                    r.edit_n_max = self.restyle_change.clamp(0.05, 1.0);
                    r.edit_n_min = self.restyle_from.clamp(0.0, r.edit_n_max - 0.05);
                    r.edit_n_avg = self.restyle_avg.clamp(1.0, 8.0) as i32;
                } else {
                    r.task_type = "cover-nofsq".into();
                    r.cover_noise_strength = 1.0 - self.restyle_change;
                }
                if part {
                    finish = Finish { normalize: None, fade_in: 0.0, fade_out: 0.0, only: None };
                }
            }
            Task::Complete | Task::AddPart | Task::Extract => {
                let s = src.unwrap();
                if self.tracks.is_empty() {
                    bail!("パートを選んでください");
                }
                r.task_type = match self.task {
                    Task::Complete => "complete",
                    Task::AddPart => "lego",
                    _ => "extract",
                }
                .into();
                r.track = if self.task == Task::Complete { self.tracks.join(" | ") } else { self.tracks[0].clone() };
                let sings = self.tracks.iter().any(|t| t.contains("vocals"));
                let known = !s.request.lyrics.trim().is_empty();
                r.lyrics = if !self.lyrics.trim().is_empty() && self.task != Task::Extract {
                    self.lyrics.trim().into()
                } else if known {
                    s.request.lyrics.clone()
                } else {
                    INSTRUMENTAL.into()
                };
                if r.caption.is_empty() || self.task == Task::Extract {
                    r.caption = s.request.caption.clone();
                }
                if self.task != Task::Complete {
                    align &= sings;
                    // 1 つのパートだけの音は、曲としての採点に向かない
                    score = false;
                }
                // 時間は元の曲のままなので、歌を新しく付けるとき以外は歌詞の位置も写せる
                let new_song = sings && self.task != Task::Extract;
                if !new_song && !s.sections.is_empty() && (self.task != Task::Complete || r.lyrics == s.request.lyrics) {
                    let keep = self.task == Task::Complete || sings;
                    timed = Some((if keep { s.lines.clone() } else { vec![] }, s.sections.clone()));
                    align = false;
                }
                if self.task == Task::AddPart {
                    let (start, end) = if self.range.is_some() { self.range_in(total)? } else { (0.0, total) };
                    if (start, end) != (0.0, total) {
                        (r.repainting_start, r.repainting_end) = whole_frames((start, end), total);
                        // 範囲の外は元の曲の音のまま返ってくるので、パートだけにする
                        finish.only = Some((start, end));
                        align = false;
                    }
                    if self.apply {
                        finish = Finish { normalize: None, fade_in: 0.0, fade_out: 0.0, only: finish.only };
                        align = false;
                        splice = Some(Splice { from: start, start, end, level: false, add: true, core: (start, end) });
                    }
                }
            }
        }
        if r.vocal_language.is_empty() {
            r.vocal_language = guess_language(&r.lyrics).into();
        }
        if set.auto_score && r.lm_model.is_empty() {
            r.lm_model = self.lm(m).unwrap_or_default();
        }
        // 抜き出しは選んだパートを 1 つずつ別の曲にする
        let mut seeds = seeds(&self.seeds, n);
        // 元の曲を作ったときと同じ種だと、同じノイズから元の曲へ戻るだけになる(抜き出しでは何も抜けない)
        if let Some(s) = src {
            let step = seeds.len() as i64;
            seeds.iter_mut().filter(|x| **x == s.request.seed).for_each(|x| *x += step);
        }
        let job = Job {
            title: self.title.clone(),
            origin: self.task.label().into(),
            request: r,
            seeds,
            source: input,
            references: refs,
            think: a.think,
            think_each: a.think_each,
            lm_chunk: a.lm_chunk as usize,
            max_batch: m.tier.batch.min(n),
            finish,
            align,
            score,
            score_scale: set.score_scale,
            vocals_only,
            timed,
            writer: set.translate.then(|| m.pick(Role::Text).ok()).flatten(),
        };
        let base = src.map(|s| Doc::new(&s.input.pcm, s.lines.clone(), s.sections.clone()));
        Ok(Plan { job, splice, base })
    }

    /// 元の曲から引き継ぐ項目(書いてあればそちらを優先)。
    fn inherit(&self, r: &mut Request, s: &SourceSong) {
        if self.caption.trim().is_empty() {
            r.caption = join(&[&s.request.caption, &self.words()]);
        }
        if r.bpm == 0 {
            r.bpm = s.request.bpm;
        }
        if r.keyscale.is_empty() {
            r.keyscale = s.request.keyscale.clone();
        }
        if r.timesignature.is_empty() {
            r.timesignature = s.request.timesignature.clone();
        }
        if r.vocal_language.is_empty() {
            r.vocal_language = s.request.vocal_language.clone();
        }
    }

    fn range_in(&self, total: f32) -> Result<(f32, f32)> {
        // どんなに短くても、選んであれば直す
        match self.range.map(|(a, b)| (a.max(0.0), b.min(total))) {
            Some((a, b)) if a < b => Ok((a, b)),
            _ => bail!("作り直す範囲を選んでください(波形の上をドラッグ)"),
        }
    }

    /// 保存済みの曲の設定を、画面の入力に戻す。
    pub fn restore(&mut self, r: &Request) {
        self.caption = r.caption.clone();
        self.lyrics = if r.lyrics == INSTRUMENTAL { String::new() } else { r.lyrics.clone() };
        self.auto_lyrics = false;
        self.voice = if r.lyrics.trim() == INSTRUMENTAL { Voice::None } else { Voice::Any };
        self.negative = if r.dit_negative_prompt.is_empty() { r.lm_negative_prompt.clone() } else { r.dit_negative_prompt.clone() };
        self.language = known(&r.vocal_language);
        self.auto_length = r.duration <= 0.0;
        if !self.auto_length {
            self.duration = r.duration.round();
        }
        self.bpm = r.bpm as f32;
        self.key = r.keyscale.clone();
        self.time = r.timesignature.clone();
        self.seeds = r.seed.to_string();
        self.count = 1.0;
        self.vocals_only = false;
        self.adapter = r.adapter.clone();
        self.adapter_scale = r.adapter_scale;
        self.restore_task(r);
        self.adv = Advanced {
            model: r.synth_model.clone(),
            lm: r.lm_model.clone(),
            steps: r.inference_steps as f32,
            guidance: r.guidance_scale,
            shift: r.shift,
            solver: r.solver.clone(),
            timesteps: r.custom_timesteps.clone(),
            cfg_start: r.cfg_interval_start,
            cfg_end: r.cfg_interval_end,
            adg: r.use_adg,
            norm_threshold: r.velocity_norm_threshold,
            ema: r.velocity_ema_factor,
            dcw: if r.dcw_scaler == 0.0 && r.dcw_high_scaler == 0.0 { "off".into() } else { r.dcw_mode.clone() },
            dcw_low: r.dcw_scaler,
            dcw_high: r.dcw_high_scaler,
            wavelet: r.dcw_wavelet.clone(),
            latent_shift: r.latent_shift,
            latent_rescale: r.latent_rescale,
            lm_temperature: r.lm_temperature,
            lm_cfg: r.lm_cfg_scale,
            lm_top_p: r.lm_top_p,
            lm_top_k: r.lm_top_k as f32,
            // 設計図まで同じにすれば、同じ曲がもう一度できる
            codes: r.audio_codes.clone(),
            codes_strength: if r.task_type == "text2music" { r.audio_cover_strength } else { 1.0 },
            ..self.adv.clone()
        };
    }

    /// 元の曲を使う作業の強さを戻す。
    fn restore_task(&mut self, r: &Request) {
        match r.task_type.as_str() {
            "cover" => (self.cover_strength, self.cover_keep) = (r.audio_cover_strength, r.cover_noise_strength),
            "cover-nofsq" => {
                self.remix_follow = r.audio_cover_strength;
                self.remix_change = 1.0 - r.cover_noise_strength;
                self.restyle_change = self.remix_change;
            }
            "flow-edit" => {
                (self.restyle_from, self.restyle_change, self.restyle_avg) = (r.edit_n_min, r.edit_n_max, r.edit_n_avg as f32);
                (self.source_caption, self.source_lyrics) = (r.source_caption.clone(), r.source_lyrics.clone());
            }
            _ => {}
        }
    }
}

impl Form {
    /// 作り方の好みだけを引き継いだ、書き始めの状態。whole なら曲の中身に関わる指定も空にする。
    pub fn blank(&self, task: Task, whole: bool) -> Form {
        let d = Form::default();
        let f = Form {
            task,
            title: String::new(),
            caption: String::new(),
            lyrics: String::new(),
            seeds: String::new(),
            source_caption: String::new(),
            source_lyrics: String::new(),
            range: None,
            adv: Advanced { codes: String::new(), ..self.adv.clone() },
            ..self.clone()
        };
        if whole { Form { voice: d.voice, vocals_only: false, negative: d.negative, language: d.language, bpm: 0.0, key: d.key, time: d.time, ..f } } else { f }
    }
}

impl Splice {
    /// 結果を元の曲へはめ込む。
    pub fn apply(&self, doc: &Doc, out: &Pcm) -> Doc {
        let r = samples(self.start)..samples(self.end).min(doc.len());
        let mut new = out.slice(self.from, self.from + (self.end - self.start));
        if self.add {
            // 重ねて音が割れそうな瞬間だけを抑える。範囲の外の音は変えない
            let hold = |x: f32| if x.abs() <= 0.8 { x } else { x.signum() * (0.8 + 0.19 * ((x.abs() - 0.8) / 0.19).tanh()) };
            let sum: Pcm = doc.mix(r.start, &new, 0.0).read(r.clone()).into();
            let sum = if sum.peak() > 0.99 { sum.map(|_, f| f.map(hold)) } else { sum };
            return doc.replace(&r, &sum, 0.0);
        }
        if self.level {
            let rms = |v: &[[f32; 2]]| (v.iter().map(|f| f[0] * f[0] + f[1] * f[1]).sum::<f32>() / v.len().max(1) as f32).sqrt();
            let (old, now) = (rms(&doc.read(r.clone())), rms(&new));
            if old > 1e-4 && now > 1e-4 {
                new = new.gain((old / now).clamp(0.4, 2.5));
            }
        }
        let peak = new.peak();
        if peak > 0.99 {
            new = new.gain(0.99 / peak);
        }
        doc.replace(&r, &new, if self.level { 0.25 } else { 0.1 })
    }
}

/// 入力の手がかりにする例(説明, 歌なしか)。
pub const EXAMPLES: &[(&str, bool)] = &[
    ("朝の通学路が似合う、明るくさわやかな J-POP。アコースティックギターとピアノ、軽いドラム", false),
    ("雨の夜の喫茶店で流れる、落ち着いた Lo-fi ヒップホップ。エレピと柔らかいドラム", true),
    ("ライブの最後を飾る、熱い日本語ロック。歪んだギターと力強いドラム、みんなで歌えるサビ", false),
    ("80年代の夜の高速道路、きらびやかなシティポップ。スラップベースとブラス、シンセ", false),
    ("静かな雪景色を思わせるピアノとストリングスのバラード。サビで大きく広がる", false),
    ("レトロゲームの冒険に出る場面。元気なチップチューン、速いテンポ", true),
    ("和太鼓と三味線、尺八を重ねた勇ましい和風ロック", true),
    ("夏祭りの帰り道、少し切ない歌もの。浴衣、花火、ゆったりしたテンポ", false),
    ("森の中で目を覚ますような、アンビエント。鳥の声と温かいパッド", true),
    ("小さなバーのジャズトリオ。ウォーキングベースとブラシのドラム、気だるい歌", false),
    ("子どもと一緒に歌える、楽しいワルツの童謡。アコーディオンと木琴", false),
    ("深夜のクラブで鳴る、重い低音のテクノ。だんだん盛り上がる", true),
];

/// 説明に足せる言葉。(分類, [(表示, 送る言葉)])
pub const TAGS: &[(&str, &[(&str, &str)])] = &[
    (
        "ジャンル",
        &[
            ("J-POP", "j-pop"), ("ロック", "rock"), ("バラード", "ballad"), ("シティポップ", "city pop"), ("アニソン", "anime song"),
            ("EDM", "edm"), ("ヒップホップ", "hip hop"), ("R&B", "r&b"), ("ジャズ", "jazz"), ("ボサノバ", "bossa nova"),
            ("フォーク", "folk"), ("メタル", "metal"), ("Lo-fi", "lo-fi"), ("アンビエント", "ambient"), ("オーケストラ", "orchestral"),
            ("和風", "traditional japanese"), ("チップチューン", "chiptune"), ("テクノ", "techno"),
        ],
    ),
    (
        "雰囲気",
        &[
            ("明るい", "bright, uplifting"), ("切ない", "bittersweet, emotional"), ("静か", "calm, gentle"), ("激しい", "intense, energetic"),
            ("壮大", "epic, cinematic"), ("かわいい", "cute, playful"), ("暗い", "dark, moody"), ("懐かしい", "nostalgic"),
            ("おしゃれ", "stylish, groovy"), ("幻想的", "dreamy, ethereal"),
        ],
    ),
    (
        "楽器",
        &[
            ("ピアノ", "piano"), ("アコギ", "acoustic guitar"), ("エレキ", "electric guitar"), ("ベース", "bass"), ("ドラム", "drums"),
            ("ストリングス", "strings"), ("シンセ", "synth"), ("サックス", "saxophone"), ("ブラス", "brass"), ("三味線", "shamisen"),
            ("尺八", "shakuhachi"), ("和太鼓", "taiko"),
        ],
    ),
];

/// 言語を読み取れなかったとき、モデルは unknown と答える。欄では「自動」にする。
pub fn known(language: &str) -> String {
    if language == "unknown" { String::new() } else { language.into() }
}

pub const LANGUAGES: &[(&str, &str)] = &[
    ("", "自動"), ("ja", "日本語"), ("en", "英語"), ("zh", "中国語"), ("yue", "広東語"), ("ko", "韓国語"), ("es", "スペイン語"),
    ("fr", "フランス語"), ("de", "ドイツ語"), ("it", "イタリア語"), ("pt", "ポルトガル語"), ("ru", "ロシア語"), ("ar", "アラビア語"),
    ("az", "アゼルバイジャン語"), ("bg", "ブルガリア語"), ("bn", "ベンガル語"), ("ca", "カタルーニャ語"), ("cs", "チェコ語"),
    ("da", "デンマーク語"), ("el", "ギリシャ語"), ("fa", "ペルシャ語"), ("fi", "フィンランド語"), ("he", "ヘブライ語"),
    ("hi", "ヒンディー語"), ("hr", "クロアチア語"), ("ht", "ハイチ語"), ("hu", "ハンガリー語"), ("id", "インドネシア語"),
    ("is", "アイスランド語"), ("la", "ラテン語"), ("lt", "リトアニア語"), ("ms", "マレー語"), ("ne", "ネパール語"),
    ("nl", "オランダ語"), ("no", "ノルウェー語"), ("pa", "パンジャブ語"), ("pl", "ポーランド語"), ("ro", "ルーマニア語"),
    ("sa", "サンスクリット語"), ("sk", "スロバキア語"), ("sr", "セルビア語"), ("sv", "スウェーデン語"), ("sw", "スワヒリ語"),
    ("ta", "タミル語"), ("te", "テルグ語"), ("th", "タイ語"), ("tl", "タガログ語"), ("tr", "トルコ語"), ("uk", "ウクライナ語"),
    ("ur", "ウルドゥー語"), ("vi", "ベトナム語"),
];

pub const TIMES: &[(&str, &str)] = &[("", "自動"), ("4", "4/4"), ("3", "3/4"), ("2", "2/4"), ("6", "6/8")];

/// 選べるキー(長調・短調)。
pub fn keys() -> Vec<String> {
    let notes = ["C", "C#", "Db", "D", "D#", "Eb", "E", "F", "F#", "Gb", "G", "G#", "Ab", "A", "A#", "Bb", "B"];
    notes.iter().flat_map(|n| [format!("{n} major"), format!("{n} minor")]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::TIERS;
    use crate::models::Kind;

    fn models() -> Models {
        let t = TIERS[1];
        let l = |n: String| Local { kind: models::kind_of(&n).unwrap(), path: Default::default(), size: 1 << 30, name: n };
        Models { local: t.required().into_iter().chain(t.optional()).map(l).collect(), tier: t, settings: Settings::default() }
    }

    fn song() -> SourceSong {
        let l = |t: &str, a: f32| Line { text: t.into(), start: a, end: a + 4.0 };
        let s = |t: &str, a, b| Section { name: t.into(), start: a, end: b };
        SourceSong {
            input: Input { pcm: vec![[0.2; 2]; 48000 * 60].into(), latent: None, song: Some("x".into()) },
            request: Request { caption: "pop".into(), lyrics: "[Verse]\na\nb\n\n[Chorus]\nc".into(), bpm: 120, ..Default::default() },
            lines: vec![l("a", 10.0), l("b", 20.0), l("c", 40.0)],
            sections: vec![s("Verse", 0.0, 38.0), s("Chorus", 38.0, 60.0)],
        }
    }

    #[test]
    fn 作り替えた曲には何をしたか分かる名前を付ける() {
        let f = |task| Form { task, tracks: vec!["drums".into()], ..Default::default() };
        assert_eq!(f(Task::Cover).derived_title("夜明け #1"), "夜明け #1(カバー)");
        assert_eq!(f(Task::Extract).derived_title("夜明け(カバー)"), "夜明け(ドラム)");
        assert_eq!(f(Task::Cover).derived_title("歌(仮)"), "歌(仮)(カバー)");
    }

    #[test]
    fn 大きさの違うモデルに差し替える() {
        let mut m = models();
        let l = |n: &str| Local { name: n.into(), ..m.local.iter().find(|l| l.kind == models::Kind::Dit).unwrap().clone() };
        m.local = vec![l("acestep-v15-xl-turbo-Q8_0.gguf"), l("acestep-v15-turbo-Q6_K.gguf"), l("acestep-v15-base-Q8_0.gguf")];
        assert_eq!(m.sized("acestep-v15-xl-turbo-Q8_0.gguf", true).unwrap(), "acestep-v15-xl-turbo-Q8_0.gguf");
        assert_eq!(m.sized("acestep-v15-xl-turbo-Q8_0.gguf", false).unwrap(), "acestep-v15-turbo-Q6_K.gguf");
        assert!(m.sized("acestep-v15-base-Q8_0.gguf", true).unwrap_err().to_string().contains("acestep-v15-xl-base-Q8_0.gguf"));
    }

    #[test]
    fn 書き始めは好みだけを引き継ぐ() {
        let f = Form { caption: "x".into(), lyrics: "la".into(), bpm: 90.0, effort: Effort::High, count: 4.0, adv: Advanced { steps: 20.0, codes: "1,2".into(), ..Default::default() }, ..Default::default() };
        let g = f.blank(Task::Repaint, true);
        assert_eq!((g.task, g.caption.as_str(), g.lyrics.as_str(), g.bpm, g.adv.codes.as_str()), (Task::Repaint, "", "", 0.0, ""));
        assert_eq!((g.effort, g.count, g.adv.steps, f.blank(Task::Cover, false).bpm), (Effort::High, 4.0, 20.0, 90.0));
    }

    #[test]
    fn 新しい曲の依頼() {
        let (m, s) = (models(), Settings::default());
        let f = Form { caption: "明るい".into(), voice: Voice::Male, negative: "noise".into(), count: 3.0, ..Default::default() };
        let j = f.plan(&m, None, vec![], &s).unwrap().job;
        assert_eq!(j.request.caption, "明るい, male vocal");
        assert_eq!((j.request.lyrics.as_str(), j.request.inference_steps, j.seeds.len(), j.max_batch), ("", 8, 3, 2));
        assert!(j.request.synth_model.contains("turbo") && j.request.lm_model.contains("4B") && j.request.dit_negative_prompt.is_empty());
        assert_eq!((j.request.dcw_mode.as_str(), j.request.dcw_scaler), ("double", 0.05));
        let f = Form { effort: Effort::High, auto_lyrics: false, lyrics: "さくら".into(), vocals_only: true, ..f };
        let j = f.plan(&m, None, vec![], &s).unwrap().job;
        assert!(j.request.synth_model.contains("sft") && j.request.dit_negative_prompt == "noise" && j.request.dcw_scaler == 0.0);
        assert_eq!((j.request.vocal_language.as_str(), j.vocals_only.unwrap().contains("base")), ("ja", true));
        assert!(Form::default().plan(&m, None, vec![], &s).is_err());
        let j = Form { voice: Voice::None, ..Default::default() }.plan(&m, None, vec![], &s).unwrap().job;
        assert_eq!(j.request.lyrics, INSTRUMENTAL);
    }

    #[test]
    fn 一部の作り直しは歌詞をはめ込む() {
        let (m, s, src) = (models(), Settings::default(), song());
        let f = Form { task: Task::Repaint, lyrics: "B1\nB2".into(), range: Some((18.0, 30.0)), ..Default::default() };
        let p = f.plan(&m, Some(&src), vec![], &s).unwrap();
        assert_eq!(p.job.request.lyrics, "[Verse]\na\nB1\nB2\n\n[Chorus]\nc");
        assert_eq!((p.job.request.caption.as_str(), p.job.request.bpm, p.job.finish.normalize), ("pop", 120, None));
        assert_eq!(p.splice, Some(Splice { from: 17.5, start: 17.5, end: 30.5, level: false, add: false, core: (18.0, 30.0) }));
        assert_eq!(lyrics_in(&src.lines, (18.0, 30.0)), "b");
        assert!(Form { range: None, ..f.clone() }.plan(&m, Some(&src), vec![], &s).is_err());
        assert!(f.plan(&m, None, vec![], &s).is_err());
        // どんなに短くても断らず、選んだ所を全部含める
        let frames = |a: f32, b: f32| {
            let r = Form { range: Some((a, b)), ..f.clone() }.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
            assert!(r.repainting_end <= 60.0);
            ((r.repainting_start * 25.0) as i32, (r.repainting_end * 25.0) as i32)
        };
        assert_eq!([frames(3.04, 3.08), frames(20.01, 20.03), frames(20.03, 20.3), frames(59.99, 60.0), frames(0.0, 0.02)], [(76, 77), (500, 501), (500, 508), (1499, 1500), (0, 1)]);
    }

    #[test]
    fn 雰囲気替えは前後を付けて切り出し元へ戻す() {
        let (m, s, src) = (models(), Settings::default(), song());
        let f = Form { task: Task::Restyle, caption: "jazz".into(), range: Some((20.0, 26.0)), ..Default::default() };
        let p = f.plan(&m, Some(&src), vec![], &s).unwrap();
        assert!((p.job.source.unwrap().pcm.seconds() - 20.0).abs() < 0.01);
        let sp = p.splice.unwrap();
        assert_eq!((sp.from, sp.start, sp.end), (7.0, 20.0, 26.0));
        let doc = Doc::new(&src.input.pcm, vec![], vec![]);
        let d = sp.apply(&doc, &vec![[0.4; 2]; 48000 * 20].into()).render();
        assert_eq!((d.len(), d[0], d[48000 * 59]), (48000 * 60, [0.2; 2], [0.2; 2]));
        // 音量は元に合わせる
        assert!((d[48000 * 23][0] - 0.2).abs() < 0.001);
        assert!(Form { range: None, ..f }.plan(&m, Some(&src), vec![], &s).unwrap().splice.is_none());
    }

    #[test]
    fn 続きとパート() {
        let (m, s, src) = (models(), Settings::default(), song());
        let f = Form { task: Task::Extend, lyrics: "d".into(), ..Default::default() };
        let r = f.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
        assert_eq!((r.repainting_start, r.repainting_end), (58.0, 90.0));
        assert!(r.lyrics.starts_with("[Verse]\na") && r.lyrics.ends_with("c\n\nd"));
        let r = Form { extend_before: true, ..f }.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
        assert_eq!((r.repainting_start, r.repainting_end), (-30.0, 2.0));
        let f = Form { task: Task::Complete, tracks: vec!["drums".into(), "bass".into()], ..Default::default() };
        let r = f.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
        assert_eq!((r.track.as_str(), r.task_type.as_str(), r.guidance_scale), ("drums | bass", "complete", 7.0));
        assert!(r.synth_model.contains("base"));
        // パートは範囲だけに足せる。反映するなら重ね、しないならパートだけの音にする
        let f = Form { task: Task::AddPart, tracks: vec!["drums".into()], range: Some((10.0, 20.0)), ..Default::default() };
        let p = f.plan(&m, Some(&src), vec![], &s).unwrap();
        let (a, b) = (p.job.request.repainting_start, p.job.request.repainting_end);
        assert!((a - 10.0).abs() < 0.01 && (b - 20.0).abs() < 0.01 && p.job.finish.only == Some((10.0, 20.0)));
        let doc = Doc::new(&src.input.pcm, vec![], vec![]);
        let d = p.splice.unwrap().apply(&doc, &vec![[0.3; 2]; 48000 * 60].into()).render();
        assert!((d[48000 * 15][0] - 0.5).abs() < 1e-3 && (d[48000 * 25][0] - 0.2).abs() < 1e-3);
        let p = Form { apply: false, range: None, ..f }.plan(&m, Some(&src), vec![], &s).unwrap();
        assert!(p.splice.is_none() && p.job.finish.only.is_none() && p.job.request.repainting_end <= p.job.request.repainting_start);
        // 元の曲と同じ種は使わない
        let same = SourceSong { request: Request { seed: 7, ..src.request.clone() }, ..song() };
        let j = Form { task: Task::Extract, seeds: "7".into(), ..Default::default() }.plan(&m, Some(&same), vec![], &s).unwrap().job;
        assert!(!j.seeds.contains(&7));
        // 抜き出しは時間が変わらないので、歌詞の位置を元の曲から写す
        let mut src = src;
        src.sections = vec![Section::default()];
        src.lines = vec![Line::default()];
        let job = |t: &str| Form { task: Task::Extract, tracks: vec![t.into()], ..Default::default() }.plan(&m, Some(&src), vec![], &s).unwrap().job;
        let (v, d) = (job("vocals"), job("drums"));
        assert!(!v.align && !v.score && v.timed.as_ref().is_some_and(|t| t.0.len() == 1 && t.1.len() == 1));
        assert!(d.timed.is_some_and(|t| t.0.is_empty() && t.1.len() == 1));
    }

    #[test]
    fn 曲の設定を欄に戻すと同じ依頼になる() {
        let (m, s) = (models(), Settings::default());
        let f = Form { caption: "x".into(), auto_lyrics: false, lyrics: "la".into(), seeds: "7".into(), count: 1.0, bpm: 90.0, ..Default::default() };
        let a = f.plan(&m, None, vec![], &s).unwrap().job;
        let mut g = Form::default();
        g.restore(&Request { seed: 7, ..a.request.clone() });
        let b = g.plan(&m, None, vec![], &s).unwrap().job;
        assert_eq!((a.request, a.seeds), (b.request, b.seeds));
    }

    #[test]
    fn 元の曲を使う作業の強さも欄に戻せる() {
        let (m, s, src) = (models(), Settings::default(), song());
        let base = Form { caption: "jazz".into(), lyrics: "la".into(), seeds: "7".into(), count: 1.0, apply: false, ..Default::default() };
        for f in [
            Form { task: Task::Cover, cover_strength: 0.6, cover_keep: 0.2, ..base.clone() },
            Form { task: Task::Remix, remix_change: 0.75, remix_follow: 0.5, ..base.clone() },
            Form { task: Task::Restyle, restyle_flow: true, restyle_from: 0.25, restyle_change: 0.75, restyle_avg: 3.0, source_caption: "rock".into(), source_lyrics: "old".into(), ..base.clone() },
        ] {
            let a = f.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
            let mut g = Form { task: f.task, restyle_flow: f.restyle_flow, apply: false, ..Default::default() };
            g.restore(&Request { seed: 7, ..a.clone() });
            assert_eq!(a, g.plan(&m, Some(&src), vec![], &s).unwrap().job.request);
        }
        let r = Form { task: Task::Restyle, restyle_flow: true, ..base.clone() }.plan(&m, Some(&src), vec![], &s).unwrap().job.request;
        assert_eq!((r.source_caption.as_str(), r.edit_n_min, r.edit_n_avg), ("pop", 0.0, 1));
        // 設計図を渡したら、長さと効きもそれに従う
        let adv = Advanced { codes: "1,2,3,4,5,6,7,8,9,10".into(), codes_strength: 0.5, ..Default::default() };
        let r = Form { adv, ..base }.plan(&m, None, vec![], &s).unwrap().job.request;
        assert_eq!((r.duration, r.audio_cover_strength), (2.0, 0.5));
    }

    #[test]
    fn 推奨が無ければ手元の似たモデルを使う() {
        let mut m = models();
        m.local.retain(|l| !l.name.contains("xl-turbo"));
        assert!(m.pick(Role::Turbo).is_err());
        m.local.push(Local { name: "acestep-v15-turbo-Q4_K_M.gguf".into(), path: Default::default(), kind: Kind::Dit, size: 1 });
        assert_eq!(m.pick(Role::Turbo).unwrap(), "acestep-v15-turbo-Q4_K_M.gguf");
        m.settings.turbo_model = "acestep-v15-xl-sft-Q8_0.gguf".into();
        assert!(m.pick(Role::Turbo).unwrap().contains("sft"));
    }
}
