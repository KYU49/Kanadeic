//! 文章の下ごしらえ。日本語などで書かれた説明を英語に直し、歌詞も書く。
//!
//! ACE-Step の LM は英語以外の説明をほとんど読み取れず、頼みと違う曲になりやすい。
//! そこで、公式の Qwen3 を同じエンジンで動かして間に立てる。

use crate::engine::Engine;
use crate::form::{LANGUAGES, guess_language};
use crate::request::Request;
use anyhow::{Result, bail};
use std::sync::atomic::AtomicBool;

const TO_PROMPT: &str = r#"You turn a user's song idea into an English prompt for a music generation model.
Write 2 or 3 plain English sentences: genre first, then mood, main instruments, rhythm and tempo feel, vocals if mentioned, and how the arrangement develops.
Keep every genre, instrument and mood the user names; never replace them with something else. Fill in only details that are typical for that genre.
Translate everything into English, even when the idea is only a list of words. Use the usual English or romanized names: 三味線 = shamisen, 和太鼓 = taiko drums, 尺八 = shakuhachi, 琴 = koto, 電波ソング = denpa song, アニソン = anime song, 歌謡曲 = kayokyoku, 演歌 = enka, バラード = ballad.
Do not name artists. Do not mention lyrics or BPM numbers in the prompt.
Then on a new line write "BPM: " and one number: the tempo the user gave, or a typical one for this genre.

Example idea: 和太鼓と三味線の速い和風ロック、男性ボーカル
Example answer:
Japanese traditional rock fusion with an energetic, heroic mood. Thundering taiko drums and rapid shamisen riffs ride over distorted electric guitars, bass and a driving rock beat. A powerful male vocal leads, and the arrangement builds to a full-band climax.
BPM: 150

Example idea: 夜カフェ, lo-fi, ピアノ
Example answer:
Lo-fi hip hop with a calm, late-night cafe mood. Mellow piano chords sit on a dusty, laid-back drum loop with soft bass and gentle vinyl crackle. The arrangement stays relaxed and spacious throughout.
BPM: 78"#;

const TO_WORDS: &str = "Translate the user's list into short English keywords separated by commas. Output only the keywords.";

/// 英語に直す必要がある文か(ラテン文字以外が混じっているか)。
pub fn needs(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic() && c as u32 >= 0x370)
}

/// 曲の説明を英語の指示文にする。テンポの見当(分からなければ 0)も返す。
pub fn to_prompt(engine: &Engine, model: &str, text: &str, cancel: &AtomicBool) -> Result<(String, i32)> {
    engine.set_stage("説明を英語に直し中");
    for seed in 0..3 {
        let out = engine.chat(model, TO_PROMPT, text, if seed == 0 { 0.0 } else { 0.5 }, seed, cancel)?;
        let (p, bpm) = split_bpm(&out);
        if !p.is_empty() && !needs(&p) {
            return Ok((p, bpm));
        }
    }
    bail!("説明を英語に直せませんでした。書き方を変えるか、英語で書いてみてください")
}

fn split_bpm(out: &str) -> (String, i32) {
    let mut bpm = 0;
    let mut text = vec![];
    for l in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
        match l.strip_prefix("BPM:") {
            Some(n) => bpm = n.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap_or(0),
            None => text.push(l),
        }
    }
    (text.join(" "), if (30..=300).contains(&bpm) { bpm } else { 0 })
}

/// 依頼の中の説明を、まとめて英語にする。
pub fn localize(engine: &Engine, model: &str, r: &mut Request, cancel: &AtomicBool) -> Result<()> {
    if needs(&r.caption) {
        let (p, bpm) = to_prompt(engine, model, &r.caption, cancel)?;
        r.caption = p;
        if r.bpm == 0 && r.task_type == "text2music" {
            r.bpm = bpm;
        }
    }
    if needs(&r.source_caption) {
        r.source_caption = to_prompt(engine, model, &r.source_caption, cancel)?.0;
    }
    for t in [&mut r.lm_negative_prompt, &mut r.dit_negative_prompt] {
        if needs(t) {
            *t = engine.chat(model, TO_WORDS, t, 0.0, 0, cancel)?.trim().to_string();
        }
    }
    Ok(())
}

