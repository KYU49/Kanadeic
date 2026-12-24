//! 曲の編集。音は差し替えの無い部分を共有し、操作ごとに丸ごとの状態を残すので、
//! 元に戻す・やり直すは状態の入れ替えだけで済む。

use crate::pcm::{Frame, Pcm, RATE, db_to_gain, resample_ratio};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// 歌詞 1 行と、それが歌われる時刻(秒)。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub text: String,
    pub start: f32,
    pub end: f32,
}

impl Line {
    /// 実際に歌われているか。曲に入りきらず飛ばされた行は、長さがほぼ 0 になる。
    pub fn sung(&self) -> bool {
        self.end - self.start >= (self.text.chars().count() as f32 * 0.04).max(0.25)
    }
}

/// イントロ・サビなどの区間(秒)。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub name: String,
    pub start: f32,
    pub end: f32,
}

#[derive(Clone)]
struct Seg {
    buf: Arc<Vec<Frame>>,
    at: usize,
    len: usize,
}

/// 編集中の 1 状態。
#[derive(Clone, Default)]
pub struct Doc {
    segs: Vec<Seg>,
    len: usize,
    pub lines: Vec<Line>,
    pub sections: Vec<Section>,
}

pub type Range = std::ops::Range<usize>;

/// 切り貼りの境目に出る「プチッ」を消すための短いつなぎ(3 ms)。
const SEAM: usize = 144;

fn sec(i: usize) -> f32 {
    i as f32 / RATE as f32
}

pub fn samples(s: f32) -> usize {
    (s.max(0.0) as f64 * RATE as f64).round() as usize
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    Linear,
    Smooth,
    Exp,
}

impl Curve {
    fn at(self, x: f32) -> f32 {
        match self {
            Curve::Linear => x,
            Curve::Smooth => (x * std::f32::consts::FRAC_PI_2).sin(),
            Curve::Exp => x * x * x,
        }
    }
}

