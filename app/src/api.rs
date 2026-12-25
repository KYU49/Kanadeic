//! 外のプログラムから曲作りを頼むための HTTP の窓口。この PC の中(127.0.0.1)だけで受け付ける。
//! 使い方は docs/api.md。

use crate::maker::load_source;
use crate::mcp;
use crate::studio::{Assist, Link, Work};
use anyhow::{Context as _, Result, anyhow, bail};
use kanadeic_core::export::{self, Format};
use kanadeic_core::form::{Effort, Form, LANGUAGES, Task, Voice};
use kanadeic_core::generate;
use kanadeic_core::gpu::Role;
use kanadeic_core::library::{Library, Song};
use kanadeic_core::request::{INSTRUMENTAL, TRACKS};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response};

/// 受け取る大きさの上限(音の取り込み用)。
const MAX_BODY: u64 = 512 << 20;

pub struct Server {
    http: Arc<tiny_http::Server>,
    pub port: u16,
}

impl Server {
    pub fn start(port: u16, link: Link) -> Result<Self> {
        let http = Arc::new(tiny_http::Server::http(("127.0.0.1", port)).map_err(|e| anyhow!("ポート {port} を開けません: {e}"))?);
        let me = http.clone();
        std::thread::Builder::new().name("api".into()).spawn(move || {
            for rq in me.incoming_requests() {
                let link = link.clone();
                // 完成を待つ問い合わせがあるので、1 件ずつ別のスレッドで答える
                std::thread::spawn(move || answer(&link, rq));
            }
        })?;
        Ok(Self { http, port })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.http.unblock();
    }
}

enum Reply {
    Json(Value),
    Bytes(Vec<u8>, &'static str),
    Accepted,
}

fn header<'a>(rq: &'a Request, name: &str) -> Option<&'a str> {
    rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name)).map(|h| h.value.as_str())
}

/// この PC を指す名前か(ポートは問わない)。
fn is_local(host: &str) -> bool {
    let h = if let Some(v6) = host.strip_prefix('[') { v6.split(']').next().unwrap_or("") } else { host.split(':').next().unwrap_or("") };
    matches!(h, "127.0.0.1" | "localhost" | "::1")
}

/// ほかのサイトを開いているブラウザからの依頼を断る。
fn allowed(host: Option<&str>, origin: Option<&str>) -> bool {
    host.is_some_and(is_local) && origin.is_none_or(|o| o.split_once("://").is_some_and(|(s, h)| matches!(s, "http" | "https") && is_local(h)))
}

fn answer(link: &Link, mut rq: Request) {
    let origin = header(&rq, "Origin").map(str::to_string);
    let mut head = vec![];
    if let Some(o) = &origin {
        head.push(("Access-Control-Allow-Origin", o.clone()));
        head.push(("Access-Control-Allow-Methods", "GET, POST, DELETE, OPTIONS".into()));
        head.push(("Access-Control-Allow-Headers", "Content-Type, Authorization, Mcp-Protocol-Version, Mcp-Session-Id".into()));
        head.push(("Vary", "Origin".into()));
    }
    let (code, reply) = if !allowed(header(&rq, "Host"), origin.as_deref()) {
        head.clear();
        (403, Reply::Json(json!({ "error": "この PC の中からだけ使えます" })))
    } else if *rq.method() == Method::Options {
        (204, Reply::Accepted)
    } else {
        match route(link, &mut rq) {
            Ok(Reply::Accepted) => (202, Reply::Accepted),
            Ok(r) => (200, r),
            Err(e) => (e.0, Reply::Json(json!({ "error": format!("{:#}", e.1) }))),
        }
    };
    let (body, mime) = match reply {
        Reply::Json(v) => (v.to_string().into_bytes(), "application/json; charset=utf-8"),
        Reply::Bytes(b, m) => (b, m),
        Reply::Accepted => (vec![], ""),
    };
    if !mime.is_empty() {
        head.push(("Content-Type", mime.into()));
    }
    let mut res = Response::from_data(body).with_status_code(code);
    for (k, v) in head {
        if let Ok(h) = Header::from_bytes(k, v) {
            res.add_header(h);
        }
    }
    let _ = rq.respond(res);
}

