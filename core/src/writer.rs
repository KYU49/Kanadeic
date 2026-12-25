//! 文章の下ごしらえ。日本語などで書かれた説明を英語に直し、歌詞も書く。
//!
//! ACE-Step の LM は英語以外の説明をほとんど読み取れず、頼みと違う曲になりやすい。
//! そこで、Gemma 4 を間に立てる(動かし方は text.rs)。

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
Any kind of ballad (including J-pop or rock ballads) is about 72. Other typical tempos: techno 130, house 124, trance 138, drum and bass 174, dubstep 140, EDM 128, disco 118, punk 175, metal 150, rock 130, J-pop 125, anime song 150, city pop 108, funk 105, reggae 80, hip hop 90, trap 140, lo-fi 78, R&B 85, jazz 110, bossa nova 125, waltz 100, folk 100, chiptune 150, ambient 65.
Do not call the song slow or fast unless the user says so.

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
        let (p, mut bpm) = split_bpm(&out);
        // 小さなモデルは「J-POP のバラード」を J-POP の速さにしがちなので、頼んだ側に数字が無ければ直す
        if bpm > 95 && ballad(&p) && !text.chars().any(|c| c.is_ascii_digit()) {
            bpm = 72;
        }
        if !p.is_empty() && !needs(&p) {
            return Ok((p, bpm));
        }
    }
    bail!("説明を英語に直せませんでした。書き方を変えるか、英語で書いてみてください")
}

fn ballad(prompt: &str) -> bool {
    let p = prompt.to_lowercase();
    p.contains("ballad") && !p.contains("power ballad")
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
    } else if r.bpm == 0 && r.duration <= 0.0 && r.task_type == "text2music" && !r.caption.trim().is_empty() {
        // 長さを歌詞から決めるには、テンポの見当が要る
        r.bpm = to_prompt(engine, model, &r.caption, cancel)?.1;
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

/// その長さで無理なく歌える行数。前奏と余韻に 15 秒ほど、1 行に 5 秒ほど使うと見ている。
pub fn capacity(seconds: f32) -> usize {
    (((seconds - 15.0) / 5.0).round() as usize).clamp(4, 44)
}

/// 1 行を歌うのにかかる拍の数え方のもとになる、音の数の見当。漢字は 2 音、英単語は母音のまとまりで数える。
fn sounds(line: &str) -> f32 {
    let mut n = 0.0;
    let mut vowel = false;
    for c in line.chars() {
        let v = "aeiouyAEIOUYáéíóúàèìòùâêîôûäëïöüãõ".contains(c);
        n += match c {
            // 小さいかなは前の音とひとつ(「っ」は 1 音)
            'ゃ' | 'ゅ' | 'ょ' | 'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'ャ' | 'ュ' | 'ョ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' => 0.0,
            'ぁ'..='ヿ' | '가'..='힣' => 1.0,
            '一'..='鿿' | '々' => 1.7,
            _ if v && !vowel => 1.0,
            // キリル文字など、母音を見分けない文字
            _ if c.is_alphabetic() && c as u32 >= 0x370 => 0.45,
            _ => 0.0,
        };
        vowel = v;
    }
    n
}

/// 歌詞を全部歌うのに合う長さ(秒)。測ると、1 行に遅い曲で 2 小節、速い曲で 4 小節を使い、5.4 秒より短くはならない。
/// 言葉が多い行はその分のばす。
pub fn span(lyrics: &str, bpm: i32, time: &str) -> f32 {
    let beats = time.split('/').next().and_then(|t| t.trim().parse::<f32>().ok()).filter(|b| (2.0..=12.0).contains(b)).unwrap_or(4.0);
    // 6/8 や 12/8 は 8 分音符で数えるので、1 拍の長さが半分
    let beats = if beats >= 6.0 { beats / 2.0 } else { beats };
    let bar = beats * 60.0 / if bpm > 0 { bpm.clamp(50, 200) as f32 } else { 110.0 };
    // 前奏(8〜17 秒)と終わりの余韻。遅い曲ほど長い
    let mut sec = (8.0 * bar).max(18.0);
    let mut sung = true;
    for l in lyrics.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if l.starts_with('[') {
            // 歌の無い区間(前奏・間奏・ソロ)は 4 小節
            sec += if sung { bar } else { 4.0 * bar };
            sung = false;
        } else {
            sec += (2.0 * bar).clamp(5.4, 7.2).max(sounds(l) / 3.6);
            sung = true;
        }
    }
    ((sec / 5.0).ceil() * 5.0).clamp(30.0, 600.0)
}

