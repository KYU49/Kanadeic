//! 注目度の行列から歌詞の時刻と区間を求める。公式の dit_alignment / dit_score と同じ計算。

use crate::edit::{Line, Section};
use crate::engine::Attention;

/// 歌詞の行ごとの時刻と、[Verse] などの印から作った区間。
pub fn timestamps(a: &Attention, lyrics: &str, duration: f32) -> (Vec<Line>, Vec<Section>) {
    if a.tokens == 0 || a.frames == 0 {
        return (vec![], vec![]);
    }
    let path = dtw(&consensus(a), a.tokens, a.frames);
    let mut span = vec![None::<(usize, usize)>; a.tokens];
    for (t, f) in path {
        let s = span[t].get_or_insert((f, f));
        s.0 = s.0.min(f);
        s.1 = s.1.max(f);
    }
    // トークンの区切りと行の区切りをバイト位置で突き合わせる
    let spf = duration / a.frames as f32;
    let mut lines = vec![];
    let mut tags: Vec<(String, f32)> = vec![];
    let mut starts = Vec::with_capacity(a.tokens);
    let mut at = 0;
    for b in &a.bytes {
        starts.push(at);
        at += b;
    }
    let mut pos = 0;
    for raw in lyrics.split_inclusive('\n') {
        let text = raw.trim();
        let (from, to) = (pos, pos + raw.trim_end().len());
        pos += raw.len();
        if text.is_empty() {
            continue;
        }
        let toks: Vec<(usize, usize)> =
            (0..a.tokens).filter(|i| starts[*i] < to && starts[*i] + a.bytes[*i] > from).filter_map(|i| span[i]).collect();
        let (Some(s), Some(e)) = (toks.iter().map(|t| t.0).min(), toks.iter().map(|t| t.1).max()) else { continue };
        let (s, e) = (s as f32 * spf, (e + 1) as f32 * spf);
        match text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            Some(tag) => tags.push((tag.trim().to_string(), s)),
            None => lines.push(Line { text: text.into(), start: s, end: e.min(duration) }),
        }
    }
    let mut sections: Vec<Section> = vec![];
    for (i, (name, start)) in tags.iter().enumerate() {
        let start = if i == 0 { 0.0 } else { *start };
        let end = tags.get(i + 1).map_or(duration, |t| t.1);
        if end - start > 0.05 {
            sections.push(Section { name: name.clone(), start, end });
        }
    }
    // 最初の歌い出しまでが長ければ、前奏として分ける
    if let (Some(first), Some(s)) = (lines.first().map(|l| l.start), sections.first_mut())
        && first > 4.0
        && s.end > first
        && !s.name.to_lowercase().contains("intro")
        && kind(&s.name) != "inst"
    {
        s.start = (first - 0.3).max(0.0);
        let end = s.start;
        sections.insert(0, Section { name: "Intro".into(), start: 0.0, end });
    }
    (lines, sections)
}

/// 区間の種類(色分け用)。
pub fn kind(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| n.contains(x));
    if has(&["intro", "イントロ", "前奏"]) {
        "intro"
    } else if has(&["pre-chorus", "prechorus", "pre chorus", "build", "bメロ"]) {
        "pre"
    } else if has(&["chorus", "hook", "drop", "サビ"]) {
        "chorus"
    } else if has(&["verse", "rap", "aメロ"]) {
        "verse"
    } else if has(&["bridge", "cメロ"]) {
        "bridge"
    } else if has(&["outro", "ending", "fade", "後奏"]) {
        "outro"
    } else if has(&["solo", "inst", "break", "interlude", "間奏"]) {
        "inst"
    } else {
        "other"
    }
}

fn median(v: &mut [f32]) -> f32 {
    let n = v.len();
    if n == 0 {
        return 0.0;
    }
    let (_, m, _) = v.select_nth_unstable_by((n - 1) / 2, f32::total_cmp);
    let lo = *m;
    if n % 2 == 1 {
        return lo;
    }
    let (_, m, _) = v.select_nth_unstable_by(n / 2, f32::total_cmp);
    (lo + *m) / 2.0
}

