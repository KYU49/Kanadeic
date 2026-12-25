//! 画面の言葉。日本語をそのまま鍵にし、英語・中国語・韓国語は assets/lang/words.txt の対訳から引く。

use gpui::SharedString;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

static NOW: AtomicUsize = AtomicUsize::new(0);

pub const LANGS: [(&str, &str); 4] = [("ja", "日本語"), ("en", "English"), ("zh", "简体中文"), ("ko", "한국어")];

pub fn set(code: &str) {
    NOW.store(LANGS.iter().position(|l| l.0 == code).unwrap_or(0), Ordering::Relaxed);
}

/// 対訳を引く。無ければ日本語のまま出す。
pub fn tr(text: &str) -> SharedString {
    static D: OnceLock<HashMap<&'static str, [&'static str; 3]>> = OnceLock::new();
    let n = NOW.load(Ordering::Relaxed);
    if n == 0 {
        return text.to_string().into();
    }
    // 1 行に「日本語・英語・中国語・韓国語」をタブで並べ、改行は \\n で書く
    let d = D.get_or_init(|| {
        include_str!("../assets/lang/words.txt")
            .lines()
            .filter_map(|l| {
                let mut p = l.split('\t');
                Some((p.next()?, [p.next()?, p.next()?, p.next()?]))
            })
            .collect()
    });
    let key = text.replace('\n', "\\n");
    d.get(key.as_str()).map_or_else(|| text.to_string().into(), |w| w[n - 1].replace("\\n", "\n").into())
}

/// 「{}」に値を入れる。
pub fn trf(text: &str, args: &[&str]) -> SharedString {
    let mut s = tr(text).to_string();
    for a in args {
        s = s.replacen("{}", a, 1);
    }
    s.into()
}

#[cfg(test)]
mod tests {
    #[test]
    fn 対訳は四か国語そろっている() {
        let mut seen = std::collections::HashSet::new();
        for l in include_str!("../assets/lang/words.txt").lines() {
            let p: Vec<&str> = l.split('\t').collect();
            assert!(p.len() == super::LANGS.len() && p.iter().all(|w| !w.trim().is_empty()), "欠けている: {l}");
            assert!(p.iter().all(|w| w.matches("{}").count() == p[0].matches("{}").count()), "値の数が違う: {l}");
            assert!(seen.insert(p[0]), "重なっている: {}", p[0]);
        }
    }
}
