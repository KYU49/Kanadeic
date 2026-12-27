//! 曲の編集。音は差し替えの無い部分を共有し、操作ごとに丸ごとの状態を残すので、
//! 元に戻す・やり直すは状態の入れ替えだけで済む。

use crate::pcm::{Frame, Pcm, RATE, db_to_gain, resample_ratio};
use chrono::{DateTime, Local};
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

/// ある範囲のバリアント 1 つ。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Take {
    /// 音のファイルの名前
    pub id: String,
    /// どうやって作ったか
    pub origin: String,
    pub caption: String,
    pub created: DateTime<Local>,
    /// まだ一度も選んでいない
    pub fresh: bool,
    /// 利用者が付けた良し悪しの印
    pub good: Option<bool>,
    /// 範囲の頭からの時刻で持つ歌詞
    pub lines: Vec<Line>,
    /// 直すときに選んだ範囲(頭からの秒)。無ければ全体
    pub area: Option<(f32, f32)>,
    #[serde(skip)]
    pub pcm: Pcm,
}

impl Take {
    /// 良し悪しを付ける。付けたなら、もう聴いている。
    pub fn rate(&mut self, good: Option<bool>) {
        self.good = good;
        self.fresh &= good.is_none();
    }

    /// 範囲 r(秒では a〜b)だけを切り出した、新しいバリアント。
    fn cut(&self, r: &Range, a: f32, b: f32) -> Take {
        let lines = self.lines.iter().filter(|l| within(l, a, b)).map(|l| Line { text: l.text.clone(), start: l.start - a, end: l.end - a }).collect();
        let area = self.area.map(|(x, y)| ((x - a).max(0.0), y.min(b) - a)).filter(|(x, y)| x < y);
        Take { id: Take::default().id, lines, area, pcm: self.pcm[r.clone()].to_vec().into(), ..self.clone() }
    }
}

impl Default for Take {
    fn default() -> Self {
        Self { id: uuid::Uuid::new_v4().simple().to_string()[..12].into(), origin: String::new(), caption: String::new(), created: Local::now(), fresh: false, good: None, lines: vec![], area: None, pcm: Pcm::default() }
    }
}

/// バリアントを切り替えられる範囲(秒)。範囲どうしは重ならない。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    pub start: f32,
    pub end: f32,
    /// 今、曲に入っているもの
    pub now: usize,
    /// 先頭は直す前の音
    pub takes: Vec<Take>,
    /// 直した所ごとに分けてある。前の版の記録では false
    pub exact: bool,
}

/// 同じ範囲を直したバリアントのまとまり。範囲は秒。
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    pub start: f32,
    pub end: f32,
    pub takes: Vec<usize>,
}

impl Spot {
    pub fn range(&self) -> Range {
        samples(self.start)..samples(self.end)
    }

    /// 選んだ範囲ごとに分けたバリアント。重なる範囲のものは、同時には曲に入らない。
    pub fn bars(&self) -> Vec<Bar> {
        let mut out: Vec<Bar> = vec![];
        for (k, t) in self.takes.iter().enumerate().skip(1) {
            let (a, b) = t.area.map_or((self.start, self.end), |(a, b)| ((self.start + a).min(self.end), (self.start + b).min(self.end)));
            match out.iter_mut().find(|x| (x.start - a).abs() < 0.05 && (x.end - b).abs() < 0.05) {
                Some(x) => x.takes.push(k),
                None => out.push(Bar { start: a, end: b, takes: vec![k] }),
            }
        }
        out
    }

    /// 選んだ範囲の記録が無いバリアントについて、元にした音との違いから範囲を求める。
    fn measure(&mut self) {
        for k in 1..self.takes.len() {
            let n = self.takes[k].pcm.len();
            if self.takes[k].area.is_some() || n == 0 || self.takes.iter().any(|t| t.pcm.len() != n) {
                continue;
            }
            // 違いが一番狭いものを、元にした音とみなす
            let new = &self.takes[k].pcm;
            let near = (0..k).map(|j| {
                let old = &self.takes[j].pcm;
                let d = |i: &usize| differ(&new[*i], &old[*i]);
                // 端は切り替えのときに混ざるので比べない。すぐ内側から違えば、端まで直したものとみなす
                let inner = BLEND.min(n / 2)..n - BLEND.min(n / 2);
                let ends = inner.clone().find(d).map(|a| (a, inner.clone().rev().find(d).unwrap() + 1));
                (j, ends.map(|(a, b)| (if a < 2 * BLEND { 0 } else { a }, if b + 2 * BLEND > n { n } else { b })))
            });
            let Some((j, found)) = near.min_by_key(|(_, r)| r.map_or(0, |(a, b)| b - a)) else { continue };
            let area = match found {
                None => self.takes[j].area,
                Some((a, b)) => {
                    let (a, b) = (sec(a), sec(b));
                    // なじませる分だけのずれなら、同じ範囲を直したものとみなす
                    let same = self.takes[1..k].iter().filter_map(|t| t.area).find(|(x, y)| (x - a).abs() < 0.6 && (y - b).abs() < 0.6);
                    Some(same.unwrap_or((a, b)))
                }
            };
            self.takes[k].area = area;
        }
    }

