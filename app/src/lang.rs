//! 画面の言葉。日本語をそのまま鍵にし、英語・中国語は assets/lang の対訳から引く。

use gpui::SharedString;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

static NOW: AtomicUsize = AtomicUsize::new(0);

pub const LANGS: [(&str, &str); 3] = [("ja", "日本語"), ("en", "English"), ("zh", "简体中文")];

pub fn set(code: &str) {
    NOW.store(LANGS.iter().position(|l| l.0 == code).unwrap_or(0), Ordering::Relaxed);
}

/// 対訳を引く。無ければ日本語のまま出す。
pub fn tr(text: &str) -> SharedString {
    static D: OnceLock<[HashMap<&'static str, &'static str>; 2]> = OnceLock::new();
    let n = NOW.load(Ordering::Relaxed);
    if n == 0 {
        return text.to_string().into();
    }
    let d = D.get_or_init(|| [include_str!("../assets/lang/en.txt"), include_str!("../assets/lang/zh.txt")].map(parse));
    d[n - 1].get(text).map_or_else(|| text.to_string().into(), |s| (*s).into())
}

fn parse(file: &'static str) -> HashMap<&'static str, &'static str> {
    file.lines().filter_map(|l| l.split_once('\t')).collect()
}

/// 「{}」に値を入れる。
pub fn trf(text: &str, args: &[&str]) -> SharedString {
    let mut s = tr(text).to_string();
    for a in args {
        s = s.replacen("{}", a, 1);
    }
    s.into()
}