/// 行・列の両方向で際立つ所だけを残す。
fn consensus(a: &Attention) -> Vec<f32> {
    let (n, m) = (a.tokens, a.frames);
    let mut all = Vec::with_capacity(a.data.len());
    for h in a.data.chunks_exact(n * m) {
        let mut p = vec![0f32; n * m];
        for (r, o) in h.chunks_exact(m).zip(p.chunks_exact_mut(m)) {
            let s: f32 = r.iter().map(|v| v.exp()).sum();
            o.iter_mut().zip(r).for_each(|(o, v)| *o = v.exp() / s);
        }
        let mut sum = vec![0f32; m];
        for r in h.chunks_exact(m) {
            sum.iter_mut().zip(r).for_each(|(s, v)| *s += v.exp());
        }
        for (r, o) in h.chunks_exact(m).zip(p.chunks_exact_mut(m)) {
            o.iter_mut().zip(r).zip(&sum).for_each(|((o, v), s)| *o *= v.exp() / s);
        }
        let mut tmp = vec![];
        for r in p.chunks_exact_mut(m) {
            tmp.clear();
            tmp.extend_from_slice(r);
            let med = 2.0 * median(&mut tmp);
            r.iter_mut().for_each(|v| *v = (*v - med).max(0.0));
        }
        for f in 0..m {
            tmp.clear();
            tmp.extend((0..n).map(|t| p[t * m + f]));
            let med = 2.0 * median(&mut tmp);
            (0..n).for_each(|t| p[t * m + f] = (p[t * m + f] - med).max(0.0));
        }
        all.extend(p.into_iter().map(|v| v * v));
    }
    let k = all.len() as f64;
    let mean = all.iter().map(|v| *v as f64).sum::<f64>() / k;
    let std = (all.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / k).sqrt();
    let mut out = vec![0f32; n * m];
    for h in all.chunks_exact(n * m) {
        out.iter_mut().zip(h).for_each(|(o, v)| *o += ((*v as f64 - mean) / (std + 1e-9)) as f32 / a.heads as f32);
    }
    out
}

