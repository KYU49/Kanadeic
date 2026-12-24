//! エンジンへ渡す要求。曲ごとにそのまま保存し、同じ設定で作り直せるようにする。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Request {
    pub caption: String,
    pub lyrics: String,
    pub bpm: i32,
    pub duration: f32,
    pub keyscale: String,
    pub timesignature: String,
    pub vocal_language: String,
    pub seed: i64,
    pub lm_seed: i64,
    pub lm_batch_size: i32,
    pub synth_batch_size: i32,
    pub lm_temperature: f32,
    pub lm_cfg_scale: f32,
    pub lm_top_p: f32,
    pub lm_top_k: i32,
    pub lm_negative_prompt: String,
    pub use_cot_caption: bool,
    pub use_cot_metas: bool,
    pub use_cot_language: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub audio_codes: String,
    pub inference_steps: i32,
    pub guidance_scale: f32,
    pub shift: f32,
    pub dcw_scaler: f32,
    pub dcw_high_scaler: f32,
    pub dcw_mode: String,
    pub dcw_wavelet: String,
    pub audio_cover_strength: f32,
    pub cover_noise_strength: f32,
    pub repainting_start: f32,
    pub repainting_end: f32,
    pub latent_shift: f32,
    pub latent_rescale: f32,
    pub custom_timesteps: String,
    pub task_type: String,
    pub track: String,
    pub solver: String,
    pub stork_substeps: i32,
    pub lm_mode: String,
    pub output_format: String,
    pub synth_model: String,
    pub lm_model: String,
    pub adapter: String,
    pub adapter_scale: f32,
    pub vae: String,
    pub dit_negative_prompt: String,
    pub retake_seed: i64,
    pub retake_variance: f32,
    pub cfg_interval_start: f32,
    pub cfg_interval_end: f32,
    pub use_adg: bool,
    pub velocity_norm_threshold: f32,
    pub velocity_ema_factor: f32,
    pub repaint_injection: f32,
    pub repaint_crossfade_frames: i32,
    pub repaint_wav_crossfade: f32,
    pub source_caption: String,
    pub source_lyrics: String,
    pub edit_n_min: f32,
    pub edit_n_max: f32,
    pub edit_n_avg: i32,
}

impl Default for Request {
    fn default() -> Self {
        Self {
            caption: String::new(),
            lyrics: String::new(),
            bpm: 0,
            duration: 0.0,
            keyscale: String::new(),
            timesignature: String::new(),
            vocal_language: String::new(),
            seed: -1,
            lm_seed: -1,
            lm_batch_size: 1,
            synth_batch_size: 1,
            lm_temperature: 0.85,
            lm_cfg_scale: 2.0,
            lm_top_p: 0.9,
            lm_top_k: 0,
            lm_negative_prompt: String::new(),
            use_cot_caption: true,
            use_cot_metas: true,
            use_cot_language: true,
            audio_codes: String::new(),
            inference_steps: 0,
            guidance_scale: 0.0,
            shift: 0.0,
            dcw_scaler: 0.0,
            dcw_high_scaler: 0.0,
            dcw_mode: "low".into(),
            dcw_wavelet: "haar".into(),
            audio_cover_strength: 1.0,
            cover_noise_strength: 0.0,
            repainting_start: 0.0,
            repainting_end: -1.0,
            latent_shift: 0.0,
            latent_rescale: 1.0,
            custom_timesteps: String::new(),
            task_type: "text2music".into(),
            track: String::new(),
            solver: "euler".into(),
            stork_substeps: 10,
            lm_mode: "generate".into(),
            output_format: "wav32".into(),
            synth_model: String::new(),
            lm_model: String::new(),
            adapter: String::new(),
            adapter_scale: 1.0,
            vae: String::new(),
            dit_negative_prompt: String::new(),
            retake_seed: -1,
            retake_variance: 0.0,
            cfg_interval_start: 0.0,
            cfg_interval_end: 1.0,
            use_adg: false,
            velocity_norm_threshold: 0.0,
            velocity_ema_factor: 0.0,
            repaint_injection: 0.0,
            repaint_crossfade_frames: 0,
            repaint_wav_crossfade: 0.0,
            source_caption: String::new(),
            source_lyrics: String::new(),
            edit_n_min: 0.0,
            edit_n_max: 1.0,
            edit_n_avg: 1,
        }
    }
}

pub const INSTRUMENTAL: &str = "[Instrumental]";

pub const TRACKS: &[(&str, &str)] = &[
    ("vocals", "ボーカル"),
    ("backing_vocals", "コーラス"),
    ("drums", "ドラム"),
    ("bass", "ベース"),
    ("guitar", "ギター"),
    ("keyboard", "鍵盤"),
    ("percussion", "打楽器"),
    ("strings", "弦楽器"),
    ("synth", "シンセ"),
    ("fx", "効果音"),
    ("brass", "金管"),
    ("woodwinds", "木管"),
];

impl Request {
    /// repaint の「作り替え方」を数値へ。公式の _resolve_repaint_config と同じ。
    pub fn set_repaint_mode(&mut self, mode: &str, strength: f32) {
        let (r, f, w) = match mode {
            "aggressive" => (0.0, 0, 0.0),
            "conservative" => (1.0, 25, 0.05),
            _ => {
                let inv = 1.0 - strength.clamp(0.0, 1.0);
                (inv, (25.0 * inv).round() as i32, 0.05 * inv)
            }
        };
        self.repaint_injection = r;
        self.repaint_crossfade_frames = f;
        self.repaint_wav_crossfade = w;
    }
}

/// 32 bit の範囲で乱数の seed を作る(公式と同じ範囲)。
pub fn random_seed() -> i64 {
    uuid::Uuid::new_v4().as_u64_pair().0 as u32 as i64
}

/// 「12, 34」のような並びを seed の列にする。足りない分は最後+1 ずつ、空なら乱数。
pub fn seeds(text: &str, n: usize) -> Vec<i64> {
    let given: Vec<i64> = text.split([',', ' ', '、']).filter_map(|s| s.trim().parse().ok()).filter(|v| *v >= 0).collect();
    (0..n)
        .map(|i| match given.get(i) {
            Some(v) => *v,
            None if given.is_empty() => random_seed(),
            None => given[given.len() - 1] + (i + 1 - given.len()) as i64,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn 種は指定を優先し足りない分を補う() {
        assert_eq!(super::seeds("5, 9", 4), vec![5, 9, 10, 11]);
        let r = super::seeds("", 3);
        assert!(r.iter().all(|v| (0..=u32::MAX as i64).contains(v)) && r[0] != r[1]);
    }
}
