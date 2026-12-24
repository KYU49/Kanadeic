//! 注目度の行列から歌詞の時刻と区間を求める。点数は公式の dit_score と同じ計算。

use crate::edit::{Line, Section};
use crate::engine::Attention;

/// 歌詞の行ごとの時刻と、[Verse] などの印から作った区間。
///
/// 公式の計算(全トークンを必ずどこかに割り当てる道筋探し)は、前奏があると最初の数行の時刻がつぶれる。
/// 歌っていない間、注目が特定のトークンに集まる(捨て場になる)ためなので、それを除いたうえで、
/// 「どの行も歌っていない時間」を認めて行ごとに割り当てる。
pub fn timestamps(a: &Attention, lyrics: &str, duration: f32) -> (Vec<Line>, Vec<Section>) {
    if a.tokens == 0 || a.frames == 0 || a.heads == 0 {
        return (vec![], vec![]);
    }
    let (n, m) = (a.tokens, a.frames);
    let mut p = vec![0f32; n * m];
    for h in a.data.chunks_exact(n * m) {
        p.iter_mut().zip(h).for_each(|(o, v)| *o += v / a.heads as f32);
    }
    let limit = (6.0 / n as f32).max(0.1);
    let sink: Vec<bool> = p.chunks_exact(m).map(|r| r.iter().sum::<f32>() / m as f32 > limit).collect();
    // トークンの区切りと行の区切りをバイト位置で突き合わせる
    let mut starts = Vec::with_capacity(n);
    let mut at = 0;
    for b in &a.bytes {
        starts.push(at);
        at += b;
    }
    // まとまりごとの (見出し, 行の番号の範囲)
    let mut blocks: Vec<(String, std::ops::Range<usize>)> = vec![];
    let mut texts: Vec<&str> = vec![];
    let mut rows: Vec<Vec<f32>> = vec![];
    let mut pos = 0;
    for raw in lyrics.split_inclusive('\n') {
        let text = raw.trim();
        let (from, to) = (pos, pos + raw.trim_end().len());
        pos += raw.len();
        if text.is_empty() {
            continue;
        }
        if let Some(tag) = text.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            blocks.push((tag.trim().to_string(), texts.len()..texts.len()));
            continue;
        }
        let mut row = vec![0f32; m];
        for t in (0..n).filter(|i| !sink[*i] && starts[*i] < to && starts[*i] + a.bytes[*i] > from) {
            row.iter_mut().zip(&p[t * m..]).for_each(|(o, v)| *o += v);
        }
        texts.push(text);
        rows.push(row);
        if let Some(b) = blocks.last_mut() {
            b.1.end = texts.len();
        }
    }
    let spf = duration / m as f32;
    let spans = assign(&rows, m);
    let mut lines = vec![];
    let mut last = 0.0;
    for (text, span) in texts.iter().zip(&spans) {
        // 歌われていない行は、長さ 0 にして前の行の終わりに置く
        let (start, end) = span.map_or((last, last), |(s, e)| (s as f32 * spf, (e as f32 * spf).min(duration)));
        last = end;
        lines.push(Line { text: text.to_string(), start, end });
    }
    let sections = sections(&blocks, &lines, duration);
    (lines, sections)
}

/// 各フレームを、どれかの行か「歌っていない」に順番どおり割り当てる。行ごとの (始まり, 終わり) を返す。
fn assign(rows: &[Vec<f32>], frames: usize) -> Vec<Option<(usize, usize)>> {
    /// 歌っているとみなす注目度の下限
    const FLOOR: f32 = 0.08;
    let states = rows.len() * 2 + 1; // 偶数は歌っていない間、奇数は行
    let mut best = vec![0f32; states];
    let mut from = vec![0u32; states * frames];
    for f in 0..frames {
        let mut top = 0;
        let mut next = vec![0f32; states];
        for s in 0..states {
            // 同じ点なら、今の状態にとどまる
            if best[s] >= best[top] {
                top = s;
            }
            from[f * states + s] = top as u32;
            next[s] = best[top];
            if s % 2 == 1 {
                let (r, a, b) = (&rows[s / 2], f.saturating_sub(2), (f + 3).min(frames));
                next[s] += r[a..b].iter().sum::<f32>() / (b - a) as f32 - FLOOR;
            }
        }
        best = next;
    }
    let mut s = (0..states).max_by(|a, b| best[*a].total_cmp(&best[*b])).unwrap_or(0);
    let mut out = vec![None::<(usize, usize)>; rows.len()];
    for f in (0..frames).rev() {
        if s % 2 == 1 {
            let e = out[s / 2].get_or_insert((f, f + 1));
            e.0 = f;
        }
        s = from[f * states + s] as usize;
    }
    out
}