/// 番号付きの断り。
struct Refuse(u16, anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for Refuse {
    fn from(e: E) -> Self {
        Self(400, e.into())
    }
}

fn missing(what: &str) -> Refuse {
    Refuse(404, anyhow!("{what}がありません"))
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 2;
            }
            (b'+', _) => out.push(b' '),
            (c, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into()
}

fn route(link: &Link, rq: &mut Request) -> Result<Reply, Refuse> {
    let url = rq.url().to_string();
    let (path, query) = url.split_once('?').unwrap_or((&url, ""));
    let q = |k: &str| query.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == k).map(|p| decode(p.1));
    let json_body = header(rq, "Content-Type").is_none_or(|c| c.contains("json"));
    if rq.body_length().is_some_and(|n| n as u64 > MAX_BODY) {
        return Err(Refuse(413, anyhow!("大きすぎます")));
    }
    let mut body = vec![];
    rq.as_reader().take(MAX_BODY).read_to_end(&mut body)?;
    let data = || -> Result<Value> {
        let v = if body.is_empty() { json!({}) } else { serde_json::from_slice(&body).context("JSON として読めません")? };
        if v.is_object() || path == "/mcp" { Ok(v) } else { bail!("{{ }} の形の JSON を送ってください") }
    };
    let method = rq.method().clone();
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let get = method == Method::Get;
    let post = method == Method::Post;
    let v = match parts.as_slice() {
        ["mcp"] if post => {
            let v = data().map_err(|e| Refuse(400, e))?;
            return Ok(mcp::handle(&v, &|name, args| tool(link, name, args)).map_or(Reply::Accepted, Reply::Json));
        }
        ["mcp"] => return Err(Refuse(405, anyhow!("POST で送ってください"))),
        ["health"] if get => wrap(json!({ "status": "ok", "service": "Kanadeic", "version": env!("CARGO_PKG_VERSION") })),
        ["api", "status"] if get => tool(link, "get_status", &json!({}))?,
        ["api", "jobs"] if post => {
            let id = make(link, &data()?)?;
            job(link, id, 0.0)?.ok_or_else(|| missing("作業"))?
        }
        ["api", "jobs", id] if get => {
            let wait = q("wait").and_then(|w| w.parse().ok()).unwrap_or(0.0f32).clamp(0.0, 600.0);
            job(link, number(id)?, wait)?.ok_or_else(|| missing("作業"))?
        }
        ["api", "jobs", id] if method == Method::Delete => tool(link, "cancel_job", &json!({ "job_id": number(id)? }))?,
        ["api", "write"] if post => tool(link, "write_song", &data()?)?,
        ["api", "songs"] if get => {
            let limit = q("limit").and_then(|n| n.parse().ok()).unwrap_or(50u64);
            tool(link, "list_songs", &json!({ "query": q("query").unwrap_or_default(), "limit": limit }))?
        }
        ["api", "songs"] if post && json_body => tool(link, "import_audio", &data()?)?,
        ["api", "songs"] if post => {
            // 音のファイルそのものが送られてきた
            let name = export::safe_name(&q("name").unwrap_or_else(|| "音.wav".into()));
            let dir = std::env::temp_dir().join(format!("kanadeic-{}", Library::new_id()));
            std::fs::create_dir_all(&dir)?;
            let file = dir.join(name);
            let made = std::fs::write(&file, &body).map_err(anyhow::Error::from).and_then(|_| import(link, &file));
            let _ = std::fs::remove_file(&file);
            let _ = std::fs::remove_dir(&dir);
            let s = made?;
            about(&link.run(|s, _| s.library())?, &s, true)
        }
        ["api", "songs", id] if get => about(&link.run(|s, _| s.library())?, &song(link, id)?.ok_or_else(|| missing("曲"))?, true),
        ["api", "songs", id, "audio"] if get => {
            let s = song(link, id)?.ok_or_else(|| missing("曲"))?;
            return audio(link, &s, &q("format").unwrap_or_default());
        }
        ["api", "songs", id, "read"] if post => {
            let mut a = data()?;
            a["song_id"] = (*id).into();
            tool(link, "read_song", &a)?
        }
        // ここから下は、ACE-Step 公式の API と同じ形
        ["v1", "models"] if get => {
            let (names, main) = link.run(|s, _| {
                let m = s.models();
                (m.local.iter().filter(|l| l.kind == kanadeic_core::models::Kind::Dit).map(|l| l.name.clone()).collect::<Vec<_>>(), m.pick(Role::Turbo).ok())
            })?;
            let list: Vec<_> = names.iter().map(|n| json!({ "name": n, "is_default": Some(n) == main.as_ref() })).collect();
            wrap(json!({ "models": list, "default_model": main }))
        }
        ["v1", "audio"] if get => {
            // 公式ではファイルの場所を渡すが、ここでは一覧にある曲だけを返す
            let p = q("path").unwrap_or_default();
            let id = Path::new(&p).parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().to_string()).unwrap_or(p);
            return audio(link, &song(link, &id)?.ok_or_else(|| missing("曲"))?, "");
        }
        ["release_task"] if post => {
            let id = make(link, &official(&data()?)?)?;
            wrap(json!({ "task_id": id.to_string(), "status": "queued" }))
        }
        ["query_result"] if post => {
            let v = data()?;
            let ids = match &v["task_id_list"] {
                Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
                v => v.as_array().cloned().unwrap_or_default(),
            };
            let lib = link.run(|s, _| s.library())?;
            let mut out = vec![];
            for id in ids {
                let id = id.as_str().map(str::to_string).unwrap_or_else(|| id.to_string());
                let j = id.parse().ok().and_then(|n| job(link, n, 0.0).ok().flatten()).unwrap_or(Value::Null);
                let state = match j["state"].as_str() {
                    Some("done") => 1,
                    Some("failed" | "cancelled") | None => 2,
                    _ => 0,
                };
                let songs: Vec<Value> = j["songs"].as_array().into_iter().flatten().filter_map(|s| song(link, s["id"].as_str()?).ok()?).map(|s| {
                    let file = lib.audio_path(&s.id).display().to_string().replace('\\', "/");
                    let r = &s.request;
                    json!({
                        "file": file, "url": format!("/v1/audio?path={}", encode(&file)), "status": 1, "create_time": s.created.timestamp(),
                        "seed": r.seed, "caption": r.caption, "prompt": r.caption, "lyrics": r.lyrics, "bpm": r.bpm, "duration": s.duration,
                        "keyscale": r.keyscale, "timesignature": r.timesignature, "vocal_language": r.vocal_language,
                    })
                }).collect();
                out.push(json!({ "task_id": id, "status": state, "result": Value::Array(songs).to_string() }));
            }
            wrap(out.into())
        }
        ["format_input"] if post => {
            let v = data()?;
            let draft = json!({ "description": v["prompt"].as_str().unwrap_or(""), "lyrics": v["lyrics"].as_str().unwrap_or(""), "wait_seconds": 600 });
            let j = tool(link, "write_song", &draft)?;
            let Some(d) = j.get("draft").filter(|d| !d.is_null()) else { return Err(Refuse(500, anyhow!("{}", j["error"].as_str().unwrap_or("書けませんでした")))) };
            wrap(json!({
                "caption": d["description"], "lyrics": d["lyrics"], "bpm": d["bpm"], "key_scale": d["key"],
                "time_signature": d["time_signature"], "duration": d["duration"], "vocal_language": d["language"],
            }))
        }
        ["create_random_sample"] if post => {
            let e = kanadeic_core::form::EXAMPLES;
            let (text, inst) = e[kanadeic_core::request::random_seed() as usize % e.len()];
            wrap(json!({ "description": text, "instrumental": inst, "vocal_language": "ja" }))
        }
        _ => return Err(Refuse(404, anyhow!("その窓口はありません: {method} {path}"))),
    };
    Ok(Reply::Json(v))
}