    /// 範囲の頭から数えた r だけに縮める。
    fn crop(&mut self, r: Range) {
        let (a, b) = (sec(r.start), sec(r.end));
        self.takes.iter_mut().for_each(|t| *t = t.cut(&r, a, b));
        let at = self.range().start;
        (self.start, self.end) = (sec(at + r.start), sec(at + r.end));
    }

    /// 範囲 r で、バリアント i と j の音が同じか。
    fn same(&self, i: usize, j: usize, r: &Range) -> bool {
        let (a, b) = (&self.takes[i].pcm[r.clone()], &self.takes[j].pcm[r.clone()]);
        a.iter().zip(b).all(|(a, b)| !differ(a, b))
    }

    /// x と y が別々に直した所か。片方だけの直しを引き継いだものや、片方だけを直したものがあれば、別とみなす。
    fn apart(&self, x: &Range, y: &Range) -> bool {
        let n = self.takes.len();
        let kept = |x: &Range, y: &Range| (1..n).any(|i| !self.same(0, i, x) && (i + 1..n).any(|j| self.same(i, j, x) && !self.same(i, j, y)));
        let only = |x: &Range, y: &Range| (1..n).any(|i| !self.same(0, i, x) && self.same(0, i, y));
        kept(x, y) || kept(y, x) || (only(x, y) && only(y, x))
    }

    /// 直した所ごとに分ける。同じ音になったバリアントは 1 つにする。
    fn split(mut self) -> Vec<Spot> {
        self.exact = true;
        let n = self.takes.first().map_or(0, |t| t.pcm.len());
        if n == 0 || n != self.range().len() || self.takes.iter().any(|t| t.pcm.len() != n) {
            return vec![self];
        }
        // どれかのバリアントで音が違う所を、間の空いた所で区切る
        let mut parts: Vec<Range> = vec![];
        for i in (0..n).filter(|i| self.takes[1..].iter().any(|t| differ(&t.pcm[*i], &self.takes[0].pcm[*i]))) {
            match parts.last_mut() {
                Some(p) if i - p.end < SPILL / 4 => p.end = i + 1,
                _ => parts.push(i..i + 1),
            }
        }
        let mut out: Vec<Range> = vec![];
        for p in parts {
            match out.last_mut() {
                Some(q) if !self.apart(q, &p) => q.end = p.end,
                _ => out.push(p),
            }
        }
        if out.len() < 2 {
            return vec![self];
        }
        let head = self.range().start;
        out.into_iter()
            .map(|p| {
                let r = p.start.saturating_sub(BLEND)..(p.end + BLEND).min(n);
                let (a, b) = (sec(r.start), sec(r.end));
                let mut s = Spot { start: sec(head + r.start), end: sec(head + r.end), now: 0, takes: vec![], exact: true };
                let mut from: Vec<usize> = vec![];
                for (i, t) in self.takes.iter().enumerate() {
                    let k = from.iter().position(|j| self.same(*j, i, &r)).unwrap_or(from.len());
                    if k == from.len() {
                        from.push(i);
                        s.takes.push(t.cut(&r, a, b));
                    }
                    s.takes[k].fresh &= t.fresh;
                    if i == self.now {
                        s.now = k;
                    }
                }
                s
            })
            .collect()
    }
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
    pub spots: Vec<Spot>,
}

pub type Range = std::ops::Range<usize>;

/// 切り貼りの境目に出る「プチッ」を消すための短いつなぎ(3 ms)。
const SEAM: usize = 144;
/// バリアントを切り替えるときに、境目で混ぜる長さ(10 ms)。
const BLEND: usize = 480;