/// 説明の中で頼まれた長さ(秒)。「30秒くらい」「3分半」「2 minutes」など。無ければ 0。
pub fn asked(text: &str) -> f32 {
    let t: Vec<char> = text.to_lowercase().chars().map(|c| if ('０'..='９').contains(&c) { (c as u32 - '０' as u32 + '0' as u32) as u8 as char } else { c }).collect();
    let (mut total, mut i) = (0.0, 0);
    while i < t.len() {
        if !t[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let from = i;
        while i < t.len() && (t[i].is_ascii_digit() || t[i] == '.') {
            i += 1;
        }
        let n: f32 = t[from..i].iter().collect::<String>().parse().unwrap_or(0.0);
        let unit: String = t[i..].iter().filter(|c| **c != ' ' && **c != '-').take(3).collect();
        if unit.starts_with('秒') || unit.starts_with("sec") {
            total += n;
        } else if (unit.starts_with('分') && !unit.starts_with("分の")) || unit.starts_with("min") {
            total += n * 60.0 + if unit.starts_with("分半") { 30.0 } else { 0.0 };
        }
    }
    if total > 0.0 { total.clamp(10.0, 600.0) } else { 0.0 }
}

/// 見出しを除いた、歌う行の数。
pub fn count(t: &str) -> usize {
    t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('[')).count()
}

/// 行が多すぎる歌詞を、長いまとまりの終わりから 1 行ずつ減らして収める。
fn fit(t: &str, max: usize) -> String {
    let mut parts: Vec<Vec<&str>> = t.split("\n\n").map(|p| p.lines().collect()).collect();
    while parts.iter().map(|p| p.iter().filter(|l| !l.starts_with('[')).count()).sum::<usize>() > max.max(parts.len()) {
        let Some(p) = parts.iter_mut().rev().max_by_key(|p| p.len()) else { break };
        p.pop();
    }
    parts.iter().map(|p| p.join("\n")).collect::<Vec<_>>().join("\n\n")
}

/// 曲に合う歌詞を書く。lang が空なら、説明の言葉に合わせる。seconds が 0 なら、1 曲としてちょうどよい量にする。
pub fn lyrics(engine: &Engine, model: &str, idea: &str, lang: &str, seconds: f32, seed: i64, cancel: &AtomicBool) -> Result<String> {
    engine.set_stage("歌詞を書き中");
    let lang = if lang.is_empty() { guess_language(idea) } else { lang };
    let name = LANGUAGES.iter().find(|l| l.0 == lang && !lang.is_empty()).map_or("英語", |l| l.1);
    let free = seconds <= 0.0;
    let lines = if free { 44 } else { capacity(seconds) };
    let amount = if free { "20〜26 行くらい。「短く」「長めに」などの指定があれば、それに合わせて行と見出しを増減する".into() } else { format!("{lines} 行くらい。それより長くしない") };
    let shape = match seconds as i32 {
        _ if free => "[Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Chorus] [Bridge] [Chorus]",
        ..=45 => "[Verse] [Chorus]",
        46..=80 => "[Verse] [Pre-Chorus] [Chorus]",
        81..=150 => "[Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Chorus] [Outro]",
        _ => "[Verse 1] [Pre-Chorus] [Chorus] [Verse 2] [Pre-Chorus] [Chorus] [Bridge] [Chorus] [Outro]",
    };
    let system = format!(
        "あなたはプロの作詞家です。頼まれた曲に合う歌詞を{name}で書きます。\n決まり:\n\
         - 見出しは英語の角かっこで、{shape} の順に使う。\n\
         - 歌詞は全部で {amount}。\n\
         - 1 行は短く、歌いやすくする(日本語なら 7〜16 文字)。情景が浮かぶ言葉を選び、ありきたりな言い回しや同じ行のくり返しを避ける。サビは覚えやすくする。\n\
         - 題名、説明、記号、訳は書かない。歌詞だけを書く。"
    );
    let out = engine.chat(model, &system, &format!("曲の雰囲気: {idea}"), 0.8, seed, cancel)?;
    let mut t = tidy(&out);
    if lang == "ja" {
        t = japanese(&t);
    }
    t = fit(&t, lines);
    if count(&t) < 2 {
        bail!("歌詞をうまく書けませんでした。もう一度試してください");
    }
    Ok(t)
}