/// 公式の API と同じ包み方。
fn wrap(v: Value) -> Value {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    json!({ "data": v, "code": 200, "error": null, "timestamp": now, "extra": null })
}

fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn number(s: &str) -> Result<u64> {
    s.parse().map_err(|_| anyhow!("作業の番号が違います: {s}"))
}

fn song(link: &Link, id: &str) -> Result<Option<Song>> {
    let id = id.to_string();
    link.run(move |s, _| s.song(&id).cloned())
}

/// 曲の内容。full なら歌詞の時刻なども付ける。
fn about(lib: &Library, s: &Song, full: bool) -> Value {
    let r = &s.request;
    let mut v = json!({
        "id": s.id, "title": s.title, "duration": (s.duration * 10.0).round() / 10.0, "created": s.created.to_rfc3339(),
        "origin": s.origin, "favorite": s.favorite, "file": lib.audio_path(&s.id).display().to_string(),
        "description": if s.prompt.is_empty() { &r.caption } else { &s.prompt },
    });
    if full {
        let round = |t: f32| (t * 100.0).round() / 100.0;
        v.as_object_mut().unwrap().extend(
            json!({
                "description_sent": r.caption, "lyrics": r.lyrics, "bpm": r.bpm, "key": r.keyscale, "time_signature": r.timesignature,
                "language": r.vocal_language, "seed": r.seed, "source": s.parent, "models": s.models, "note": s.note,
                "score": s.score.as_ref().map(|s| s.total),
                "lines": s.lines.iter().map(|l| json!({ "text": l.text, "start": round(l.start), "end": round(l.end) })).collect::<Vec<_>>(),
                "sections": s.sections.iter().map(|l| json!({ "name": l.name, "start": round(l.start), "end": round(l.end) })).collect::<Vec<_>>(),
            })
            .as_object()
            .unwrap()
            .clone(),
        );
    }
    v
}

fn audio(link: &Link, s: &Song, format: &str) -> Result<Reply, Refuse> {
    let (lib, rate, engine) = link.run(|s, _| (s.library(), s.settings.export_rate(), s.settings.find_engine()))?;
    let (f, mime) = match format {
        "" => return Ok(Reply::Bytes(std::fs::read(lib.audio_path(&s.id))?, "audio/wav")),
        "wav" => (Format::Wav16, "audio/wav"),
        "flac" => (Format::Flac, "audio/flac"),
        "mp3" => (Format::Mp3(320), "audio/mpeg"),
        "opus" => (Format::Opus(160), "audio/ogg"),
        "m4a" | "aac" => (Format::Aac(256), "audio/mp4"),
        f => return Err(Refuse(400, anyhow!("知らない形式です: {f}(wav / flac / mp3 / opus / m4a)"))),
    };
    let file = std::env::temp_dir().join(format!("kanadeic-{}.{}", Library::new_id(), f.ext()));
    let r = export::export(s, &lib.load_audio(&s.id)?, &file, &export::Options { format: f, rate, lrc: false, json: false }, engine.as_deref())
        .and_then(|_| Ok(std::fs::read(&file)?));
    let _ = std::fs::remove_file(&file);
    Ok(Reply::Bytes(r?, mime))
}

