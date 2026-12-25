//! 48 kHz ステレオの音データと、読み書き・変換・波形の要約。

use anyhow::{Context, Result, anyhow, bail};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

pub const RATE: u32 = 48000;
pub type Frame = [f32; 2];

#[derive(Clone, Default)]
pub struct Pcm(pub Arc<Vec<Frame>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WavKind {
    I16,
    I24,
    F32,
}

impl std::fmt::Debug for Pcm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pcm({})", self.0.len())
    }
}

impl PartialEq for Pcm {
    fn eq(&self, o: &Self) -> bool {
        Arc::ptr_eq(&self.0, &o.0) || self.0 == o.0
    }
}

impl From<Vec<Frame>> for Pcm {
    fn from(v: Vec<Frame>) -> Self {
        Self(Arc::new(v))
    }
}

impl std::ops::Deref for Pcm {
    type Target = [Frame];
    fn deref(&self) -> &[Frame] {
        &self.0
    }
}

impl Pcm {
    pub fn seconds(&self) -> f32 {
        self.len() as f32 / RATE as f32
    }

    /// 秒の範囲を切り出す。
    pub fn slice(&self, from: f32, to: f32) -> Pcm {
        let i = |s: f32| ((s.max(0.0) as f64 * RATE as f64).round() as usize).min(self.len());
        let (a, b) = (i(from), i(to));
        self[a..b.max(a)].to_vec().into()
    }

    pub fn peak(&self) -> f32 {
        self.iter().fold(0.0, |m, f| m.max(f[0].abs()).max(f[1].abs()))
    }

    pub fn map(&self, mut f: impl FnMut(usize, Frame) -> Frame) -> Pcm {
        self.iter().enumerate().map(|(i, v)| f(i, *v)).collect::<Vec<_>>().into()
    }

    pub fn gain(&self, g: f32) -> Pcm {
        self.map(|_, f| [f[0] * g, f[1] * g])
    }

    /// 最大音量を指定の dB に揃える。無音はそのまま。
    pub fn normalized(&self, db: f32) -> Pcm {
        let p = self.peak();
        if p < 1e-6 { self.clone() } else { self.gain(db_to_gain(db) / p) }
    }

    /// 対応形式のファイルを読み、48 kHz ステレオに揃える。
    pub fn load(path: &Path) -> Result<Pcm> {
        let f = std::fs::File::open(path).with_context(|| format!("開けません: {}", path.display()))?;
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        match decode(Box::new(f), &ext) {
            Ok(p) => Ok(p),
            // 苦手な形式は ffmpeg があれば任せる
            Err(e) => ffmpeg_decode(path).map_err(|_| e.context(format!("読めない形式です: {}", path.display()))),
        }
    }

    pub fn from_wav(bytes: &[u8]) -> Result<Pcm> {
        let mut r = hound::WavReader::new(Cursor::new(bytes))?;
        let s = r.spec();
        let ch = s.channels as usize;
        let v: Vec<f32> = match s.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
            hound::SampleFormat::Int => {
                let k = 1.0 / (1i64 << (s.bits_per_sample - 1)) as f32;
                r.samples::<i32>().map(|x| x.map(|x| x as f32 * k)).collect::<Result<_, _>>()?
            }
        };
        Ok(resample(&to_stereo(&v, ch), s.sample_rate, RATE).into())
    }

    pub fn to_wav(&self, kind: WavKind) -> Result<Vec<u8>> {
        self.to_wav_rate(kind, RATE)
    }

    pub fn to_wav_rate(&self, kind: WavKind, rate: u32) -> Result<Vec<u8>> {
        let data = resample(self, RATE, rate);
        let (bits, format) = match kind {
            WavKind::I16 => (16, hound::SampleFormat::Int),
            WavKind::I24 => (24, hound::SampleFormat::Int),
            WavKind::F32 => (32, hound::SampleFormat::Float),
        };
        let spec = hound::WavSpec { channels: 2, sample_rate: rate, bits_per_sample: bits, sample_format: format };
        let mut out = Vec::with_capacity(data.len() * 2 * bits as usize / 8 + 100);
        let mut w = hound::WavWriter::new(Cursor::new(&mut out), spec)?;
        for f in &data {
            for s in f {
                match kind {
                    WavKind::F32 => w.write_sample(*s)?,
                    _ => w.write_sample(quantize(*s, bits as u32))?,
                }
            }
        }
        w.finalize()?;
        Ok(out)
    }

    /// 参照用に、曲の前・中・後ろから均等に抜き出して約 30 秒にまとめる。
    pub fn reference(sources: &[Pcm]) -> Option<Pcm> {
        // 標準の品質では、小さい録音のままだと声が少し寄りにくい。音量をそろえておく
        let sources: Vec<Pcm> = sources.iter().filter(|p| !p.is_empty()).map(|p| p.normalized(-1.0)).collect();
        if sources.is_empty() {
            return None;
        }
        let each = (30.0 / sources.len() as f32).max(6.0);
        let mut out = vec![];
        for p in &sources {
            let total = p.seconds();
            if total <= each {
                out.extend_from_slice(p);
                continue;
            }
            for k in 0..3 {
                let (lo, w) = (total / 3.0 * k as f32, total / 3.0);
                let at = lo + (w - each / 3.0) / 2.0;
                out.extend_from_slice(&p.slice(at, at + each / 3.0));
            }
        }
        Some(out.into())
    }
}