impl Doc {
    pub fn new(p: &Pcm, lines: Vec<Line>, sections: Vec<Section>) -> Self {
        Self { segs: vec![Seg { buf: p.0.clone(), at: 0, len: p.len() }], len: p.len(), lines, sections }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn seconds(&self) -> f32 {
        sec(self.len)
    }

    /// 1 本につなげた音。編集していなければ複製しない。
    pub fn render(&self) -> Pcm {
        if let [s] = &self.segs[..]
            && s.at == 0
            && s.len == s.buf.len()
        {
            return Pcm(s.buf.clone());
        }
        self.read(0..self.len).into()
    }

    pub fn read(&self, r: Range) -> Vec<Frame> {
        let mut out = Vec::with_capacity(r.len());
        let mut pos = 0;
        for s in &self.segs {
            let (a, b) = (r.start.max(pos), r.end.min(pos + s.len));
            if a < b {
                out.extend_from_slice(&s.buf[s.at + a - pos..s.at + b - pos]);
            }
            pos += s.len;
        }
        out
    }

    fn cut(&self, r: Range) -> Vec<Seg> {
        let mut out = vec![];
        let mut pos = 0;
        for s in &self.segs {
            let (a, b) = (r.start.max(pos), r.end.min(pos + s.len));
            if a < b {
                out.push(Seg { buf: s.buf.clone(), at: s.at + a - pos, len: b - a });
            }
            pos += s.len;
        }
        out
    }

    fn clamp(&self, r: &Range) -> Range {
        let a = r.start.min(self.len);
        a..r.end.clamp(a, self.len)
    }

    /// 範囲を別の音へ差し替える(時刻情報は触らない)。
    fn splice(&self, r: Range, with: Vec<Seg>) -> Doc {
        let mut segs = self.cut(0..r.start);
        segs.extend(with);
        segs.extend(self.cut(r.end..self.len));
        let len = segs.iter().map(|s| s.len).sum();
        Doc { segs, len, lines: self.lines.clone(), sections: self.sections.clone() }
    }

    fn put(&self, r: Range, data: Vec<Frame>) -> Doc {
        let len = data.len();
        self.splice(r, if len == 0 { vec![] } else { vec![Seg { buf: Arc::new(data), at: 0, len }] })
    }

    /// つなぎ目 at の前後をなめらかにする。
    fn heal(self, at: usize) -> Doc {
        let r = self.clamp(&(at.saturating_sub(SEAM)..at + SEAM));
        if at == 0 || at >= self.len || r.len() < 4 {
            return self;
        }
        let mut d = self.read(r.clone());
        let k = at - r.start;
        // 境目の段差を両側へ半分ずつ、端へ向けて薄めながら配る
        for ch in 0..2 {
            let step = d[k][ch] - d[k - 1][ch];
            for i in 0..k {
                d[i][ch] += step * 0.5 * ((i + 1) as f32 / k as f32);
            }
            let m = d.len() - k;
            for i in 0..m {
                d[k + i][ch] -= step * 0.5 * (1.0 - i as f32 / m as f32);
            }
        }
        self.put(r, d)
    }

    /// 範囲を消して詰める。
    pub fn delete(&self, r: &Range) -> Doc {
        let r = self.clamp(r);
        let mut d = self.splice(r.clone(), vec![]).heal(r.start);
        let (a, b) = (sec(r.start), sec(r.end));
        let f = |t: f32| if t <= a { t } else { (t - (b - a)).max(a) };
        d.lines.retain(|l| !(l.start >= a && l.end <= b));
        d.sections.retain(|s| !(s.start >= a && s.end <= b));
        d.lines.iter_mut().for_each(|l| (l.start, l.end) = (f(l.start), f(l.end)));
        d.sections.iter_mut().for_each(|s| (s.start, s.end) = (f(s.start), f(s.end)));
        d
    }

    /// 範囲だけを残す(切り出し)。
    pub fn crop(&self, r: &Range) -> Doc {
        let r = self.clamp(r);
        self.delete(&(r.end..self.len)).delete(&(0..r.start))
    }

    /// 別の曲・コピーした部分を差し込む。
    pub fn insert(&self, at: usize, clip: &Doc) -> Doc {
        let at = at.min(self.len);
        let mut d = self.splice(at..at, clip.segs.clone());
        let (t, n) = (sec(at), clip.seconds());
        let f = |x: f32| if x < t { x } else { x + n };
        // 差し込み位置をまたぐ区間は二つに割る
        let mut secs = vec![];
        for s in &self.sections {
            if s.start < t && s.end > t {
                secs.push(Section { end: t, ..s.clone() });
                secs.push(Section { start: t + n, end: s.end + n, ..s.clone() });
            } else {
                secs.push(Section { name: s.name.clone(), start: f(s.start), end: if s.start >= t { s.end + n } else { s.end } });
            }
        }
        secs.extend(clip.sections.iter().map(|s| Section { name: s.name.clone(), start: s.start + t, end: s.end + t }));
        d.lines.iter_mut().for_each(|l| (l.start, l.end) = (f(l.start), f(l.end)));
        d.lines.extend(clip.lines.iter().map(|l| Line { text: l.text.clone(), start: l.start + t, end: l.end + t }));
        d.sections = secs;
        d.sort();
        let end = at + clip.len;
        d.heal(end).heal(at)
    }

    fn sort(&mut self) {
        self.lines.sort_by(|a, b| a.start.total_cmp(&b.start));
        self.sections.sort_by(|a, b| a.start.total_cmp(&b.start));
    }

    /// 範囲を取り出す(コピー・分割用)。
    pub fn copy(&self, r: &Range) -> Doc {
        self.crop(r)
    }

    pub fn insert_silence(&self, at: usize, len: usize) -> Doc {
        self.insert(at, &Doc::new(&vec![[0.0; 2]; len].into(), vec![], vec![]))
    }

    /// 範囲の音を計算し直す。端は短くつないで段差を防ぐ。
    fn process(&self, r: &Range, f: impl FnOnce(&mut Vec<Frame>)) -> Doc {
        let r = self.clamp(r);
        if r.is_empty() {
            return self.clone();
        }
        let old = self.read(r.clone());
        let mut d = old.clone();
        f(&mut d);
        let n = SEAM.min(d.len() / 2);
        for i in 0..n {
            let w = (i + 1) as f32 / (n + 1) as f32;
            let j = d.len() - 1 - i;
            for ch in 0..2 {
                if r.start > 0 {
                    d[i][ch] = old[i][ch] * (1.0 - w) + d[i][ch] * w;
                }
                if r.end < self.len {
                    d[j][ch] = old[j][ch] * (1.0 - w) + d[j][ch] * w;
                }
            }
        }
        self.put(r, d)
    }

    pub fn gain(&self, r: &Range, db: f32) -> Doc {
        let g = db_to_gain(db);
        self.process(r, |d| d.iter_mut().for_each(|f| *f = [f[0] * g, f[1] * g]))
    }

    pub fn silence(&self, r: &Range) -> Doc {
        self.process(r, |d| d.fill([0.0; 2]))
    }

    pub fn reverse(&self, r: &Range) -> Doc {
        self.process(r, |d| d.reverse())
    }

    pub fn normalize(&self, r: &Range, db: f32) -> Doc {
        self.process(r, |d| {
            let p = d.iter().fold(0f32, |m, f| m.max(f[0].abs()).max(f[1].abs()));
            if p > 1e-6 {
                let g = db_to_gain(db) / p;
                d.iter_mut().for_each(|f| *f = [f[0] * g, f[1] * g]);
            }
        })
    }

    pub fn fade(&self, r: &Range, fade_in: bool, curve: Curve) -> Doc {
        let r = self.clamp(r);
        let mut d = self.read(r.clone());
        let n = d.len().max(2) as f32 - 1.0;
        for (i, f) in d.iter_mut().enumerate() {
            let x = i as f32 / n;
            let g = curve.at(if fade_in { x } else { 1.0 - x });
            *f = [f[0] * g, f[1] * g];
        }
        self.put(r, d)
    }

    /// 低音(200 Hz 以下)と高音(4 kHz 以上)の強さを変える。
    pub fn tone(&self, r: &Range, bass_db: f32, treble_db: f32) -> Doc {
        self.process(r, |d| {
            shelf(d, 200.0, bass_db, false);
            shelf(d, 4000.0, treble_db, true);
        })
    }

    /// 範囲を同じ長さの別の音で置き換え、境目を cross 秒かけて混ぜる。
    pub fn replace(&self, r: &Range, new: &[Frame], cross: f32) -> Doc {
        let r = self.clamp(r);
        let mut d = self.read(r.clone());
        let n = samples(cross).min(d.len() / 2).max(1);
        let len = d.len();
        for (i, f) in d.iter_mut().enumerate() {
            let w = if r.start > 0 { (i as f32 / n as f32).min(1.0) } else { 1.0 };
            let v = if r.end < self.len { ((len - 1 - i) as f32 / n as f32).min(1.0) } else { 1.0 };
            let w = w.min(v);
            let g = new.get(i).copied().unwrap_or([0.0; 2]);
            *f = [f[0] * (1.0 - w) + g[0] * w, f[1] * (1.0 - w) + g[1] * w];
        }
        self.put(r, d)
    }

    /// 別の音を重ねる。はみ出す分は切り捨てる。
    pub fn mix(&self, at: usize, other: &[Frame], db: f32) -> Doc {
        let r = self.clamp(&(at..at + other.len()));
        let g = db_to_gain(db);
        let mut d = self.read(r.clone());
        d.iter_mut().zip(other).for_each(|(a, b)| *a = [a[0] + b[0] * g, a[1] + b[1] * g]);
        self.put(r, d)
    }

    /// 速さ(tempo 倍)と高さ(半音)を別々に変える。
    pub fn stretch(&self, r: &Range, tempo: f32, semitones: f32) -> Doc {
        let r = self.clamp(r);
        let pitch = 2f64.powf(semitones as f64 / 12.0);
        let src = self.read(r.clone());
        // 先に高さの分だけ間延びさせ、読み取り速度を上げて長さと高さを合わせる
        let long = wsola(&src, tempo as f64 / pitch);
        let out = if semitones.abs() < 1e-4 { long } else { resample_ratio(&long, pitch) };
        let (a, b) = (sec(r.start), sec(r.end));
        let k = out.len() as f32 / r.len().max(1) as f32;
        let f = |t: f32| if t <= a { t } else if t <= b { a + (t - a) * k } else { t + (b - a) * (k - 1.0) };
        let end = r.start + out.len();
        let mut d = self.put(r.clone(), out).heal(end).heal(r.start);
        d.lines.iter_mut().for_each(|l| (l.start, l.end) = (f(l.start), f(l.end)));
        d.sections.iter_mut().for_each(|s| (s.start, s.end) = (f(s.start), f(s.end)));
        d
    }
}

fn shelf(d: &mut [Frame], hz: f32, db: f32, high: bool) {
    if db.abs() < 0.01 {
        return;
    }
    let a = 10f64.powf(db as f64 / 40.0);
    let w = std::f64::consts::TAU * hz as f64 / RATE as f64;
    let (s, c) = w.sin_cos();
    let al = s / 2.0 * 2f64.sqrt();
    let k = 2.0 * a.sqrt() * al;
    let g = if high { -1.0 } else { 1.0 };
    let b0 = a * ((a + 1.0) - g * (a - 1.0) * c + k);
    let b1 = g * 2.0 * a * ((a - 1.0) - g * (a + 1.0) * c);
    let b2 = a * ((a + 1.0) - g * (a - 1.0) * c - k);
    let a0 = (a + 1.0) + g * (a - 1.0) * c + k;
    let a1 = -g * 2.0 * ((a - 1.0) + g * (a + 1.0) * c);
    let a2 = (a + 1.0) + g * (a - 1.0) * c - k;
    for ch in 0..2 {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for f in d.iter_mut() {
            let x = f[ch] as f64;
            let y = (b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2) / a0;
            (x2, x1, y2, y1) = (x1, x, y1, y);
            f[ch] = y as f32;
        }
    }
}

/// 高さを変えずに速さだけ変える(波形の似た場所を重ねる方式)。
fn wsola(src: &[Frame], speed: f64) -> Vec<Frame> {
    const WIN: usize = 2048;
    const HOP: usize = WIN / 2;
    const SEEK: isize = 512;
    if (speed - 1.0).abs() < 1e-6 || src.len() < WIN * 2 {
        return src.to_vec();
    }
    let n = (src.len() as f64 / speed) as usize;
    let mut out = vec![[0f32; 2]; n + WIN];
    let get = |i: isize| if i >= 0 && (i as usize) < src.len() { src[i as usize] } else { [0.0; 2] };
    let win: Vec<f32> = (0..WIN).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WIN as f32).cos()).collect();
    let mut prev = 0isize;
    let mut k = 0;
    while k * HOP < n {
        let ideal = (k as f64 * HOP as f64 * speed) as isize;
        let mut best = ideal;
        if k > 0 {
            // 前の窓の自然な続きに一番似た位置を探す
            let want = prev + HOP as isize;
            let score = |c: isize| {
                let (mut xy, mut yy) = (0.0f32, 1e-9f32);
                for i in (0..HOP as isize).step_by(8) {
                    let (a, b) = (get(want + i), get(c + i));
                    let (a, b) = (a[0] + a[1], b[0] + b[1]);
                    xy += a * b;
                    yy += b * b;
                }
                xy / yy.sqrt()
            };
            let mut top = f32::MIN;
            for o in (-SEEK..=SEEK).step_by(8) {
                let s = score(ideal + o);
                if s > top {
                    (top, best) = (s, ideal + o);
                }
            }
            let mid = best;
            for o in -7..=7 {
                let s = score(mid + o);
                if s > top {
                    (top, best) = (s, mid + o);
                }
            }
        }
        for i in 0..WIN {
            let f = get(best + i as isize);
            // 先頭は重なる相手が無いので窓をかけない
            let w = if k == 0 && i < HOP { 1.0 } else { win[i] };
            if let Some(o) = out.get_mut(k * HOP + i) {
                o[0] += f[0] * w;
                o[1] += f[1] * w;
            }
        }
        prev = best;
        k += 1;
    }
    out.truncate(n);
    out
}