/// 依頼に書ける項目。(名前, 型, 説明)。型の「*」は、元の曲がある作業だけで使うもの。
pub const FIELDS: &[(&str, &str, &str)] = &[
    ("description", "string", "どんな曲にするか(ジャンル、楽器、雰囲気など)。日本語でよい。元の曲がある作業では、空なら元の曲の説明を使う"),
    ("lyrics", "string", "歌詞。[Verse] や [Chorus] の見出しで構成を決められる。空なら AI が書く(元の曲がある作業では元の歌詞を使う)"),
    ("instrumental", "boolean", "歌なしの曲にする"),
    ("voice", "string:any,female,male,duet,choir", "歌声の種類"),
    ("vocals_only", "boolean", "伴奏なしで、歌声だけにする"),
    ("language", "string", "歌う言語(ja, en, zh, ko など)。空なら歌詞から判断する"),
    ("duration", "number", "長さ(秒、10〜600)。省くと、歌詞を全部歌える長さに自動で決める"),
    ("bpm", "number", "テンポ。省くと自動"),
    ("key", "string", "キー。例: C major、F# minor"),
    ("time_signature", "string:4,3,2,6", "拍子。4 = 4/4、3 = 3/4、2 = 2/4、6 = 6/8"),
    ("quality", "string:fast,standard,high", "品質。high は数倍の時間がかかる"),
    ("count", "integer", "作る曲数(1〜16、既定 1)"),
    ("seed", "string", "乱数の種。同じ依頼と種なら同じ曲になる。「12, 34」のように曲ごとに書ける"),
    ("negative", "string", "入れたくないもの。例: 雑音、エレキギター"),
    ("title", "string", "曲名。空なら自動で付ける"),
    ("references", "array", "雰囲気や声を寄せる音(曲の id か、音のファイルの場所)。声を似せたいときは、伴奏のない歌声を渡して quality を high にし、count を増やして選ぶ。同じ声になるとは限らない"),
    ("lora", "string", "使う LoRA の名前(get_status で分かる)"),
    ("lora_strength", "number", "LoRA の効き(0〜2、既定 1)"),
    ("source", "string*", "元の曲(曲の id か、音のファイルの場所)"),
    ("range", "array*", "[開始, 終了](秒)。repaint では必ず要る。restyle と add_part では、省くと曲全体"),
    ("change", "number*", "変える強さ(0〜1)。remix、restyle、repaint で使う"),
    ("follow_source", "number*", "元の曲の流れに従う強さ(0〜1)。cover と remix で使う"),
    ("keep_source", "number*", "元の音そのものを残す量(0〜1)。cover で使う。メロディが崩れるときは 0.1〜0.25"),
    ("keep_flow", "boolean*", "restyle で、元の流れをよく保つ方式を使う(遅い)"),
    ("tracks", "array*", "パートの名前。complete は複数、add_part と extract は 1 つ: vocals, backing_vocals, drums, bass, guitar, keyboard, percussion, strings, synth, fx, brass, woodwinds"),
    ("extend_seconds", "number*", "extend で足す長さ(5〜240 秒)"),
    ("extend_before", "boolean*", "extend で、後ろではなく前に足す"),
    ("settings", "object", "細かい設定。画面の「設定を保存」で書き出した JSON と同じ名前の項目を、必要な分だけ書く。例: {\"adv\": {\"steps\": 12}}"),
];

pub const TASKS: &[(&str, Task)] = &[
    ("new", Task::New),
    ("cover", Task::Cover),
    ("remix", Task::Remix),
    ("extend", Task::Extend),
    ("repaint", Task::Repaint),
    ("restyle", Task::Restyle),
    ("complete", Task::Complete),
    ("add_part", Task::AddPart),
    ("extract", Task::Extract),
];

struct Ask {
    form: Form,
    source: Option<String>,
    references: Vec<String>,
}

fn text(v: &Value, k: &str) -> Result<Option<String>> {
    Ok(match &v[k] {
        Value::Null => None,
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => bail!("「{k}」には文字を書いてください"),
    })
}

fn num(v: &Value, k: &str, lo: f32, hi: f32) -> Result<Option<f32>> {
    let n = match &v[k] {
        Value::Null => return Ok(None),
        Value::String(s) => s.trim().parse().ok(),
        x => x.as_f64(),
    };
    let n = n.ok_or_else(|| anyhow!("「{k}」には数を書いてください"))? as f32;
    if !(lo..=hi).contains(&n) {
        bail!("「{k}」は {lo}〜{hi} で書いてください");
    }
    Ok(Some(n))
}

fn flag(v: &Value, k: &str) -> Result<Option<bool>> {
    match &v[k] {
        Value::Null => Ok(None),
        Value::Bool(b) => Ok(Some(*b)),
        _ => bail!("「{k}」には true か false を書いてください"),
    }
}

fn list(v: &Value, k: &str) -> Result<Vec<String>> {
    match &v[k] {
        Value::Null => Ok(vec![]),
        Value::String(s) => Ok(vec![s.clone()]),
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).ok_or_else(|| anyhow!("「{k}」には文字の並びを書いてください"))).collect(),
        _ => bail!("「{k}」には文字の並びを書いてください"),
    }
}

/// 上に重ねる。まとまりの中は、書かれた項目だけを置き換える。
fn overlay(base: &mut Value, over: &Value) {
    match (base, over) {
        (Value::Object(a), Value::Object(b)) => b.iter().for_each(|(k, v)| overlay(a.entry(k.clone()).or_insert(Value::Null), v)),
        (a, b) => *a = b.clone(),
    }
}