/// これより短いはみ出しは、直した所として数えない。
const SPILL: usize = RATE as usize;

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
        Self { segs: vec![Seg { buf: p.0.clone(), at: 0, len: p.len() }], len: p.len(), lines, sections, spots: vec![] }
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
        Doc { segs, len, lines: self.lines.clone(), sections: self.sections.clone(), spots: self.spots.clone() }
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
        d.spots.retain(|s| !(s.start >= a && s.end <= b));
        d.retime(f);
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
        // 途中に差し込まれたバリアントの範囲は、その分だけ延びる
        d.spots.iter_mut().for_each(|s| (s.start, s.end) = (f(s.start), if s.end > t { s.end + n } else { s.end }));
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
        d.retime(f);
        d
    }

    /// i 行目の歌詞の文字を直す。その間に行が変わっていたら何もしない。
    pub fn reword(&self, i: usize, old: &str, new: &str) -> Doc {
        let mut d = self.clone();
        if let Some(l) = d.lines.get_mut(i).filter(|l| l.text == old) {
            l.text = new.into();
        }
        d
    }

    /// 歌詞・区間・バリアントの範囲の時刻を、まとめて置き換える。
    fn retime(&mut self, f: impl Fn(f32) -> f32) {
        self.lines.iter_mut().for_each(|l| (l.start, l.end) = (f(l.start), f(l.end)));
        self.sections.iter_mut().for_each(|s| (s.start, s.end) = (f(s.start), f(s.end)));
        self.spots.iter_mut().for_each(|s| (s.start, s.end) = (f(s.start), f(s.end)));
    }

    /// 範囲の音と歌詞を、バリアントの形で取り出す。
    pub fn take(&self, r: &Range, like: Take) -> Take {
        let (a, b) = (sec(r.start), sec(r.end));
        let lines = self.lines.iter().filter(|l| within(l, a, b)).map(|l| Line { text: l.text.clone(), start: l.start - a, end: l.end - a }).collect();
        Take { lines, pcm: self.read(self.clamp(r)).into(), ..like }
    }

    /// 直した範囲を、バリアントを付ける単位に分ける。ふつうは範囲そのもの。区間を丸ごと含むほど広ければ、区間の境で切る。
    fn pieces(&self, r: &Range) -> Vec<Range> {
        let whole: Vec<Range> = self.sections.iter().map(|s| self.clamp(&(samples(s.start)..samples(s.end)))).collect();
        let mut out = vec![r.clone()];
        if whole.iter().any(|x| x.start + SPILL >= r.start && x.end <= r.end + SPILL) {
            let mut cuts: Vec<usize> = whole.iter().flat_map(|x| [x.start, x.end]).collect();
            cuts.sort_unstable();
            for c in cuts {
                let last = out.last_mut().unwrap();
                // すでに直した所の途中では切らない
                let inside = self.spots.iter().map(Spot::range).any(|x| x.start + SPILL < c && c + SPILL < x.end);
                if last.start + SPILL < c && c + SPILL < last.end && !inside {
                    let end = std::mem::replace(&mut last.end, c);
                    out.push(c..end);
                }
            }
        }
        out
    }

    /// 隣の直した所と少しだけ重なるときの境目を決める。core は利用者が選んだ範囲、r はなじませる分を足した範囲。
    /// なじませる分だけの重なりなら r を縮める。選んだ範囲に重なるなら、必ず全部を作り直せるよう隣の方を縮める。
    fn make_room(&mut self, r: &Range, core: &Range) -> Range {
        let mut r = r.clone();
        for s in &mut self.spots {
            let x = s.range();
            let over = x.end.min(r.end).saturating_sub(x.start.max(r.start));
            if over == 0 || over > (r.len() / 2).min(x.len() / 2).min(SPILL * 3 / 2) {
                continue;
            }
            let before = x.start < r.start;
            if x.end <= core.start || x.start >= core.end {
                if before { r.start = x.end } else { r.end = x.start }
            } else {
                let rest = if before { 0..x.len() - over } else { over..x.len() };
                // 直した所が残らないバリアントがあるなら、縮めずにまとめる
                let left = |t: &Take| t.area.is_none_or(|(a, b)| b.min(sec(rest.end)) - a.max(sec(rest.start)) > 0.05);
                if s.takes.iter().all(|t| t.pcm.len() == x.len() && left(t)) {
                    s.crop(rest);
                }
            }
        }
        r
    }

    /// 重なる範囲をまとめて 1 つにし、その番号を返す。今までのバリアントは全て残る。
    fn join(&mut self, hit: &[usize], u: Range) -> usize {
        let cut = |e: &Doc, like: Take| e.take(&(u.start..(u.end + e.len()).saturating_sub(self.len())), like);
        let mut old = self.clone();
        hit.iter().for_each(|i| old.enter(*i, 0));
        let mut one = Spot { start: sec(u.start), end: sec(u.end), now: 0, takes: vec![cut(&old, Take::default())], exact: true };
        for &i in hit {
            let s = &self.spots[i];
            for (k, t) in s.takes.iter().enumerate().skip(1) {
                let mut e = self.clone();
                if k != s.now {
                    e.enter(i, k);
                } else if one.now > 0 {
                    // 今の状態は、もう入れてある
                    continue;
                } else {
                    one.now = one.takes.len();
                }
                let (a, b) = t.area.unwrap_or((0.0, s.end - s.start));
                let at = s.start - one.start;
                one.takes.push(cut(&e, Take { id: Take::default().id, pcm: Pcm::default(), area: Some((at + a, at + b)), ..t.clone() }));
            }
        }
        let mut n = 0..;
        self.spots.retain(|_| !hit.contains(&n.next().unwrap()));
        self.spots.push(one);
        self.spots.len() - 1
    }

    /// 前の版が 1 つにまとめて残した記録を、直した所ごとに分ける。
    pub fn split_spots(&mut self) {
        self.spots = std::mem::take(&mut self.spots).into_iter().flat_map(|s| if s.exact { vec![s] } else { s.split() }).collect();
    }

    /// バリアントの範囲を、実際に音が違う所まで狭める。
    pub fn tighten(&mut self) {
        for s in &mut self.spots {
            let Some((old, rest)) = s.takes.split_first() else { continue };
            let n = old.pcm.len();
            if n != s.range().len() || rest.iter().any(|t| t.pcm.len() != n) {
                continue;
            }
            let differs = |i: &usize| rest.iter().any(|t| differ(&t.pcm[*i], &old.pcm[*i]));
            let (Some(a), Some(b)) = ((0..n).find(differs), (0..n).rev().find(differs)) else { continue };
            let (a, b) = (a.saturating_sub(BLEND), (b + 1 + BLEND).min(n));
            if n - (b - a) < SPILL / 2 {
                continue;
            }
            s.crop(a..b);
        }
    }

    pub fn measure(&mut self) {
        self.spots.iter_mut().for_each(Spot::measure);
    }

    /// 今入っているバリアントに、その後の編集を写し取る。
    pub fn settled(&self) -> Doc {
        let mut d = self.clone();
        for s in &mut d.spots {
            let r = s.range();
            let Some(t) = s.takes.get_mut(s.now) else { continue };
            let new = self.take(&r, t.clone());
            // 端は切り替えのときに混ざるので比べない
            let inner = |p: &Pcm| BLEND..p.len().saturating_sub(BLEND).max(BLEND);
            let same = new.pcm.len().abs_diff(t.pcm.len()) <= 4 && {
                let r = inner(if new.pcm.len() < t.pcm.len() { &new.pcm } else { &t.pcm });
                r.end <= r.start || new.pcm[r.clone()].iter().zip(&t.pcm[r]).all(|(a, b)| (a[0] - b[0]).abs() < 1e-5 && (a[1] - b[1]).abs() < 1e-5)
            };
            *t = if same { Take { lines: new.lines, ..t.clone() } } else { Take { id: Take::default().id, area: new.area.filter(|_| new.pcm.len().abs_diff(t.pcm.len()) <= 4), ..new } };
        }
        d
    }

    /// i 番目の範囲に、k 番目のバリアントを入れる。
    pub fn choose(&self, i: usize, k: usize) -> Doc {
        let mut d = self.settled();
        if d.spots.get(i).is_some_and(|s| k < s.takes.len()) {
            d.enter(i, k);
        }
        d
    }

    fn enter(&mut self, i: usize, k: usize) {
        let (r, t) = (self.clamp(&self.spots[i].range()), self.spots[i].takes[k].clone());
        let (a, b) = (sec(r.start), sec(r.end));
        let mut d = if t.pcm.len().abs_diff(r.len()) <= 4 {
            // 境目はいつも直す前の音と混ぜる。今の音と混ぜると、切り替えるたびに境目がずれていく
            let old = &self.spots[i].takes[0].pcm;
            let d = if old.len().abs_diff(r.len()) <= 4 {
                let mut old = old.to_vec();
                old.resize(r.len(), old.last().copied().unwrap_or_default());
                self.put(r.clone(), old)
            } else {
                self.clone()
            };
            if k == 0 { d } else { d.replace(&r, &t.pcm, BLEND as f32 / RATE as f32) }
        } else {
            // 後から長さを変えたバリアントでは、後ろをずらす
            let mut d = self.put(r.clone(), t.pcm.to_vec()).heal(r.start + t.pcm.len()).heal(r.start);
            let n = t.pcm.seconds();
            d.retime(|x| if x <= a { x } else if x < b { a + (x - a) * n / (b - a) } else { x - (b - a) + n });
            d
        };
        let end = d.spots[i].end;
        d.lines.retain(|l| !within(l, a, end));
        d.lines.extend(t.lines.iter().map(|l| Line { text: l.text.clone(), start: l.start + a, end: l.end + a }));
        d.sort();
        d.spots[i].now = k;
        d.spots[i].takes[k].fresh = false;
        *self = d;
    }

    /// 直した結果 new(同じ長さ)の範囲 r を、バリアントとして加える。core は、なじませる分を除いた範囲。pick なら、それに切り替える。
    pub fn add_take(&self, r: &Range, core: &Range, new: &Doc, like: &Take, pick: bool) -> Doc {
        let mut d = self.settled();
        for c in d.pieces(&d.clamp(r)) {
            let c = d.make_room(&c, core);
            if c.is_empty() {
                continue;
            }
            let mine = c.start.max(core.start)..c.end.min(core.end);
            let mine = if mine.is_empty() { c.clone() } else { mine };
            let ranges: Vec<Range> = d.spots.iter().map(Spot::range).collect();
            let hit: Vec<usize> = (0..ranges.len()).filter(|i| ranges[*i].start < c.end && c.start < ranges[*i].end).collect();
            let u = hit.iter().fold(c, |u, i| u.start.min(ranges[*i].start)..u.end.max(ranges[*i].end));
            let i = match hit[..] {
                [] => {
                    let old = d.take(&u, Take::default());
                    d.spots.push(Spot { start: sec(u.start), end: sec(u.end), now: 0, takes: vec![old], exact: true });
                    d.spots.len() - 1
                }
                [i] if ranges[i] == u => i,
                _ => d.join(&hit, u.clone()),
            };
            let area = Some((sec(mine.start - u.start), sec(mine.end - u.start)));
            d.spots[i].takes.push(new.take(&u, Take { id: Take::default().id, fresh: true, area, ..like.clone() }));
            if pick {
                d.enter(i, d.spots[i].takes.len() - 1);
            }
        }
        d.spots.sort_by(|a, b| a.start.total_cmp(&b.start));
        d
    }

    /// バリアントに良し悪しの印を付ける。
    pub fn mark(&mut self, id: &str, good: Option<bool>) {
        self.spots.iter_mut().flat_map(|s| &mut s.takes).filter(|t| t.id == id).for_each(|t| t.rate(good));
    }

    /// バリアントを消す。入っているものなら、直す前の音に戻す。残りが 1 つなら範囲ごと外す。
    pub fn drop_take(&self, i: usize, k: usize) -> Doc {
        let mut d = self.settled();
        let Some(n) = d.spots.get(i).map(|s| s.takes.len()).filter(|n| k > 0 && k < *n) else { return d };
        if d.spots[i].now == k {
            d.enter(i, 0);
        }
        let s = &mut d.spots[i];
        s.takes.remove(k);
        s.now -= usize::from(s.now > k);
        if n == 2 {
            d.spots.remove(i);
        }
        d
    }
}

