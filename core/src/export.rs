//! 書き出し。

use crate::library::Song;
use crate::pcm::{Pcm, RATE, WavKind, quantize, resample};
use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Wav16,
    Wav24,
    Wav32,
    Flac,
    Mp3(u32),
    Opus(u32),
    Aac(u32),
}

pub const FORMATS: &[(&str, Format)] = &[
    ("FLAC(劣化なし)", Format::Flac),
    ("WAV 16bit", Format::Wav16),
    ("WAV 24bit", Format::Wav24),
    ("WAV 32bit float", Format::Wav32),
    ("MP3 320k", Format::Mp3(320)),
    ("MP3 256k", Format::Mp3(256)),
    ("MP3 192k", Format::Mp3(192)),
    ("MP3 128k", Format::Mp3(128)),
    ("Opus 160k", Format::Opus(160)),
    ("AAC 256k", Format::Aac(256)),
];

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Wav16 | Format::Wav24 | Format::Wav32 => "wav",
            Format::Flac => "flac",
            Format::Mp3(_) => "mp3",
            Format::Opus(_) => "opus",
            Format::Aac(_) => "m4a",
        }
    }

    pub fn needs_ffmpeg(self) -> bool {
        matches!(self, Format::Opus(_) | Format::Aac(_))
    }
}

pub struct Options {
    pub format: Format,
    pub rate: u32,
    pub lrc: bool,
    pub json: bool,
}

/// Windows で使えない文字を除いたファイル名。
pub fn safe_name(title: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_control() || "\\/:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let s: String = s.trim().trim_end_matches('.').chars().take(100).collect();
    let base = s.split('.').next().unwrap_or("").to_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&base.as_str())
        || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.ends_with(|c: char| c.is_ascii_digit()));
    if s.is_empty() {
        "無題".into()
    } else if reserved {
        format!("_{s}")
    } else {
        s
    }
}

/// 同名のファイルがあれば「名前 (2)」にする。
pub fn unique(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{name}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{name} ({n}).{ext}"));
        n += 1;
    }
    p
}

pub fn export(song: &Song, pcm: &Pcm, path: &Path, o: &Options, engine_dir: Option<&Path>) -> Result<()> {
    let data = match o.format {
        Format::Wav16 => pcm.to_wav_rate(WavKind::I16, o.rate)?,
        Format::Wav24 => pcm.to_wav_rate(WavKind::I24, o.rate)?,
        Format::Wav32 => pcm.to_wav_rate(WavKind::F32, o.rate)?,
        Format::Flac => flac(pcm, o.rate)?,
        // 内蔵の変換器は純粋な正弦波だけの音で崩れることがあるため、ffmpeg があれば優先する
        Format::Mp3(k) if has_ffmpeg() => ffmpeg(pcm, o.rate, "mp3", "libmp3lame", k, song)?,
        Format::Mp3(k) => {
            let codec = engine_dir
                .map(|d| d.join(format!("mp3-codec{}", std::env::consts::EXE_SUFFIX)))
                .filter(|p| p.is_file())
                .ok_or_else(|| anyhow!("mp3-codec が見つかりません"))?;
            external(pcm, o.rate, "mp3", |i, out| {
                let mut c = crate::quiet_command(&codec);
                c.arg("-i").arg(i).arg("-o").arg(out).args(["-b", &k.to_string()]);
                c
            })?
        }
        Format::Opus(k) => ffmpeg(pcm, RATE, "opus", "libopus", k, song)?,
        Format::Aac(k) => ffmpeg(pcm, o.rate, "m4a", "aac", k, song)?,
    };
    std::fs::write(path, data).with_context(|| format!("書き込めません: {}", path.display()))?;
    if o.lrc && !song.lines.is_empty() {
        std::fs::write(path.with_extension("lrc"), crate::align::to_lrc(&song.lines))?;
    }
    if o.json {
        std::fs::write(path.with_extension("json"), serde_json::to_vec_pretty(song)?)?;
    }
    Ok(())
}