/// 依頼の JSON を、画面と同じ入力に直す。
fn read(v: &Value) -> Result<Ask> {
    let o = v.as_object().ok_or_else(|| anyhow!("依頼は {{ }} の形で書いてください"))?;
    if let Some(k) = o.keys().find(|k| *k != "task" && !FIELDS.iter().any(|f| f.0 == k.as_str())) {
        bail!("知らない項目です: {k}(使えるのは task, {})", FIELDS.iter().map(|f| f.0).collect::<Vec<_>>().join(", "));
    }
    let name = text(v, "task")?.unwrap_or_else(|| "new".into());
    let task = TASKS.iter().find(|t| t.0 == name).map(|t| t.1).ok_or_else(|| anyhow!("知らない作業です: {name}({})", TASKS.iter().map(|t| t.0).collect::<Vec<_>>().join(" / ")))?;
    let mut base = serde_json::to_value(Form { count: 1.0, ..Default::default() })?;
    if let Some(s) = o.get("settings").filter(|s| !s.is_null()) {
        overlay(&mut base, s);
    }
    let mut f: Form = serde_json::from_value(base).context("「settings」の中身が違います")?;
    (f.task, f.apply) = (task, false);
    f.range = None;
    for (k, to) in [("description", &mut f.caption), ("title", &mut f.title), ("negative", &mut f.negative), ("seed", &mut f.seeds), ("key", &mut f.key), ("time_signature", &mut f.time), ("language", &mut f.language), ("lora", &mut f.adapter)] {
        if let Some(t) = text(v, k)? {
            *to = t;
        }
    }
    if !LANGUAGES.iter().any(|l| l.0 == f.language) {
        bail!("知らない言語です: {}(ja, en, zh, ko のように書いてください)", f.language);
    }
    if !f.key.is_empty() && !kanadeic_core::form::keys().contains(&f.key) {
        bail!("知らないキーです: {}(C major、F# minor のように書いてください)", f.key);
    }
    if let Some(l) = text(v, "lyrics")? {
        f.auto_lyrics = l.is_empty();
        f.lyrics = l;
    }
    if let Some(s) = text(v, "voice")? {
        f.voice = match s.as_str() {
            "" | "any" => Voice::Any,
            "female" => Voice::Female,
            "male" => Voice::Male,
            "duet" => Voice::Duet,
            "choir" => Voice::Choir,
            _ => bail!("知らない歌声です: {s}(any / female / male / duet / choir)"),
        };
    }
    let silent = ["[instrumental]", "[inst]"].contains(&f.lyrics.to_lowercase().as_str());
    if flag(v, "instrumental")?.unwrap_or(silent) {
        f.voice = Voice::None;
        f.lyrics.clear();
    }
    if let Some(q) = text(v, "quality")? {
        f.effort = match q.as_str() {
            "fast" => Effort::Fast,
            "" | "standard" => Effort::Standard,
            "high" => Effort::High,
            _ => bail!("知らない品質です: {q}(fast / standard / high)"),
        };
    }
    if let Some(d) = num(v, "duration", 0.0, 600.0)? {
        f.auto_length = d <= 0.0;
        f.duration = d.max(10.0);
    }
    for (k, lo, hi, to) in [("bpm", 0.0, 300.0, &mut f.bpm), ("count", 1.0, 16.0, &mut f.count), ("lora_strength", 0.0, 2.0, &mut f.adapter_scale), ("keep_source", 0.0, 1.0, &mut f.cover_keep), ("extend_seconds", 5.0, 240.0, &mut f.extend_len)] {
        if let Some(n) = num(v, k, lo, hi)? {
            *to = n;
        }
    }
    if let Some(n) = num(v, "change", 0.0, 1.0)? {
        (f.remix_change, f.restyle_change, f.repaint_strength) = (n, n, n);
    }
    if let Some(n) = num(v, "follow_source", 0.0, 1.0)? {
        (f.cover_strength, f.remix_follow) = (n, n);
    }
    for (k, to) in [("vocals_only", &mut f.vocals_only), ("keep_flow", &mut f.restyle_flow), ("extend_before", &mut f.extend_before)] {
        if let Some(b) = flag(v, k)? {
            *to = b;
        }
    }
    let tracks = list(v, "tracks")?;
    if let Some(t) = tracks.iter().find(|t| !TRACKS.iter().any(|x| x.0 == t.as_str())) {
        bail!("知らないパートです: {t}({})", TRACKS.iter().map(|t| t.0).collect::<Vec<_>>().join(", "));
    }
    if task.needs_base() && tracks.is_empty() {
        bail!("「tracks」でパートを選んでください({})", TRACKS.iter().map(|t| t.0).collect::<Vec<_>>().join(", "));
    }
    if !tracks.is_empty() {
        f.tracks = tracks;
    }
    if !v["range"].is_null() {
        let r: Vec<f32> = v["range"].as_array().into_iter().flatten().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
        match r.as_slice() {
            [a, b] if a < b => f.range = Some((*a, *b)),
            _ => bail!("「range」は [開始, 終了](秒)の形で書いてください"),
        }
    }
    let source = text(v, "source")?.filter(|s| !s.is_empty());
    if task.needs_source() && source.is_none() {
        bail!("「source」に、元の曲の id か、音のファイルの場所を書いてください");
    }
    Ok(Ask { form: f, source, references: list(v, "references")? })
}