fn differ(a: &Frame, b: &Frame) -> bool {
    (a[0] - b[0]).abs() > 1e-5 || (a[1] - b[1]).abs() > 1e-5
}

/// 歌詞の行が、真ん中で数えて範囲に入るか。
fn within(l: &Line, a: f32, b: f32) -> bool {
    let m = (l.start + l.end) / 2.0;
    m >= a && m < b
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

/// 速さを変えるとき、波形を重ねてつなぐ間隔(サンプル)。
pub(crate) const HOP: usize = 1024;

/// want からの音に一番似た続きを、ideal の近くから探す。
pub(crate) fn follow(src: &[Frame], want: isize, ideal: isize) -> isize {
    const SEEK: isize = 512;
    let get = |i: isize| if i >= 0 && (i as usize) < src.len() { src[i as usize] } else { [0.0; 2] };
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
    let (mut top, mut best) = (f32::MIN, ideal);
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
    best
}

/// 高さを変えずに速さだけ変える(波形の似た場所を重ねる方式)。
fn wsola(src: &[Frame], speed: f64) -> Vec<Frame> {
    const WIN: usize = HOP * 2;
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
        let best = if k > 0 { follow(src, prev + HOP as isize, ideal) } else { ideal };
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

    /// 印は音の編集ではないので、取り消しても消えないよう全ての状態に付ける。
    pub fn mark(&mut self, id: &str, good: Option<bool>) {
        self.past.iter_mut().chain(&mut self.future).chain([&mut self.now]).for_each(|d| d.mark(id, good));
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

    /// 範囲 r を音の大きさ v で塗り、直した結果として加える。
    fn fixed(d: &Doc, r: std::ops::Range<f32>, v: f32, pick: bool) -> Doc {
        let r = samples(r.start)..samples(r.end);
        d.add_take(&r, &r, &d.replace(&r, &vec![[v; 2]; r.len()], 0.0), &Take { origin: "直し".into(), ..Default::default() }, pick)
    }

    fn marks(d: &Doc) -> Vec<(f32, f32, usize, usize)> {
        d.spots.iter().map(|s| (s.start, s.end, s.now, s.takes.len())).collect()
    }

    #[test]
    fn 直した所だけを切り替えられる() {
        let d = doc();
        let p = d.render();
        // 区間をまたいでも、直した範囲そのものに付く
        let r = samples(2.5)..samples(6.0);
        let mut new = d.replace(&r, &vec![[0.1; 2]; r.len()], 0.0);
        new.lines[1].text = "新".into();
        let e = d.add_take(&r, &r, &new, &Take::default(), true);
        assert_eq!((marks(&e), e.lines[1].text.as_str(), e.render()[samples(5.0)][0]), (vec![(2.5, 6.0, 1, 2)], "新", 0.1));
        let f = e.choose(0, 0);
        assert_eq!((f.lines[1].text.as_str(), f.len()), ("二", d.len()));
        // 離れた所を直すと別の範囲になる
        let g = fixed(&e, 6.0..9.0, 0.2, true);
        assert_eq!(marks(&g), [(2.5, 6.0, 1, 2), (6.0, 9.0, 1, 2)]);
        // 何度切り替えても、元の音は境目までぴったり戻り、バリアントも同じ音になる
        assert!(g.choose(0, 0).choose(0, 1).choose(1, 0).choose(1, 1).choose(0, 0).choose(1, 0).render() == p);
        assert!(g.choose(1, 0).choose(0, 0).choose(1, 1).choose(0, 1).render() == g.render());
        // 選ばずに足すだけなら音は変わらない
        let h = fixed(&g, 2.5..6.0, 0.3, false);
        assert!(h.render() == g.render() && marks(&h)[0] == (2.5, 6.0, 1, 3) && h.spots[0].takes[2].fresh);
        // 消す
        let k = h.drop_take(0, 1);
        assert_eq!((marks(&k)[0], k.drop_take(0, 1).spots.len()), ((2.5, 6.0, 0, 2), 1));
    }

    #[test]
    fn 隣の直した所に重ねて選んでも選んだ範囲は全部変わる() {
        let e = fixed(&doc(), 2.5..6.0, 0.1, true);
        let was = e.render();
        let add = |core: std::ops::Range<f32>, pick| {
            let r = samples(core.start - 0.5)..samples(core.end + 0.5);
            let new = e.replace(&r, &vec![[0.2; 2]; r.len()], 0.0);
            e.add_take(&r, &(samples(core.start)..samples(core.end)), &new, &Take::default(), pick)
        };
        // 選んだ範囲が隣に入り込んでいれば、隣を縮める
        let f = add(5.5..8.5, true);
        assert_eq!(marks(&f), [(2.5, 5.0, 1, 2), (5.0, 9.0, 1, 2)]);
        let out = f.render();
        assert!([5.1, 5.6, 5.9, 8.4].iter().all(|t| out[samples(*t)][0] == 0.2) && out[samples(4.9)][0] == 0.1);
        assert!(f.choose(1, 0).render() == was && add(5.5..8.5, false).render() == was);
        assert!(f.choose(0, 0).render()[samples(5.6)][0] == 0.2);
        // 前から重なるときも同じ
        let g = add(1.0..3.0, true);
        assert_eq!(marks(&g), [(0.5, 3.5, 1, 2), (3.5, 6.0, 1, 2)]);
        // なじませる分だけの重なりなら、隣はそのまま
        assert_eq!(marks(&add(6.2..8.5, true)), [(2.5, 6.0, 1, 2), (6.0, 9.0, 1, 2)]);
    }

    #[test]
    fn 範囲の違うバリアントは別々のバーになる() {
        let d = Doc { sections: vec![], ..doc() };
        let add = |d: &Doc, core: std::ops::Range<f32>, v: f32| {
            let r = samples(core.start - 0.5)..samples(core.end + 0.5);
            d.add_take(&r, &(samples(core.start)..samples(core.end)), &d.replace(&r, &vec![[v; 2]; r.len()], 0.0), &Take::default(), true)
        };
        let bars = |d: &Doc| d.spots.iter().flat_map(Spot::bars).map(|b| ((b.start * 100.0).round() / 100.0, (b.end * 100.0).round() / 100.0, b.takes)).collect::<Vec<_>>();
        // 同じ範囲をもう一度直しても広がらず、違う範囲は分かれる
        let e = add(&add(&add(&d, 3.0..6.0, 0.1), 3.0..6.0, 0.2), 4.0..8.0, 0.3);
        let want = vec![(3.0, 6.0, vec![1, 2]), (4.0, 8.0, vec![3])];
        assert_eq!((bars(&e), e.spots.len(), e.spots[0].now), (want.clone(), 1, 3));
        assert_eq!(bars(&e.choose(0, 1).choose(0, 0)), want);
        assert_eq!(bars(&e.drop_take(0, 2).drop_take(0, 1)), [(4.0, 8.0, vec![1])]);
        // 範囲を記録していなかった頃のものは、音の違いから求める
        let mut old = add(&e, 4.5..5.5, 0.4);
        old.spots[0].takes.iter_mut().for_each(|t| t.area = None);
        old.measure();
        assert_eq!(bars(&old), [(2.5, 6.5, vec![1, 2]), (3.5, 8.5, vec![3]), (4.0, 6.0, vec![4])]);
    }

    #[test]
    fn 良し悪しの印は編集しても残る() {
        let mut h = History::new(fixed(&doc(), 2.5..6.0, 0.1, true));
        let id = h.now.spots[0].takes[1].id.clone();
        h.push(h.now.choose(0, 0));
        h.mark(&id, Some(true));
        let good = |d: &Doc| d.spots[0].takes.iter().map(|t| t.good).collect::<Vec<_>>();
        assert_eq!(good(&h.now), [None, Some(true)]);
        h.now.spots[0].takes[0].fresh = true;
        h.now.spots[0].takes[0].rate(Some(false));
        assert!(!h.now.spots[0].takes[0].fresh);
        assert!(h.undo());
        assert_eq!(good(&h.now), [None, Some(true)]);
        // 入れた後に音を直しても、別の直しとまとまっても残る
        assert_eq!(good(&h.now.silence(&(samples(3.0)..samples(4.0))).settled()), [None, Some(true)]);
        assert_eq!(good(&fixed(&h.now, 4.0..9.0, 0.2, true)), [None, Some(true), None]);
    }

    #[test]
    fn 重なる所を直しても今までのバリアントが残る() {
        let d = Doc { sections: vec![], ..doc() };
        let e = fixed(&d, 2.5..6.0, 0.1, true);
        let f = fixed(&e, 4.0..9.0, 0.2, true);
        assert_eq!(marks(&f), [(2.5, 9.0, 2, 3)]);
        assert!(f.choose(0, 0).render() == d.render());
        let same = |a: &Doc, b: &Doc| a.render().iter().zip(b.render().iter()).enumerate().all(|(i, (x, y))| (x[0] - y[0]).abs() < 1e-5 || [2.5, 9.0].iter().any(|t| samples(*t).abs_diff(i) <= BLEND));
        assert!(same(&f.choose(0, 1), &e));
        // 離れた 2 か所にまたがると、どちらのバリアントも入る
        let g = fixed(&fixed(&d, 0.0..2.0, 0.1, true), 7.0..9.0, 0.2, false);
        let h = fixed(&g, 0.5..8.5, 0.3, false);
        assert_eq!(marks(&h), [(0.0, 9.0, 1, 4)]);
        assert!(h.render() == g.render() && same(&h.choose(0, 2), &g.choose(1, 1)));
        // 長さの違うものが混ざっていてもよい
        let x = e.delete(&(samples(3.0)..samples(4.0)));
        let y = fixed(&x, 2.0..4.5, 0.4, true);
        assert_eq!((y.seconds(), y.choose(0, 0).seconds(), y.choose(0, 1).seconds()), (9.0, 10.0, 9.0));
    }

    #[test]
    fn 区間を丸ごと直すと区間ごとに切り替えられる() {
        let d = doc();
        let e = fixed(&d, 0.0..10.0, 0.1, true);
        assert_eq!(marks(&e), [(0.0, 4.0, 1, 2), (4.0, 10.0, 1, 2)]);
        // 入れた後の編集は、別のものに替えて戻しても残る。長さが変わっていてもよい
        let h = e.silence(&(samples(1.0)..samples(2.0))).delete(&(samples(2.0)..samples(3.0)));
        let k = h.choose(0, 0);
        assert_eq!((h.seconds(), k.seconds(), k.sections[1].start, k.lines[1].start), (9.0, 10.0, 4.0, 5.0));
        let k = k.choose(0, 1);
        assert_eq!((k.seconds(), k.render()[samples(1.5)][0]), (9.0, 0.0));
        // 1 つの区間と、その少し外までなら分けない
        assert_eq!(marks(&fixed(&d, 3.5..10.0, 0.1, true)), [(3.5, 10.0, 1, 2)]);
    }

    #[test]
    fn 前の版の記録を直した所ごとに分ける() {
        let d = Doc { sections: vec![], ..doc() };
        let paint = |d: &Doc, r: std::ops::Range<f32>, v: f32| {
            let r = samples(r.start)..samples(r.end);
            d.replace(&r, &vec![[v; 2]; r.len()], 0.0)
        };
        // 1 か所目を直し、それを引き継いだまま 2 か所目を 2 通りに直した記録
        let one = paint(&d, 1.0..2.0, 0.6);
        let (two, three) = (paint(&one, 7.0..8.0, 0.7), paint(&one, 6.0..8.0, 0.8));
        let all = samples(0.5)..samples(9.5);
        let old = |v: &[&Doc], now: usize| {
            let mut e = v[now].clone();
            let takes = v.iter().enumerate().map(|(i, x)| x.take(&all, Take { fresh: i > now, ..Default::default() })).collect();
            e.spots = vec![Spot { start: 0.5, end: 9.5, now, takes, exact: false }];
            e
        };
        let mut e = old(&[&d, &one, &two, &three], 1);
        e.split_spots();
        e.tighten();
        assert_eq!(e.spots.iter().map(|s| (s.now, s.takes.len())).collect::<Vec<_>>(), [(1, 2), (0, 3)]);
        let near = |a: f32, b: f32| (a - b).abs() < 0.03;
        assert!(near(e.spots[0].start, 1.0) && near(e.spots[0].end, 2.0) && near(e.spots[1].start, 6.0) && near(e.spots[1].end, 8.0), "{:?}", marks(&e));
        assert!(!e.spots[0].takes[1].fresh && e.spots[1].takes[1].fresh);
        assert_eq!((e.spots[0].takes[0].lines.len(), e.spots[1].takes[0].lines.len()), (1, 0));
        let like = |a: &Doc, b: &Doc| a.len() == b.len() && a.render().iter().zip(b.render().iter()).all(|(a, b)| !differ(a, b));
        assert!(like(&e, &one) && like(&e.choose(1, 1), &two) && like(&e.choose(1, 2), &three));
        assert!(like(&e.choose(0, 0), &d) && like(&e.choose(1, 2).choose(0, 0), &paint(&d, 6.0..8.0, 0.8)));
        // 元に戻してから別の所を直したものも分ける
        let mut e = old(&[&d, &one, &paint(&d, 7.0..8.0, 0.7)], 0);
        e.split_spots();
        assert_eq!(e.spots.iter().map(|s| s.takes.len()).collect::<Vec<_>>(), [2, 2]);
        // 1 度に離れた音を足しただけなら分けない
        let mut e = old(&[&d, &two, &paint(&paint(&d, 1.0..2.0, 0.3), 7.0..8.0, 0.4)], 0);
        e.split_spots();
        assert_eq!(e.spots.len(), 1);
    }

    #[test]
    fn 範囲を音の違う所まで狭める() {
        let d = doc();
        let r = samples(5.0)..samples(6.0);
        let new = d.replace(&r, &vec![[2.0; 2]; r.len()], 0.0);
        let wide = samples(4.0)..samples(10.0);
        let mut e = d.add_take(&wide, &wide, &new, &Take::default(), true);
        let was = e.render();
        e.tighten();
        let s = &e.spots[0];
        assert!((s.start - 4.99).abs() < 1e-3 && (s.end - 6.01).abs() < 1e-3 && s.takes[0].lines[0].text == "二", "{} {}", s.start, s.end);
        assert!((s.takes[0].lines[0].start - 0.01).abs() < 1e-3);
        let near = |a: Pcm, b: &Pcm| a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| (a[0] - b[0]).abs() < 1e-6);
        assert!(near(e.render(), &was) && near(e.choose(0, 0).render(), &d.render()) && near(e.choose(0, 0).choose(0, 1).render(), &was));
        // 狭めた後で同じ所をもう一度直しても、1 つの範囲にまとまり、前のものも残る
        let again = d.replace(&r, &vec![[0.3; 2]; r.len()], 0.0);
        let mut f = e.add_take(&(samples(4.5)..samples(6.5)), &r, &again, &Take::default(), true);
        f.tighten();
        assert_eq!((f.spots.len(), f.spots[0].takes.len(), f.spots[0].now), (1, 3, 2));
        assert!((f.spots[0].start - 4.99).abs() < 0.02 && (f.spots[0].end - 6.01).abs() < 0.02, "{:?}", marks(&f));
        assert!(near(f.render(), &again.render()) && near(f.choose(0, 1).render(), &was) && near(f.choose(0, 0).render(), &d.render()));
    }

    #[test]
    fn 履歴は行き来できる() {
        let mut h = History::new(doc());
        let d = h.now.delete(&(0..samples(1.0)));
        h.push(d);
        assert!(h.undo() && h.now.len() == samples(10.0) && h.redo() && h.now.len() == samples(9.0) && !h.redo());
    }
}