fn flac(pcm: &Pcm, rate: u32) -> Result<Vec<u8>> {
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;
    let data: Vec<i32> = resample(pcm, RATE, rate).iter().flatten().map(|s| quantize(*s, 24)).collect();
    let conf = flacenc::config::Encoder::default().into_verified().map_err(|e| anyhow!("{e:?}"))?;
    let src = flacenc::source::MemSource::from_samples(&data, 2, 24, rate as usize);
    let st = flacenc::encode_with_fixed_block_size(&conf, src, conf.block_size).map_err(|e| anyhow!("{e:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    st.write(&mut sink).map_err(|e| anyhow!("{e:?}"))?;
    Ok(sink.as_slice().to_vec())
}

/// 一時ファイルを挟んで外部の変換器に任せる。
fn external(pcm: &Pcm, rate: u32, ext: &str, cmd: impl FnOnce(&Path, &Path) -> std::process::Command) -> Result<Vec<u8>> {
    let base = std::env::temp_dir().join(format!("kanadeic-{}", uuid::Uuid::new_v4().simple()));
    let (i, o) = (base.with_extension("in.wav"), base.with_extension(ext));
    // 変換器は 0 dB 超えを丸めるので、先に収めておく
    let p = if pcm.peak() > 1.0 { pcm.normalized(-0.1) } else { pcm.clone() };
    let res = (|| {
        std::fs::write(&i, p.to_wav_rate(WavKind::I16, rate)?)?;
        let out = cmd(&i, &o).output().context("変換器を起動できません")?;
        if !out.status.success() {
            bail!("変換に失敗しました: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or(""));
        }
        Ok(std::fs::read(&o)?)
    })();
    let _ = std::fs::remove_file(&i);
    let _ = std::fs::remove_file(&o);
    res
}

fn ffmpeg(pcm: &Pcm, rate: u32, ext: &str, codec: &str, kbps: u32, song: &Song) -> Result<Vec<u8>> {
    if !has_ffmpeg() {
        bail!("この形式には ffmpeg が必要です(PATH の通った場所に置いてください)");
    }
    external(pcm, rate, ext, |i, o| {
        let mut c = crate::quiet_command("ffmpeg");
        c.args(["-y", "-v", "error", "-i"]).arg(i).args(["-c:a", codec, "-b:a", &format!("{kbps}k")]);
        c.args(["-metadata", &format!("title={}", song.title)]).arg(o);
        c
    })
}

pub fn has_ffmpeg() -> bool {
    crate::quiet_command("ffmpeg").arg("-version").output().is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 書き出した音を読み戻せる() {
        let dir = std::env::temp_dir().join(format!("kanadeic-x-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let p: Pcm = (0..48000).map(|i| [(i as f32 * 0.05).sin() * 0.3, (i as f32 * 0.03).sin() * 0.3]).collect::<Vec<_>>().into();
        let song = Song { title: "a/b".into(), lines: vec![Default::default()], ..Default::default() };
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../engine/bin");
        for (name, format) in FORMATS {
            if (format.needs_ffmpeg() && !has_ffmpeg()) || (matches!(format, Format::Mp3(_)) && !engine.is_dir()) {
                continue;
            }
            let path = unique(&dir, &safe_name(&song.title), format.ext());
            export(&song, &p, &path, &Options { format: *format, rate: 48000, lrc: true, json: true }, Some(&engine)).unwrap();
            let q = Pcm::load(&path).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            assert!((q.seconds() - 1.0).abs() < 0.08, "{name} {}", q.seconds());
            // 圧縮形式は急な始まり・終わりで跳ねるので、中ほどで比べる
            let mid = q.slice(0.3, 0.7).peak();
            assert!((mid - 0.3).abs() < 0.03, "{name} {mid}");
        }
        assert!(dir.join("a_b.lrc").is_file() && dir.join("a_b (2).wav").is_file());
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(safe_name("con"), "_con");
        assert_eq!(safe_name(" a?. "), "a_");
    }
}