pub fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

pub(crate) fn quantize(s: f32, bits: u32) -> i32 {
    let m = (1i64 << (bits - 1)) as f32;
    (s * m).round().clamp(-m, m - 1.0) as i32
}

fn to_stereo(v: &[f32], ch: usize) -> Vec<Frame> {
    match ch {
        0 => vec![],
        1 => v.iter().map(|s| [*s, *s]).collect(),
        _ => v.chunks_exact(ch).map(|c| [c[0], c[1]]).collect(),
    }
}

fn decode(src: Box<std::fs::File>, ext: &str) -> Result<Pcm> {
    use symphonia::core::errors::Error;
    use symphonia::core::formats::{TrackType, probe::Hint};
    use symphonia::core::io::MediaSourceStream;
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mss = MediaSourceStream::new(src, Default::default());
    let mut fmt = symphonia::default::get_probe().probe(&hint, mss, Default::default(), Default::default())?;
    let track = fmt.default_track(TrackType::Audio).ok_or_else(|| anyhow!("音が入っていません"))?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or_else(|| anyhow!("音の形式が分かりません"))?;
    let mut dec = symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
    let (mut rate, mut ch) = (RATE, 2usize);
    let (mut all, mut buf) = (vec![], vec![]);
    loop {
        let packet = match fmt.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != id {
            continue;
        }
        match dec.decode(&packet) {
            Ok(b) => {
                rate = b.spec().rate();
                ch = b.spec().channels().count();
                b.copy_to_vec_interleaved::<f32>(&mut buf);
                all.extend(to_stereo(&buf, ch));
            }
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    if all.is_empty() || ch == 0 {
        bail!("音が入っていません");
    }
    Ok(resample(&all, rate, RATE).into())
}

fn ffmpeg_decode(path: &Path) -> Result<Pcm> {
    let out = crate::quiet_command("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", "48000", "-"])
        .output()?;
    if !out.status.success() || out.stdout.is_empty() {
        bail!("ffmpeg でも読めません");
    }
    let f = |c: &[u8]| f32::from_le_bytes(c.try_into().unwrap());
    Ok(out.stdout.chunks_exact(8).map(|c| [f(&c[..4]), f(&c[4..])]).collect::<Vec<_>>().into())
}

/// 窓付き sinc による高品質なレート変換。
pub fn resample(src: &[Frame], from: u32, to: u32) -> Vec<Frame> {
    if from == to || src.is_empty() || from == 0 {
        return src.to_vec();
    }
    resample_ratio(src, from as f64 / to as f64)
}

/// step = 出力 1 サンプルごとに入力を何サンプル進めるか。
pub fn resample_ratio(src: &[Frame], step: f64) -> Vec<Frame> {
    const HALF: usize = 24;
    const PHASES: usize = 512;
    let cut = (1.0 / step).min(1.0) * 0.97;
    let half = (HALF as f64 / cut.min(1.0)).ceil() as usize;
    // 位相ごとの係数を先に作っておく
    let table: Vec<f32> = (0..=PHASES)
        .flat_map(|p| {
            let frac = p as f64 / PHASES as f64;
            let mut k: Vec<f64> = (0..half * 2)
                .map(|i| {
                    let x = i as f64 - (half as f64 - 1.0) - frac;
                    let w = 0.5 + 0.5 * (std::f64::consts::PI * (x / half as f64).clamp(-1.0, 1.0)).cos();
                    let a = std::f64::consts::PI * x * cut;
                    w * if a.abs() < 1e-9 { cut } else { cut * a.sin() / a }
                })
                .collect();
            let s: f64 = k.iter().sum();
            k.iter_mut().for_each(|v| *v /= s);
            k.into_iter().map(|v| v as f32)
        })
        .collect();
    let n = (src.len() as f64 / step).round() as usize;
    let one = |i: usize| -> Frame {
        let pos = i as f64 * step;
        let base = pos.floor();
        let ph = ((pos - base) * PHASES as f64).round() as usize;
        let k = &table[ph * half * 2..(ph + 1) * half * 2];
        let start = base as isize - (half as isize - 1);
        let mut o = [0f32; 2];
        for (j, c) in k.iter().enumerate() {
            let at = start + j as isize;
            if at >= 0 && (at as usize) < src.len() {
                let f = src[at as usize];
                o[0] += f[0] * c;
                o[1] += f[1] * c;
            }
        }
        o
    };
    // 長い曲でも待たせないよう、分けて同時に計算する
    let threads = std::thread::available_parallelism().map_or(4, |v| v.get()).min(8);
    let chunk = n.div_ceil(threads).max(1);
    let mut out = vec![[0f32; 2]; n];
    std::thread::scope(|s| {
        for (c, part) in out.chunks_mut(chunk).enumerate() {
            let one = &one;
            s.spawn(move || part.iter_mut().enumerate().for_each(|(i, v)| *v = one(c * chunk + i)));
        }
    });
    out
}

/// 波形を描くための要約。256 サンプルごとの最小・最大・実効値。
#[derive(Clone, Default)]
pub struct Peaks {
    pub bins: Arc<Vec<[f32; 3]>>,
}

pub const PEAK_BIN: usize = 256;

impl Peaks {
    pub fn new(p: &[Frame]) -> Self {
        let bins = p
            .chunks(PEAK_BIN)
            .map(|c| {
                let (mut lo, mut hi, mut sq) = (f32::MAX, f32::MIN, 0.0);
                for f in c {
                    let m = (f[0] + f[1]) * 0.5;
                    lo = lo.min(f[0]).min(f[1]);
                    hi = hi.max(f[0]).max(f[1]);
                    sq += m * m;
                }
                [lo, hi, (sq / c.len() as f32).sqrt()]
            })
            .collect();
        Self { bins: Arc::new(bins) }
    }

    /// サンプル範囲 [a, b) の要約。
    pub fn range(&self, a: f64, b: f64) -> [f32; 3] {
        let i = (a / PEAK_BIN as f64).floor().max(0.0) as usize;
        let j = ((b / PEAK_BIN as f64).ceil() as usize).clamp(i + 1, self.bins.len().max(i + 1));
        let s = self.bins.get(i..j.min(self.bins.len())).unwrap_or(&[]);
        if s.is_empty() {
            return [0.0; 3];
        }
        let mut o = [f32::MAX, f32::MIN, 0.0];
        for v in s {
            o[0] = o[0].min(v[0]);
            o[1] = o[1].max(v[1]);
            o[2] += v[2];
        }
        o[2] /= s.len() as f32;
        o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f32, sec: f32) -> Vec<Frame> {
        (0..(rate as f32 * sec) as usize)
            .map(|i| {
                let s = (i as f32 * hz * std::f32::consts::TAU / rate as f32).sin() * 0.5;
                [s, -s]
            })
            .collect()
    }

    #[test]
    fn レート変換しても同じ音のまま() {
        let out = resample(&sine(44100, 1000.0, 1.0), 44100, 48000);
        let want = sine(48000, 1000.0, 1.0);
        assert_eq!(out.len(), 48000);
        let e = out[2000..46000].iter().zip(&want[2000..46000]).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0, f32::max);
        assert!(e < 0.002, "ずれ {e}");
    }

    #[test]
    fn wavは往復できる() {
        let p: Pcm = sine(48000, 440.0, 0.1).into();
        let f = Pcm::from_wav(&p.to_wav(WavKind::F32).unwrap()).unwrap();
        assert!(f.iter().zip(p.iter()).all(|(a, b)| a == b));
        let i = Pcm::from_wav(&p.to_wav(WavKind::I24).unwrap()).unwrap();
        assert!(i.iter().zip(p.iter()).all(|(a, b)| (a[0] - b[0]).abs() < 1e-6));
    }

    #[test]
    fn 参照は三か所から三十秒になる() {
        let p: Pcm = vec![[0.1, 0.1]; 48000 * 120].into();
        assert!((Pcm::reference(&[p.clone()]).unwrap().seconds() - 30.0).abs() < 0.01);
        assert!((Pcm::reference(&[p.clone(), p]).unwrap().seconds() - 30.0).abs() < 0.01);
        let quiet: Pcm = vec![[0.01, 0.0]; 48000].into();
        assert!(Pcm::reference(&[quiet]).unwrap().peak() > 0.8);
        assert!(Pcm::reference(&[]).is_none());
    }
}