/// 見出しのまとまりを、歌われた時刻をもとに区間へ直す。
fn sections(blocks: &[(String, std::ops::Range<usize>)], lines: &[Line], duration: f32) -> Vec<Section> {
    // 歌が 1 つも見つからなければ、見出しの場所も分からない
    if !lines.iter().any(Line::sung) {
        return vec![];
    }
    let mut out: Vec<Section> = vec![];
    let mut sung_end = 0f32;
    for (name, r) in blocks {
        let sung: Vec<&Line> = lines[r.clone()].iter().filter(|l| l.sung()).collect();
        let start = match (sung.first(), r.is_empty()) {
            (Some(l), _) => (l.start - 0.3).max(sung_end),
            // 間奏など、歌詞の無い区間は前の歌の終わりから
            (None, true) => sung_end,
            (None, false) => continue,
        };
        sung_end = sung.last().map_or(sung_end, |l| l.end);
        out.push(Section { name: name.clone(), start, end: duration });
    }
    // 前奏と後奏がはっきり長ければ、区間として分ける
    if let Some(s) = out.first_mut() {
        if s.start > 3.0 && !["intro", "inst"].contains(&kind(&s.name)) {
            let end = s.start;
            out.insert(0, Section { name: "Intro".into(), start: 0.0, end });
        } else {
            s.start = 0.0;
        }
    }
    if sung_end > 0.0 && duration - sung_end > 5.0 && out.last().is_some_and(|s| !["outro", "inst"].contains(&kind(&s.name))) {
        out.push(Section { name: "Outro".into(), start: sung_end, end: duration });
    }
    for i in 1..out.len() {
        out[i - 1].end = out[i].start;
    }
    out.retain(|s| s.end - s.start > 0.5);
    out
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
        .filter(|l| l.sung())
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
        assert!((l[0].start - 4.0).abs() < 0.31 && (l[0].end - 6.0).abs() < 0.31, "{l:?}");
        assert!((l[1].start - 7.0).abs() < 0.31 && (l[1].end - 9.0).abs() < 0.31, "{l:?}");
        assert_eq!((s[0].start, s[1].start, s[1].end), (0.0, s[0].end, 9.0));
        assert!(lyric_score(&a, lyrics) > 0.9);
        assert_eq!(to_lrc(&[Line { text: "あ".into(), start: 61.234, end: 62.0 }]), "[01:01.23]あ\n");
    }

    #[test]
    fn 前奏と歌われない行があっても時刻がずれない() {
        // 1 文字 1 トークン。「c」は、歌っていない間の注目の捨て場になっている
        let lyrics = "[V]\nab\ncd\nef\n[C]\ngh";
        let (n, m) = (lyrics.len(), 400);
        let mut data = vec![0.0; n * m];
        let mut put = |c: char, r: std::ops::Range<usize>, v: f32| {
            let t = lyrics.find(c).unwrap();
            r.for_each(|f| data[t * m + f] = v);
        };
        put('c', 0..400, 0.8);
        put('b', 100..150, 0.4);
        put('d', 160..200, 0.4);
        put('g', 220..250, 0.4);
        let a = Attention { heads: 1, tokens: n, frames: m, fps: 10.0, bytes: vec![1; n], data };
        let (l, s) = timestamps(&a, lyrics, 40.0);
        let at: Vec<(i32, i32)> = l.iter().map(|l| (l.start.round() as i32, l.end.round() as i32)).collect();
        assert_eq!(at, [(10, 15), (16, 20), (20, 20), (22, 25)]);
        assert_eq!(l.iter().map(Line::sung).collect::<Vec<_>>(), [true, true, false, true]);
        assert_eq!(s.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Intro", "V", "C", "Outro"]);
        assert!((s[3].start - 25.0).abs() < 0.3 && s[3].end == 40.0);
    }

    #[test]
    fn 区間の種類を見分ける() {
        assert_eq!([kind("Pre-Chorus"), kind("Final Chorus"), kind("Guitar Solo"), kind("Verse 2 - rap")], ["pre", "chorus", "inst", "verse"]);
    }
}