/// 値の合計が最大になる、戻らない道筋 (トークン, フレーム)。
fn dtw(w: &[f32], n: usize, m: usize) -> Vec<(usize, usize)> {
    let mut trace = vec![2u8; n * m];
    let mut prev = vec![f32::INFINITY; n + 1];
    prev[0] = 0.0;
    let mut cur = vec![f32::INFINITY; n + 1];
    for j in 0..m {
        cur[0] = f32::INFINITY;
        for i in 0..n {
            let (c0, c1, c2) = (prev[i], cur[i], prev[i + 1]);
            let (c, t) = if c0 < c1 && c0 < c2 { (c0, 0) } else if c1 < c0 && c1 < c2 { (c1, 1) } else { (c2, 2) };
            cur[i + 1] = c - w[i * m + j];
            trace[i * m + j] = t;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    let (mut i, mut j) = (n - 1, m - 1);
    let mut path = vec![(i, j)];
    while i > 0 || j > 0 {
        match if i == 0 { 2 } else if j == 0 { 1 } else { trace[i * m + j] } {
            0 => {
                i -= 1;
                j -= 1;
            }
            1 => i -= 1,
            _ => j -= 1,
        }
        path.push((i, j));
    }
    path.reverse();
    path
}

/// 歌詞がどれだけ順番どおり・はっきり歌われているか(0〜1)。
pub fn lyric_score(a: &Attention, lyrics: &str) -> f32 {
    let (n, m) = (a.tokens, a.frames);
    if n == 0 || m == 0 || a.heads == 0 {
        return 0.0;
    }
    let mut e = vec![0f32; n * m];
    for h in a.data.chunks_exact(n * m) {
        e.iter_mut().zip(h).for_each(|(o, v)| *o += v / a.heads as f32);
    }
    let (lo, hi) = e.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    e.iter_mut().for_each(|v| *v = if hi - lo > 1e-9 { (*v - lo) / (hi - lo) } else { 0.0 });
    let calc: Vec<f32> = e.iter().map(|v| v * v).collect();
    // [ ] の中は歌われないので数えない
    let bytes = lyrics.as_bytes();
    let (mut at, mut inside) = (0, false);
    let sung: Vec<bool> = a
        .bytes
        .iter()
        .map(|b| {
            let s = &bytes[at.min(bytes.len())..(at + b).min(bytes.len())];
            at += b;
            inside |= s.contains(&b'[');
            let r = !inside;
            if s.contains(&b']') {
                inside = false;
                return false;
            }
            r
        })
        .collect();
    let row = |t: usize| &e[t * m..(t + 1) * m];
    let total = sung.iter().filter(|s| **s).count();
    let cover = if total == 0 {
        1.0
    } else {
        (0..n).filter(|t| sung[*t] && row(*t).iter().any(|v| *v > 0.1)).count() as f64 / total as f64
    };
    let cent: Vec<f64> = (0..n)
        .filter(|t| sung[*t])
        .filter_map(|t| {
            let (mut w, mut s) = (0f64, 0f64);
            for (f, v) in row(t).iter().enumerate().filter(|(_, v)| **v > 0.01) {
                w += *v as f64;
                s += *v as f64 * f as f64;
            }
            (w > 1e-9).then(|| s / w)
        })
        .collect();
    let mono = if cent.len() > 1 {
        cent.windows(2).filter(|w| w[1] >= w[0] - 9.0).count() as f64 / (cent.len() - 1) as f64
    } else {
        1.0
    };
    let path = dtw(&calc, n, m);
    let conf = path.iter().map(|(t, f)| e[t * m + f] as f64).sum::<f64>() / path.len() as f64;
    (cover * cover * mono * mono * conf).clamp(0.0, 1.0) as f32
}

/// 時刻付き歌詞(LRC)。
pub fn to_lrc(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|l| {
            let c = (l.start * 100.0).round() as u32;
            format!("[{:02}:{:02}.{:02}]{}\n", c / 6000, c / 100 % 60, c % 100, l.text)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 対角の注目度から行の時刻が出る() {
        // 1 文字 1 トークン。"[V]\nab\ncd" を 90 フレームに均等に置く
        let lyrics = "[V]\nab\ncd";
        let (n, m) = (lyrics.len(), 90);
        let mut data = vec![0.0; n * m];
        for t in 0..n {
            for f in t * 10..(t + 1) * 10 {
                data[t * m + f] = 1.0;
            }
        }
        let a = Attention { heads: 1, tokens: n, frames: m, fps: 10.0, bytes: vec![1; n], data };
        let (l, s) = timestamps(&a, lyrics, 9.0);
        assert_eq!(l.len(), 2);
        assert!((l[0].start - 4.0).abs() < 0.11 && (l[0].end - 6.0).abs() < 0.11, "{l:?}");
        assert!((l[1].start - 7.0).abs() < 0.11 && (l[1].end - 9.0).abs() < 0.11, "{l:?}");
        assert_eq!((s[0].start, s[0].end), (0.0, 9.0));
        assert!(lyric_score(&a, lyrics) > 0.9);
        assert_eq!(to_lrc(&[Line { text: "あ".into(), start: 61.234, end: 62.0 }]), "[01:01.23]あ\n");
    }

    #[test]
    fn 区間の種類を見分ける() {
        assert_eq!([kind("Pre-Chorus"), kind("Final Chorus"), kind("Guitar Solo"), kind("Verse 2 - rap")], ["pre", "chorus", "inst", "verse"]);
    }
}