/// 元に戻す・やり直すの履歴。
pub struct History {
    past: Vec<Doc>,
    pub now: Doc,
    future: Vec<Doc>,
}

impl History {
    pub fn new(d: Doc) -> Self {
        Self { past: vec![], now: d, future: vec![] }
    }

    pub fn push(&mut self, d: Doc) {
        self.past.push(std::mem::replace(&mut self.now, d));
        self.future.clear();
        if self.past.len() > 100 {
            self.past.remove(0);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(d) = self.past.pop() else { return false };
        self.future.push(std::mem::replace(&mut self.now, d));
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(d) = self.future.pop() else { return false };
        self.past.push(std::mem::replace(&mut self.now, d));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Doc {
        let p: Pcm = (0..RATE as usize * 10).map(|i| [(i as f32 * 0.02).sin() * 0.5; 2]).collect::<Vec<_>>().into();
        let l = |t: &str, a, b| Line { text: t.into(), start: a, end: b };
        let s = |t: &str, a, b| Section { name: t.into(), start: a, end: b };
        Doc::new(&p, vec![l("一", 1.0, 2.0), l("二", 5.0, 6.0)], vec![s("verse", 0.0, 4.0), s("chorus", 4.0, 10.0)])
    }

    #[test]
    fn 消すと歌詞と区間も詰まる() {
        let d = doc().delete(&(samples(3.0)..samples(5.0)));
        assert_eq!(d.len(), samples(8.0));
        assert_eq!((d.lines[1].start, d.lines[1].end), (3.0, 4.0));
        assert_eq!((d.sections[0].end, d.sections[1].start, d.sections[1].end), (3.0, 3.0, 8.0));
        assert_eq!(d.render().len(), d.len());
        assert_eq!(doc().delete(&(samples(0.5)..samples(2.5))).lines.len(), 1);
    }

    #[test]
    fn 差し込みと切り出しは元の音を保つ() {
        let d = doc();
        let c = d.copy(&(samples(1.0)..samples(2.0)));
        assert_eq!((c.len(), c.lines[0].start), (samples(1.0), 0.0));
        let e = d.insert(samples(5.0), &c);
        assert_eq!(e.len(), samples(11.0));
        assert_eq!(e.sections.iter().map(|s| s.name.as_str()).filter(|n| *n == "chorus").count(), 2);
        let (a, b) = (d.render(), e.render());
        assert_eq!(a[samples(3.0)], b[samples(3.0)]);
        assert_eq!(a[samples(7.0)], b[samples(8.0)]);
    }

    #[test]
    fn 範囲外には影響しない() {
        let d = doc();
        let r = samples(2.0)..samples(4.0);
        for e in [d.gain(&r, -6.0), d.silence(&r), d.reverse(&r), d.tone(&r, 6.0, -6.0), d.fade(&r, true, Curve::Smooth), d.normalize(&r, -1.0), d.replace(&r, &[[0.0; 2]; 96000], 0.05), d.mix(r.start, &[[0.1; 2]; 96000], 0.0)] {
            assert_eq!(e.len(), d.len());
            let (a, b) = (d.render(), e.render());
            assert!(a[..r.start] == b[..r.start] && a[r.end..] == b[r.end..]);
            assert!(a[r.start..r.end] != b[r.start..r.end]);
        }
        let m = d.gain(&r, -6.0206).render();
        assert!((m[samples(3.0)][0] / d.render()[samples(3.0)][0] - 0.5).abs() < 0.001);
    }

    #[test]
    fn 速さと高さは別々に変わる() {
        let cross = |p: &[Frame]| p.windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count() as f32 / sec(p.len());
        let d = doc();
        let base = cross(&d.render());
        let slow = d.stretch(&(0..d.len()), 0.8, 0.0);
        assert!((slow.seconds() - 12.5).abs() < 0.05, "{}", slow.seconds());
        assert!((cross(&slow.render()) / base - 1.0).abs() < 0.03);
        assert!((slow.lines[1].start - 6.25).abs() < 0.05);
        let up = d.stretch(&(0..d.len()), 1.0, 12.0);
        assert!((up.seconds() - 10.0).abs() < 0.05);
        assert!((cross(&up.render()) / base - 2.0).abs() < 0.06, "{}", cross(&up.render()) / base);
    }

    #[test]
    fn 履歴は行き来できる() {
        let mut h = History::new(doc());
        let d = h.now.delete(&(0..samples(1.0)));
        h.push(d);
        assert!(h.undo() && h.now.len() == samples(10.0) && h.redo() && h.now.len() == samples(9.0) && !h.redo());
    }
}