/// 公式の API の項目名を、こちらの名前に直す。
fn official(v: &Value) -> Result<Value> {
    let inner = match &v["param_obj"] {
        Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
        x => x.clone(),
    };
    let get = |keys: &[&str]| keys.iter().find_map(|k| v.get(*k).or_else(|| inner.get(*k)).filter(|x| !x.is_null() && x.as_str() != Some("")).cloned());
    let number = |keys: &[&str]| get(keys).and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().parse().ok()));
    let yes = |keys: &[&str], d: bool| get(keys).map_or(d, |x| x.as_bool().unwrap_or_else(|| x.as_str().is_some_and(|s| ["true", "1", "yes"].contains(&s.to_lowercase().as_str()))));
    let mut m = Map::new();
    let mut put = |k: &str, x: Option<Value>| {
        if let Some(x) = x {
            m.insert(k.into(), x);
        }
    };
    let task = get(&["task_type"]).and_then(|t| t.as_str().map(str::to_string)).unwrap_or_else(|| "text2music".into());
    put("task", Some(match task.as_str() { "text2music" => "new", "cover-nofsq" => "remix", "lego" => "add_part", t => t }.into()));
    put("description", get(&["sample_query", "sampleQuery", "description", "desc", "prompt", "caption"]));
    put("lyrics", get(&["lyrics"]));
    put("language", get(&["vocal_language", "language"]).filter(|x| x.as_str() != Some("unknown")));
    put("bpm", number(&["bpm"]).filter(|n| *n > 0.0).map(Into::into));
    put("key", get(&["key_scale", "keyscale", "key"]));
    put("time_signature", get(&["time_signature", "timesignature"]).map(|x| x.as_str().map(|s| s.split('/').next().unwrap_or("").into()).unwrap_or(x.clone())));
    put("duration", number(&["audio_duration", "duration"]).filter(|n| *n > 0.0).map(|n| n.clamp(10.0, 600.0).into()));
    put("count", Some(number(&["batch_size"]).unwrap_or(2.0).clamp(1.0, 16.0).into()));
    if !yes(&["use_random_seed"], true) {
        put("seed", get(&["seed"]).filter(|s| s.as_i64() != Some(-1)));
    }
    put("source", get(&["src_audio_path", "src_audio"]));
    put("references", get(&["reference_audio_path", "ref_audio_path", "reference_audio"]).map(|x| json!([x])));
    if let Some(e) = number(&["repainting_end"]).filter(|e| *e > 0.0) {
        put("range", Some(json!([number(&["repainting_start"]).unwrap_or(0.0), e])));
    }
    put("follow_source", number(&["audio_cover_strength"]).map(Into::into));
    put("keep_source", number(&["cover_noise_strength"]).map(Into::into));
    put("change", number(&["repaint_strength"]).map(Into::into));
    put("negative", get(&["lm_negative_prompt"]).filter(|x| x.as_str() != Some("NO USER INPUT")));
    if let Some(Value::String(t)) = get(&["track_name", "track_classes"]) {
        put("tracks", Some(t.split([',', '|']).map(|t| t.trim().to_lowercase()).collect::<Vec<_>>().into()));
    } else {
        put("tracks", get(&["track_classes"]));
    }
    let mut set = Map::new();
    let mut adv = Map::new();
    for (to, from) in [("steps", "inference_steps"), ("guidance", "guidance_scale"), ("shift", "shift"), ("lm_temperature", "lm_temperature"), ("lm_cfg", "lm_cfg_scale")] {
        if let Some(n) = number(&[from]) {
            adv.insert(to.into(), n.into());
        }
    }
    if let Some(x) = get(&["thinking"]) {
        adv.insert("think".into(), (x == Value::Bool(true) || x.as_str() == Some("true")).into());
    }
    if let Some(x) = get(&["repaint_mode"]) {
        set.insert("repaint_mode".into(), x);
    }
    set.insert("adv".into(), adv.into());
    m.insert("settings".into(), set.into());
    Ok(m.into())
}

fn import(link: &Link, p: &Path) -> Result<Song> {
    let lib = link.run(|s, _| s.library())?;
    let s = generate::import(&lib, p).with_context(|| format!("音を読めません: {}", p.display()))?;
    let t = s.clone();
    link.run(move |st, cx| {
        st.songs.insert(0, t);
        cx.notify();
    })?;
    Ok(s)
}

/// 曲の id か、音のファイルの場所から曲を得る。ファイルは一覧に取り込む。
fn find(link: &Link, name: &str) -> Result<Song> {
    if let Some(s) = song(link, name)? {
        return Ok(s);
    }
    let p = Path::new(name);
    if p.is_absolute() && p.is_file() { import(link, p) } else { bail!("曲も音のファイルも見つかりません: {name}") }
}

/// 曲作りを頼み、作業の番号を返す。
fn make(link: &Link, v: &Value) -> Result<u64> {
    let Ask { form: mut f, source, references } = read(v)?;
    let (lib, set, models, loras) = link.run(|s, _| (s.library(), s.settings.clone(), s.models(), kanadeic_core::train::adapters(&s.settings.adapters_dir)))?;
    if !f.adapter.is_empty() && !loras.contains(&f.adapter) {
        bail!("LoRA がありません: {}({})", f.adapter, loras.join(", "));
    }
    let mut title = if f.title.is_empty() { f.task.label().to_string() } else { f.title.clone() };
    let src = match &source {
        Some(s) if f.task.needs_source() => {
            let s = find(link, s)?;
            title = format!("{}: {}", f.task.label(), s.title);
            if f.title.is_empty() {
                f.title = f.derived_title(&s.title);
            }
            Some(load_source(&lib, &s, None)?)
        }
        _ => None,
    };
    let refs = references.iter().map(|r| lib.load_audio(&find(link, r)?.id)).collect::<Result<Vec<_>>>()?;
    let plan = Box::new(f.plan(&models, src.as_ref(), refs, &set)?);
    link.run(move |s, cx| s.enqueue(title, Work::Make { plan, variant: false, pick: false }, true, cx))?.map_err(|e| anyhow!(e))
}