/// 曲に合う歌詞を書く。lang が空なら、説明の言葉に合わせる。
pub fn lyrics(engine: &Engine, model: &str, idea: &str, lang: &str, seconds: f32, seed: i64, cancel: &AtomicBool) -> Result<String> {
    engine.set_stage("歌詞を書き中");
    let lang = if lang.is_empty() { guess_language(idea) } else { lang };
    let name = LANGUAGES.iter().find(|l| l.0 == lang && !lang.is_empty()).map_or("英語", |l| l.1);
    let sec = if seconds > 0.0 { seconds } else { 120.0 };
    let lines = ((sec / 6.0).round() as i32).clamp(4, 44);
    let shape = match sec as i32 {
        ..=45 => "[Verse] [Chorus]",
        46..=80 => "[Verse] [Pre-Chorus] [Chorus]",
        81..=150 => "[Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Chorus] [Outro]",
        _ => "[Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Pre-Chorus] [Chorus] [Bridge] [Chorus] [Outro]",
    };
    let system = format!(
        "あなたはプロの作詞家です。頼まれた曲に合う歌詞を{name}で書きます。\n決まり:\n\
         - 見出しは英語の角かっこで、{shape} の順に使う。\n\
         - 歌詞は全部で {lines} 行くらい。それより長くしない。\n\
         - 1 行は短く、歌いやすくする(日本語なら 7〜16 文字)。情景が浮かぶ言葉を選び、ありきたりな言い回しや同じ行のくり返しを避ける。サビは覚えやすくする。\n\
         - 題名、説明、記号、訳は書かない。歌詞だけを書く。"
    );
    let out = engine.chat(model, &system, &format!("曲の雰囲気: {idea}"), 0.8, seed, cancel)?;
    let t = tidy(&out);
    if t.lines().filter(|l| !l.is_empty() && !l.starts_with('[')).count() < 2 {
        bail!("歌詞をうまく書けませんでした。もう一度試してください");
    }
    Ok(t)
}

/// 書きかけの歌詞に見出しを付け、行を整える。言葉は変えない。
pub fn arrange(engine: &Engine, model: &str, text: &str, cancel: &AtomicBool) -> Result<String> {
    engine.set_stage("歌詞を整え中");
    let system = "歌詞の構成を整えます。言葉は変えず、足さず、減らさず、歌いやすい長さで改行し、まとまりごとに [Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Bridge] [Outro] のうち合う見出しを英語の角かっこで付けてください。歌詞だけを書いてください。";
    let t = tidy(&engine.chat(model, system, text, 0.0, 0, cancel)?);
    // 言葉が減ったり増えたりしていたら、使わない
    let size = |s: &str| s.lines().filter(|l| !l.trim().starts_with('[')).flat_map(str::chars).filter(|c| c.is_alphanumeric()).count() as f32;
    let (a, b) = (size(text), size(&t));
    if a > 0.0 && !(0.85..1.15).contains(&(b / a)) {
        bail!("歌詞が変わってしまうため、整えるのをやめました");
    }
    Ok(t)
}

/// 短い説明を、同じ言葉のままくわしく書き直す。
pub fn enrich(engine: &Engine, model: &str, text: &str, cancel: &AtomicBool) -> Result<String> {
    engine.set_stage("説明をくわしく書き直し中");
    let system = "音楽プロデューサーとして、曲の説明をくわしく書き直します。書かれているジャンル・楽器・気分はすべて残し、そのジャンルらしい楽器の音色、リズム、展開を足して、2〜3 文にまとめてください。もとの文と同じ言語で書き、説明だけを書いてください。人名は出さないでください。";
    Ok(engine.chat(model, system, text, 0.6, crate::request::random_seed(), cancel)?.trim().to_string())
}

fn tidy(s: &str) -> String {
    let mut out: Vec<&str> = vec![];
    for l in s.lines().map(str::trim) {
        let l = l.trim_matches(|c| c == '*' || c == '`').trim();
        if l.is_empty() {
            continue;
        }
        if l.starts_with('[') && !out.is_empty() {
            out.push("");
        }
        out.push(l);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 英語に直す文だけを見分け_テンポを取り出す() {
        assert!(needs("熱いロック") && needs("J-POP, バラード") && needs("발라드"));
        assert!(!needs("Rock ballad, café, 120 BPM — ok"));
        assert_eq!(split_bpm("Techno.\nIt builds.\nBPM: 128"), ("Techno. It builds.".into(), 128));
        assert_eq!(split_bpm("Rock.\nBPM: 9999").1, 0);
        assert_eq!(tidy("[Verse]  \nあ  \n\nい\n[Chorus]\n**う**"), "[Verse]\nあ\nい\n\n[Chorus]\nう");
    }
}
