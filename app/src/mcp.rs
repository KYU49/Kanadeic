//! AI から曲作りを頼むための窓口(MCP)。HTTP の /mcp と、`kanadeic --mcp` の標準入出力で使える。

use crate::api::{FIELDS, TASKS};
use anyhow::{Result, anyhow, bail};
use kanadeic_core::settings::Settings;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};

const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const GUIDE: &str = "Kanadeic は、この PC で音楽を作るアプリです。曲作りは数十秒から数分かかります。\
create_music か rework_song で頼むと job_id が返るので、get_job に wait_seconds(50 まで)を付けて、state が done になるまで聞いてください。\
できた曲の file が、音のファイルの場所です。歌詞を先に見せて相談したいときは write_song を使います。";

/// 道具の一覧。
fn tools() -> Value {
    let field = |(_, kind, about): &(&str, &str, &str)| {
        let kind = kind.trim_end_matches('*');
        let (kind, choices) = kind.split_once(':').unwrap_or((kind, ""));
        let mut v = json!({ "type": kind, "description": about });
        if !choices.is_empty() {
            v["enum"] = choices.split(',').collect::<Vec<_>>().into();
        }
        v
    };
    let making = |rework: bool| -> Map<String, Value> {
        FIELDS
            .iter()
            .filter(|f| rework || !f.1.ends_with('*'))
            .map(|f| {
                let mut v = field(f);
                match f.0 {
                    "range" => v["items"] = json!({ "type": "number" }),
                    _ if v["type"] == "array" => v["items"] = json!({ "type": "string" }),
                    _ => {}
                }
                (f.0.to_string(), v)
            })
            .collect()
    };
    let mut rework = making(true);
    rework.insert(
        "task".into(),
        json!({
            "type": "string", "enum": TASKS[1..].iter().map(|t| t.0).collect::<Vec<_>>(),
            "description": "cover: 流れを保って別の声や編成にする / remix: 大きく作り変える / extend: 続きを作ってつなげる / repaint: range の間だけ歌詞を変えて作り直す / restyle: 雰囲気を変える / complete: 歌に伴奏を、伴奏に歌を付ける / add_part: 合うパートを 1 つ作る(パートだけの音になる) / extract: パートを 1 つ抜き出す",
        }),
    );
    let text = |d: &str| json!({ "type": "string", "description": d });
    let wait = json!({ "type": "number", "description": "終わるまで待つ秒数。長く待つと相手側で打ち切られることがあるので、50 までにする" });
    let job = json!({ "type": "integer", "description": "作業の番号" });
    let t = |name: &str, about: &str, props: Value, required: &[&str], safe: bool| {
        json!({
            "name": name, "description": about,
            "inputSchema": { "type": "object", "properties": props, "required": required, "additionalProperties": false },
            "annotations": { "readOnlyHint": safe, "destructiveHint": false, "openWorldHint": false },
        })
    };
    json!([
        t("create_music", "説明や歌詞から新しい曲を作る。すぐに job_id を返す。", Value::Object(making(false)), &[], false),
        t("rework_song", "手元の曲や音のファイルをもとに、カバー・続き・作り直し・パートの追加や抜き出しなどをする。元の曲は変わらず、新しい曲ができる。すぐに job_id を返す。", Value::Object(rework), &["task", "source"], false),
        t("get_job", "作業の進み具合と、できた曲を調べる。state は waiting / running / done / failed / cancelled。", json!({ "job_id": job, "wait_seconds": wait }), &["job_id"], true),
        t("cancel_job", "作業をやめる。", json!({ "job_id": job }), &["job_id"], false),
        t("write_song", "曲は作らず、説明から歌詞・テンポなどの下書きを書く。または、書いた説明や歌詞を整える。", json!({
            "description": text("どんな曲か"), "lyrics": text("整えたい歌詞"), "language": text("歌う言語(ja, en, zh, ko など)"),
            "duration": { "type": "number", "description": "曲の長さの目安(秒)" },
            "what": { "type": "string", "enum": ["all", "description", "lyrics"], "description": "all: 歌詞から書く / description: 説明を詳しくする / lyrics: 歌詞を整える" },
            "wait_seconds": wait,
        }), &[], false),
        t("list_songs", "手元の曲を新しい順に並べる。題名・説明・歌詞から探せる。", json!({ "query": text("探す言葉"), "limit": { "type": "integer", "description": "数(既定 20)" } }), &[], true),
        t("get_song", "曲の歌詞・歌詞の時刻・構成・作り方を調べる。", json!({ "song_id": text("曲の id") }), &["song_id"], true),
        t("read_song", "取り込んだ曲を聴いて、説明・歌詞・テンポなどを読み取り、その曲に書き込む。歌詞は聴き間違いが多い。すぐに job_id を返す。", json!({
            "song_id": text("曲の id"), "overwrite": { "type": "boolean", "description": "すでにある説明と歌詞を上書きしてよい。使う人に確かめてから true にする" },
        }), &["song_id"], false),
        t("import_audio", "音のファイルを一覧に取り込む。", json!({ "path": text("音のファイルの場所(C:\\ から始まる形)") }), &["path"], false),
        t("get_status", "使えるモデルと LoRA、並んでいる作業を調べる。", json!({}), &[], true),
    ])
}