/// 作業の様子。wait 秒まで終わるのを待つ。知らない番号なら None。
fn job(link: &Link, id: u64, wait: f32) -> Result<Option<Value>> {
    let until = Instant::now() + Duration::from_secs_f32(wait);
    loop {
        let got = link.run(move |s, _| {
            let lib = s.library();
            let songs = |v: &[String]| v.iter().filter_map(|i| s.song(i)).map(|x| about(&lib, x, false)).collect::<Vec<_>>();
            if let Some(j) = s.jobs.iter().find(|j| j.id == id) {
                let state = if j.running { "running" } else { "waiting" };
                let mut v = json!({ "job_id": id, "state": state, "title": j.title.to_string(), "made": j.made, "total": j.total, "songs": songs(&j.songs) });
                if j.running {
                    v["stage"] = s.progress.stage.clone().into();
                    v["progress"] = s.ratio().map(|r| (r * 100.0).round() / 100.0).into();
                    v["seconds"] = j.started.map(|t| t.elapsed().as_secs()).into();
                }
                return Some((false, v));
            }
            let r = s.reports.iter().find(|r| r.id == id)?;
            let draft = r.draft.as_ref().map(|d| {
                let inst = d.lyrics.trim() == INSTRUMENTAL;
                json!({ "description": d.caption, "lyrics": d.lyrics, "instrumental": inst, "bpm": d.bpm, "key": d.keyscale, "time_signature": d.timesignature, "language": d.vocal_language, "duration": d.duration })
            });
            Some((true, json!({ "job_id": id, "state": r.state, "title": r.title.to_string(), "songs": songs(&r.songs), "draft": draft, "error": r.error })))
        })?;
        match got {
            None => return Ok(None),
            Some((over, v)) if over || Instant::now() >= until => return Ok(Some(v)),
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
}

/// 名前の付いた仕事をする。MCP の道具と HTTP の窓口で共通。
pub fn tool(link: &Link, name: &str, a: &Value) -> Result<Value> {
    if !a.is_object() {
        bail!("arguments は {{ }} の形で書いてください");
    }
    let need = |k: &str| text(a, k)?.filter(|s| !s.is_empty()).ok_or_else(|| anyhow!("「{k}」を書いてください"));
    let id = || a["job_id"].as_u64().or_else(|| a["job_id"].as_str()?.parse().ok()).ok_or_else(|| anyhow!("「job_id」に作業の番号を書いてください"));
    let gone = || anyhow!("その番号の作業はありません");
    match name {
        "create_music" | "rework_song" => {
            let mut a = a.clone();
            if name == "create_music" {
                a["task"] = "new".into();
            } else if a["task"].as_str().is_none_or(|t| t == "new") {
                bail!("「task」に何をするかを書いてください({})", TASKS[1..].iter().map(|t| t.0).collect::<Vec<_>>().join(" / "));
            }
            job(link, make(link, &a)?, 0.0)?.ok_or_else(gone)
        }
        "get_job" => job(link, id()?, num(a, "wait_seconds", 0.0, 600.0)?.unwrap_or(0.0))?.ok_or_else(gone),
        "cancel_job" => {
            let n = id()?;
            link.run(move |s, cx| s.cancel_job(n, cx))?;
            job(link, n, 5.0)?.ok_or_else(gone)
        }
        "write_song" => {
            let f = Form {
                caption: text(a, "description")?.unwrap_or_default(),
                lyrics: text(a, "lyrics")?.unwrap_or_default(),
                language: text(a, "language")?.unwrap_or_default(),
                duration: num(a, "duration", 0.0, 600.0)?.unwrap_or(0.0),
                auto_length: num(a, "duration", 0.0, 600.0)?.unwrap_or(0.0) <= 0.0,
                ..Default::default()
            };
            let kind = match text(a, "what")?.as_deref().unwrap_or("all") {
                "" | "all" => Assist::Draft,
                "description" => Assist::Caption,
                "lyrics" => Assist::Lyrics,
                w => bail!("知らない頼み方です: {w}(all / description / lyrics)"),
            };
            let models = link.run(|s, _| s.models())?;
            let writer = models.pick(Role::Text).ok();
            let req = Box::new(f.assist(&models, if kind == Assist::Draft { "inspire" } else { "format" })?);
            let n = link.run(move |s, cx| s.enqueue("曲の下書き", Work::Assist { side: Default::default(), kind, req, writer }, true, cx))?.map_err(|e| anyhow!(e))?;
            job(link, n, num(a, "wait_seconds", 0.0, 600.0)?.unwrap_or(50.0))?.ok_or_else(gone)
        }
        "read_song" => {
            let s = find(link, &need("song_id")?)?;
            if !s.request.lyrics.is_empty() && flag(a, "overwrite")? != Some(true) {
                bail!("この曲にはもう歌詞があります。聴き取ったもので上書きしてよければ「overwrite」を true にしてください");
            }
            let models = Box::new(link.run(|s, _| s.models())?.reader()?);
            let title = format!("聴き取り: {}", s.title);
            let n = link.run(move |st, cx| st.enqueue(title, Work::Transcribe { song: Box::new(s), models }, true, cx))?.map_err(|e| anyhow!(e))?;
            job(link, n, 0.0)?.ok_or_else(gone)
        }
        "list_songs" => {
            let q = text(a, "query")?.unwrap_or_default().to_lowercase();
            let n = num(a, "limit", 1.0, 1000.0)?.unwrap_or(20.0) as usize;
            link.run(move |s, _| {
                let lib = s.library();
                let hit: Vec<&Song> = s.songs.iter().filter(|s| [&s.title, &s.prompt, &s.request.caption, &s.request.lyrics].iter().any(|t| t.to_lowercase().contains(&q))).collect();
                json!({ "total": hit.len(), "songs": hit.iter().take(n).map(|s| about(&lib, s, false)).collect::<Vec<_>>() })
            })
        }
        "get_song" => {
            let s = song(link, &need("song_id")?)?.ok_or_else(|| anyhow!("曲がありません"))?;
            Ok(about(&link.run(|s, _| s.library())?, &s, true))
        }
        "import_audio" => {
            let p = need("path")?;
            if !Path::new(&p).is_absolute() {
                bail!("「path」は C:\\ から始まる場所で書いてください");
            }
            Ok(about(&link.run(|s, _| s.library())?, &import(link, Path::new(&p))?, false))
        }
        "get_status" => link.run(|s, _| {
            let m = s.models();
            let pick = |r| m.pick(r).ok();
            json!({
                "version": env!("CARGO_PKG_VERSION"),
                "jobs": s.jobs.iter().map(|j| json!({ "job_id": j.id, "title": j.title.to_string(), "state": if j.running { "running" } else { "waiting" }, "made": j.made, "total": j.total })).collect::<Vec<_>>(),
                "songs": s.songs.len(),
                "models": { "fast": pick(Role::Turbo), "high": pick(Role::Sft), "parts": pick(Role::Base), "planner": pick(Role::Lm), "writer": pick(Role::Text) },
                "loras": kanadeic_core::train::adapters(&s.settings.adapters_dir),
                "training": s.trainer.status().running,
            })
        }),
        _ => bail!("知らない道具です: {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn この_pc_の中からだけ受け付ける() {
        assert!(allowed(Some("127.0.0.1:17860"), None) && allowed(Some("localhost:1"), Some("http://localhost:3000")) && allowed(Some("[::1]:5"), None));
        for (h, o) in [(None, None), (Some("evil.example:17860"), None), (Some("127.0.0.1"), Some("https://evil.example")), (Some("127.0.0.1"), Some("null")), (Some("localhost.evil.example"), None), (Some("127.0.0.1"), Some("http://localhost.evil.example"))] {
            assert!(!allowed(h, o), "{h:?} {o:?}");
        }
    }

    #[test]
    fn 依頼を画面の入力に直す() {
        let a = read(&json!({ "description": "明るい", "lyrics": "la", "bpm": 120, "count": 3, "seed": 7, "quality": "high", "settings": { "adv": { "steps": 12.0 } } })).unwrap();
        assert_eq!((a.form.caption.as_str(), a.form.auto_lyrics, a.form.count, a.form.seeds.as_str(), a.form.effort), ("明るい", false, 3.0, "7", Effort::High));
        assert_eq!((a.form.adv.steps, a.form.adv.think, a.form.auto_length), (12.0, true, true));
        let a = read(&json!({ "task": "add_part", "source": "x", "tracks": ["drums"], "range": [1, 2.5], "duration": 30 })).unwrap();
        assert_eq!((a.form.task, a.form.range, a.source.as_deref(), a.form.apply), (Task::AddPart, Some((1.0, 2.5)), Some("x"), false));
        assert_eq!(read(&json!({ "lyrics": "[Instrumental]" })).unwrap().form.voice, Voice::None);
        for bad in [json!([]), json!({ "prompt": "x" }), json!({ "task": "x" }), json!({ "task": "cover" }), json!({ "bpm": "速い" }), json!({ "count": 99 }), json!({ "task": "extract", "source": "x" }), json!({ "range": [3, 1] }), json!({ "language": "Japanese" }), json!({ "settings": { "count": "x" } })] {
            assert!(read(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn 公式の_api_の書き方も読める() {
        let v = official(&json!({ "prompt": "pop", "lyrics": "la", "audio_duration": 60, "batch_size": 1, "thinking": true, "inference_steps": 8, "use_random_seed": false, "seed": 5, "time_signature": "4/4", "vocal_language": "en" })).unwrap();
        let f = read(&v).unwrap().form;
        assert_eq!((f.caption.as_str(), f.duration, f.count, f.seeds.as_str(), f.time.as_str(), f.adv.steps), ("pop", 60.0, 1.0, "5", "4", 8.0));
        let v = official(&json!({ "task_type": "lego", "param_obj": { "src_audio_path": "C:/a.wav", "track_name": "DRUMS", "repainting_start": 1, "repainting_end": 5 } })).unwrap();
        let a = read(&v).unwrap();
        assert_eq!((a.form.task, a.form.range, a.form.tracks.as_slice(), a.source.as_deref()), (Task::AddPart, Some((1.0, 5.0)), &["drums".to_string()][..], Some("C:/a.wav")));
    }

    #[test]
    fn 場所の書き方を元に戻せる() {
        assert_eq!(decode(&encode("C:/曲 a+b%.wav")), "C:/曲 a+b%.wav");
        assert_eq!(decode("a+b%2"), "a b%2");
    }
}