/// Qwen は日本語の中に中国の字体を混ぜることがあるので、日本の字体に直す。
/// 日本語でも使う字(机・后・里など)は、間違えて変えないよう入れていない。
fn japanese(s: &str) -> String {
    const PAIRS: &str = "乘乗颜顔见見风風飞飛梦夢爱愛时時间間开開关関门門闻聞问問阳陽阴陰阶階际際陆陸队隊难難离離电電雾霧顺順须須频頻题題额額饮飲饭飯馆館马馬驰馳骑騎惊驚鱼魚鸟鳥鸣鳴龙竜齿歯这這进進远遠连連\
迟遅边辺过過达達还還选選递逓遗遺邮郵钟鐘铃鈴银銀铁鉄锁鎖镜鏡长長红紅纪紀约約级級线線组組细細终終结結给給绝絶统統继継续続绿緑缘縁编編缓緩网網罗羅圣聖脑脳脸顔胜勝东東丝糸两両严厳\
丧喪个個丰豊临臨为為丽麗举挙义義乐楽习習书書买買亲親亿億仅僅从従仓倉们達价価众衆优優伤傷伟偉传伝伦倫侧側侦偵儿児兴興养養军軍农農冲衝决決冻凍净浄凉涼减減凤鳳划画刘劉则則刚剛创創\
别別剧劇剑剣剂剤劝勧办弁务務动動劳労势勢华華单単卖売卢盧卫衛厅庁历歴压圧厌厭县県发発变変叹嘆吓嚇员員响響哑唖唤喚团団园園围囲图図圆円场場坏壊块塊坚堅坛壇坟墳坠墜执執扩拡扫掃扬揚\
抚撫护護报報拥擁择択挂掛挥揮损損换換头頭夺奪奋奮妆粧妇婦妈媽娱娯孙孫宁寧实実审審宪憲宫宮宽寛宾賓对対寻尋导導尘塵尝嘗层層岁歳岛島币幣师師带帯广広庆慶库庫应応庙廟张張弹弾强強归帰\
录録彻徹忆憶忧憂怀懐态態总総恶悪恼悩悬懸悯憫惯慣愤憤愿願战戦户戸敌敵无無显顕晓暁暂暫术術杀殺杂雑权権极極构構枪槍树樹标標样様桥橋检検欢歓毁毀气気汉漢汤湯沟溝泪涙泽沢洁潔测測济済\
浓濃润潤涩渋渐漸满満滚滾滨浜灭滅灵霊灾災炼煉烟煙烦煩烧焼热熱爷爺牺犠环環现現玛瑪珑瓏畅暢疗療疯瘋盐塩监監盖蓋盘盤础礎确確祸禍种種积積稳穏穷窮竞競笔筆笼籠签簽简簡类類粮糧紧緊纯純\
纱紗纸紙纷紛织織绍紹经経绘絵绕繞络絡绪緒绮綺缝縫罚罰职職联連肃粛肤膚肿腫舰艦艺芸节節苍蒼苏蘇荡蕩荣栄药薬莲蓮获獲萤蛍营営萧蕭虑慮虽雖蚀蝕蜡蝋补補视視览覧觉覚计計认認讨討让譲训訓\
议議记記讲講许許论論设設访訪证証评評识識诉訴词詞译訳试試诗詩诚誠话話诞誕该該语語误誤诱誘说説请請诸諸读読课課谁誰调調谈談谋謀谜謎谢謝谣謡谱譜负負贝貝财財责責败敗货貨质質购購贯貫\
贴貼贵貴费費贺賀资資赋賦赌賭赏賞赐賜赖頼赛賽赞賛赠贈赢贏趋趨跃躍车車轨軌转転轮輪软軟轻軽载載较較辉輝辑輯输輸针針钓釣钢鋼钥鑰钱銭钻鑽铅鉛铜銅铭銘销銷锋鋒错錯键鍵闪閃闭閉闲閑闹鬧\
阅閲阔闊阵陣险険隐隠项項顶頂顾顧颂頌预預领領颈頸颤顫颊頬听聴仆僕乡郷岚嵐飘飄步歩黑黒绽綻纺紡袭襲烂爛灿燦澜瀾每毎德徳沉沈晚晩绵綿旷曠哗嘩娇嬌绊絆茧繭鸢鳶莺鶯鹤鶴鸽鴿樱桜栖棲渊淵\
涡渦涨漲渔漁溪渓焕煥皱皺窗窓纤繊缠纏肠腸荧蛍轰轟默黙齐斉龄齢汇匯";
    let c: Vec<char> = PAIRS.chars().filter(|c| !c.is_whitespace()).collect();
    s.chars().map(|x| c.chunks_exact(2).find(|p| p[0] == x).map_or(x, |p| p[1])).collect()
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
    fn 長さは歌詞の量とテンポに合わせて決まる() {
        let verse = "[Verse]\n夏の風が 頬をなでる\n線香花火 ゆれている\n君の声が まだ残る\n帰り道は 遠くなる";
        let two = format!("{verse}\n\n[Chorus]\n{}", &verse[8..]);
        assert!(span(verse, 110, "") < span(&two, 110, "") && span(&two, 150, "4") <= span(&two, 75, "4"));
        assert!((35.0..=50.0).contains(&span(verse, 110, "")), "{}", span(verse, 110, ""));
        // 間奏の分は長くなる。短すぎ・長すぎにはしない
        assert!(span(&format!("{verse}\n\n[Guitar Solo]\n\n[Outro]"), 110, "") > span(verse, 110, ""));
        assert_eq!((span("", 0, ""), span(&"あいうえおかきくけこ\n".repeat(999), 100, "")), (30.0, 600.0));
        assert_eq!(["30秒くらいで短く", "３分半の曲", "2 minutes long", "1分30秒", "8分の6拍子、120 BPM の 80年代"].map(asked), [30.0, 210.0, 120.0, 90.0, 0.0]);
        assert_eq!((sounds("きょうは晴れ"), sounds("Hold me close tonight"), sounds("사랑해")), (5.7, 6.0, 3.0));
    }

    #[test]
    fn 英語に直す文だけを見分け_テンポを取り出す() {
        assert!(needs("熱いロック") && needs("J-POP, バラード") && needs("발라드"));
        assert!(!needs("Rock ballad, café, 120 BPM — ok"));
        assert_eq!(split_bpm("Techno.\nIt builds.\nBPM: 128"), ("Techno. It builds.".into(), 128));
        assert_eq!(split_bpm("Rock.\nBPM: 9999").1, 0);
        assert!(ballad("J-pop Ballad with piano.") && !ballad("Techno."));
        // 行数を収めても、見出しは全部残る
        let long = "[Verse]\na\nb\nc\nd\ne\n\n[Chorus]\nf\ng\nh";
        assert_eq!(fit(long, 4), "[Verse]\na\nb\n\n[Chorus]\nf\ng");
        assert_eq!((fit(long, 8).as_str(), count(long), capacity(60.0), capacity(0.0)), (long, 8, 9, 4));
        assert_eq!(japanese("君の笑颜が风に飞ぶ、梦の时间"), "君の笑顔が風に飛ぶ、夢の時間");
        let same = "机の上の本、后の月、里の秋、声・学校・会う・恋の歌・画面・写真・独り・礼・虫の音・叶う・据える・失踪・危惧・北斗・云う";
        assert_eq!(japanese(same), same);
        assert_eq!(tidy("[Verse]  \nあ  \n\nい\n[Chorus]\n**う**"), "[Verse]\nあ\nい\n\n[Chorus]\nう");
    }
}
