# 外部連携(API・MCP)

ほかのソフトや AI から、Kanadeic に曲作りを頼むための窓口です。

「設定」の「外部連携(API・MCP)」で「外部からの操作を受け付ける」をオンにすると、`http://127.0.0.1:17860` が開きます(番号は変えられます)。

- Kanadeic を開いている間だけ使えます。
- 同じパソコンの中からだけ使えます。ほかの機器や、開いている Web サイトからの依頼は断ります。
- API キーによる認証はありません。このパソコンで動くソフトなら、どれでも頼めます。使わないときはオフにしてください。
- 頼んだ曲は、画面で作った曲と同じ一覧に入ります。作業は 1 つずつ順番に進みます。

## AI から使う(MCP)

### Claude Code

```powershell
claude mcp add --transport http kanadeic http://127.0.0.1:17860/mcp
```

### Claude Desktop など、プログラムを起動してつなぐソフト

設定画面の「MCP の設定(JSON)をコピー」で、次の形の設定をコピーできます。

```json
{ "mcpServers": { "kanadeic": { "command": "C:\\...\\kanadeic.exe", "args": ["--mcp"] } } }
```

`--mcp` を付けて起動したものは画面を出さず、開いている Kanadeic へ取り次ぐだけです。Kanadeic 本体は先に開いておいてください。

### 使える道具

| 名前 | すること |
|---|---|
| `create_music` | 説明や歌詞から新しい曲を作る |
| `rework_song` | 手元の曲から、カバー・続き・作り直し・パートの追加や抜き出しなどをする |
| `get_job` / `cancel_job` | 作業の様子を調べる / やめる |
| `write_song` | 曲は作らず、歌詞などの下書きを書く。または整える |
| `list_songs` / `get_song` | 曲を探す / 歌詞や作り方を調べる |
| `import_audio` / `read_song` | 音のファイルを取り込む / 聴いて説明と歌詞を読み取る |
| `get_status` | 使えるモデルと LoRA、並んでいる作業を調べる |

## プログラムから使う(HTTP)

曲を 1 つ作って、MP3 で受け取る例です。

```powershell
$api = "http://127.0.0.1:17860/api"
$body = @{ description = "雨の夜の Lo-fi"; instrumental = $true; duration = 60 } | ConvertTo-Json
$job = Invoke-RestMethod "$api/jobs" -Method Post -ContentType "application/json" -Body ([Text.Encoding]::UTF8.GetBytes($body))
$done = Invoke-RestMethod "$api/jobs/$($job.job_id)?wait=600"
Invoke-WebRequest "$api/songs/$($done.songs[0].id)/audio?format=mp3" -OutFile song.mp3
```

| 窓口 | すること |
|---|---|
| `GET /health` | 動いているか |
| `GET /api/status` | 使えるモデルと LoRA、並んでいる作業 |
| `POST /api/jobs` | 曲作りを頼む。すぐに `job_id` を返す |
| `GET /api/jobs/{番号}?wait=秒` | 作業の様子。`wait` を付けると、終わるまで待つ(600 秒まで) |
| `DELETE /api/jobs/{番号}` | 作業をやめる |
| `POST /api/write` | 下書き。`description`、`lyrics`、`language`、`duration`、`what`(`all` / `description` / `lyrics`) |
| `GET /api/songs?query=言葉&limit=数` | 曲の一覧 |
| `GET /api/songs/{id}` | 曲の内容(歌詞の時刻、構成、作り方) |
| `GET /api/songs/{id}/audio?format=形式` | 音のファイル(`wav` / `flac` / `mp3` / `opus` / `m4a`) |
| `POST /api/songs` | 音の取り込み。`{"path": "C:\\..."}`、または音のファイルそのもの(`?name=曲名.wav`) |
| `POST /api/songs/{id}/read` | 聴いて説明と歌詞を読み取る。もう歌詞がある曲は `{"overwrite": true}` が要る |

作業の `state` は `waiting`(順番待ち)、`running`(作業中)、`done`(完成)、`failed`(失敗)、`cancelled`(中止)です。
困ったときは `{"error": "理由"}` を返します。終わった作業の記録は、アプリを閉じると消えます。

### 頼み方

`POST /api/jobs` と、MCP の `create_music` / `rework_song` に書ける項目です。どれも省けます(「元の曲」が要る作業の `source` などを除く)。知らない名前を書くと、間違いとして断ります。

`task`:

| 値 | すること | ほかに要るもの |
|---|---|---|
| `new`(省いたとき) | 新しく作る | |
| `cover` | 流れを保って、別の声や編成にする | `source` |
| `remix` | 大きく作り変える | `source` |
| `extend` | 続きを作ってつなげる | `source` |
| `repaint` | 選んだ範囲だけ作り直す | `source`, `range` |
| `restyle` | 雰囲気を変える | `source` |
| `complete` | 歌に伴奏を、伴奏に歌を付ける | `source`, `tracks` |
| `add_part` | 合うパートを 1 つ作る(パートだけの音になる) | `source`, `tracks` |
| `extract` | パートを 1 つ抜き出す | `source`, `tracks` |

元の曲は変わらず、結果はいつも新しい曲になります。

| 項目 | 形 | 意味 |
|---|---|---|
| `description` | 文字 | どんな曲にするか(ジャンル、楽器、雰囲気など)。日本語でよい。元の曲がある作業では、空なら元の曲の説明を使う |
| `lyrics` | 文字 | 歌詞。[Verse] や [Chorus] の見出しで構成を決められる。空なら AI が書く(元の曲がある作業では元の歌詞を使う) |
| `instrumental` | true / false | 歌なしの曲にする |
| `voice` | `any` / `female` / `male` / `duet` / `choir` | 歌声の種類 |
| `vocals_only` | true / false | 伴奏なしで、歌声だけにする |
| `language` | 文字 | 歌う言語(ja, en, zh, ko など)。空なら歌詞から判断する |
| `duration` | 数 | 長さ(秒、10〜600)。省くと、歌詞を全部歌える長さに自動で決める |
| `bpm` | 数 | テンポ。省くと自動 |
| `key` | 文字 | キー。例: C major、F# minor |
| `time_signature` | `4` / `3` / `2` / `6` | 拍子。4 = 4/4、3 = 3/4、2 = 2/4、6 = 6/8 |
| `quality` | `fast` / `standard` / `high` | 品質。high は数倍の時間がかかる |
| `count` | 整数 | 作る曲数(1〜16、既定 1) |
| `seed` | 文字 | 乱数の種。同じ依頼と種なら同じ曲になる。「12, 34」のように曲ごとに書ける |
| `negative` | 文字 | 入れたくないもの。例: 雑音、エレキギター |
| `title` | 文字 | 曲名。空なら自動で付ける |
| `references` | 並び | 雰囲気や声を寄せる音(曲の id か、音のファイルの場所)。声を似せたいときは、伴奏のない歌声を渡して quality を high にし、count を増やして選ぶ。同じ声になるとは限らない |
| `lora` | 文字 | 使う LoRA の名前(get_status で分かる) |
| `lora_strength` | 数 | LoRA の効き(0〜2、既定 1) |
| `source` | 文字 | 元の曲(曲の id か、音のファイルの場所) |
| `range` | 並び | [開始, 終了](秒)。repaint では必ず要る。restyle と add_part では、省くと曲全体 |
| `change` | 数 | 変える強さ(0〜1)。remix、restyle、repaint で使う |
| `follow_source` | 数 | 元の曲の流れに従う強さ(0〜1)。cover と remix で使う |
| `keep_source` | 数 | 元の音そのものを残す量(0〜1)。cover で使う。メロディが崩れるときは 0.1〜0.25 |
| `keep_flow` | true / false | restyle で、元の流れをよく保つ方式を使う(遅い) |
| `tracks` | 並び | パートの名前。complete は複数、add_part と extract は 1 つ: vocals, backing_vocals, drums, bass, guitar, keyboard, percussion, strings, synth, fx, brass, woodwinds |
| `extend_seconds` | 数 | extend で足す長さ(5〜240 秒) |
| `extend_before` | true / false | extend で、後ろではなく前に足す |
| `settings` | まとまり | 細かい設定。画面の「設定を保存」で書き出した JSON と同じ名前の項目を、必要な分だけ書く。例: {"adv": {"steps": 12}} |
### ACE-Step 公式の API に合わせた窓口

公式の API 用に書かれたソフトが動くように、同じ形の窓口も用意しています。
`POST /release_task`、`POST /query_result`、`POST /format_input`、`POST /create_random_sample`、`GET /v1/models`、`GET /v1/audio`。
よく使う項目だけを読み取り、ほかは無視します。`v1/audio` で受け取れるのは、一覧にある曲だけです。