/// 1 通(またはひとまとまり)の問い合わせに答える。返事が要らないものは None。
pub fn handle(v: &Value, call: &dyn Fn(&str, &Value) -> Result<Value>) -> Option<Value> {
    if let Some(a) = v.as_array() {
        let out: Vec<Value> = a.iter().filter_map(|v| handle(v, call)).collect();
        return (!out.is_empty()).then(|| out.into());
    }
    let id = v.get("id")?.clone();
    let p = &v["params"];
    let r = match v["method"].as_str().unwrap_or("") {
        "initialize" => {
            let ask = p["protocolVersion"].as_str().unwrap_or("");
            json!({
                "protocolVersion": VERSIONS.iter().find(|x| **x == ask).unwrap_or(&VERSIONS[0]),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "kanadeic", "title": "Kanadeic", "version": env!("CARGO_PKG_VERSION") },
                "instructions": GUIDE,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let empty = json!({});
            let args = p.get("arguments").filter(|a| !a.is_null()).unwrap_or(&empty);
            match call(p["name"].as_str().unwrap_or(""), args) {
                Ok(v) => json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }], "structuredContent": v, "isError": false }),
                // 道具のしくじりは、AI が読んで直せるように中身として返す
                Err(e) => json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true }),
            }
        }
        m => return Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("知らない頼みです: {m}") } })),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": r }))
}

/// 開いているアプリに、道具の仕事を取り次ぐ。
fn relay(name: &str, args: &Value) -> Result<Value> {
    let s = Settings::load();
    let http: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).proxy(None).build().into();
    let ask = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
    let mut res = http
        .post(format!("http://127.0.0.1:{}/mcp", s.api_port))
        .content_type("application/json")
        .send(ask.to_string())
        .map_err(|_| anyhow!("Kanadeic につながりません。Kanadeic を開き、「設定」の「外部連携」で窓口を開いてください"))?;
    let v: Value = serde_json::from_str(&res.body_mut().read_to_string()?)?;
    let r = &v["result"];
    if r["isError"] == false {
        return Ok(r["structuredContent"].clone());
    }
    bail!("{}", r["content"][0]["text"].as_str().unwrap_or("Kanadeic の返事を読めません"))
}

/// 標準入出力でやり取りする(1 行に 1 通)。相手が閉じるまで続ける。
pub fn stdio() -> Result<()> {
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let r = match serde_json::from_str(&line) {
            Ok(v) => handle(&v, &relay),
            Err(e) => Some(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": e.to_string() } })),
        };
        if let Some(r) = r {
            writeln!(out, "{r}")?;
            out.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 決まりどおりに答える() {
        let call = |n: &str, a: &Value| if n == "ok" { Ok(a.clone()) } else { bail!("だめ") };
        let ask = |m: &str, p: Value| handle(&json!({ "jsonrpc": "2.0", "id": 3, "method": m, "params": p }), &call).unwrap();
        assert_eq!(ask("initialize", json!({ "protocolVersion": "2025-03-26" }))["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(ask("initialize", json!({ "protocolVersion": "1999" }))["result"]["protocolVersion"], VERSIONS[0]);
        assert_eq!(ask("tools/call", json!({ "name": "ok", "arguments": { "a": 1 } }))["result"]["structuredContent"]["a"], 1);
        assert_eq!(ask("tools/call", json!({ "name": "x" }))["result"]["isError"], true);
        assert_eq!(ask("x", json!({}))["error"]["code"], -32601);
        assert!(handle(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), &call).is_none());
        let t = ask("tools/list", json!({}));
        let t = t["result"]["tools"].as_array().unwrap();
        assert!(t.len() == 10 && t.iter().all(|t| t["inputSchema"]["type"] == "object"));
        assert!(t[0]["inputSchema"]["properties"].get("source").is_none() && t[1]["inputSchema"]["properties"]["range"]["items"]["type"] == "number");
    }
}
