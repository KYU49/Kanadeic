//! 設定の画面。モデルの取得、保存場所、エンジン、LoRA、言語など。

use crate::lang::{self, tr, trf};
use crate::studio::{Event, Studio};
use crate::ui::{self, Changed, Kind, Pick};
use crate::theme;
use gpui::{prelude::*, *};
use gpui_component::{
    input::{InputEvent, InputState},
    scroll::ScrollableElement,
};
use kanadeic_core::gpu::{Role, TEXTS, TIERS, text_file};
use kanadeic_core::models::{self, Kind as ModelKind};
use kanadeic_core::settings::Settings;
use kanadeic_core::train;
use std::collections::HashMap;
use std::path::PathBuf;

pub struct SettingsView {
    studio: Entity<Studio>,
    picks: HashMap<&'static str, Entity<Pick>>,
    port: Entity<InputState>,
    resync: bool,
    all_models: bool,
    show_log: bool,
    /// パソコンの中から見つけたモデルの置き場
    found: Option<Vec<PathBuf>>,
    subs: Vec<Subscription>,
}

#[derive(Clone, Copy)]
enum Dir {
    Models,
    Library,
    Adapters,
    Engine,
}

fn text<'a>(s: &'a mut Settings, key: &str) -> &'a mut String {
    match key {
        "tier" => &mut s.tier,
        "turbo" => &mut s.turbo_model,
        "sft" => &mut s.sft_model,
        "base" => &mut s.base_model,
        "lm" => &mut s.lm_model,
        "vae" => &mut s.vae_model,
        "text" => &mut s.text_model,
        "device" => &mut s.device,
        "language" => &mut s.language,
        _ => unreachable!("知らない設定: {key}"),
    }
}

impl SettingsView {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = vec![
            cx.observe(&studio, |_, _, cx| cx.notify()),
            cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| {
                if let Event::Settings = e {
                    this.resync = true;
                    cx.notify();
                }
            }),
        ];
        let auto = |v: &str| (String::new(), v.to_string());
        let mut picks = HashMap::new();
        for key in ["tier", "turbo", "sft", "base", "lm", "vae", "text", "device", "language", "vae_chunk", "score_scale"] {
            let items: Vec<(String, String)> = match key {
                "tier" => std::iter::once(auto(&tr("GPU に合わせて自動")))
                    .chain(TIERS.iter().map(|t| (t.id.to_string(), trf("{} GB 以上向け", &[&format!("{:.0}", t.min_gb)]).to_string())))
                    .collect(),
                "device" => vec![auto(&tr("自動")), ("CUDA0".into(), "CUDA0".into()), ("CUDA1".into(), "CUDA1".into()), ("Vulkan0".into(), "Vulkan0".into()), ("CPU".into(), tr("CPU(とても遅い)").to_string())],
                "language" => lang::LANGS.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
                "vae_chunk" => [("0", &*tr("自動")), ("256", "256"), ("512", "512"), ("1024", "1024"), ("2048", "2048")].map(|(a, b)| (a.to_string(), b.to_string())).to_vec(),
                "score_scale" => [("0.1", "辛口"), ("0.5", "ふつう"), ("1", "甘め")].map(|(a, b)| (a.to_string(), tr(b).to_string())).to_vec(),
                _ => vec![],
            };
            let value = studio.update(cx, |s, _| match key {
                "vae_chunk" => s.settings.vae_chunk.to_string(),
                "score_scale" => s.settings.score_scale.to_string(),
                k => text(&mut s.settings, k).clone(),
            });
            let p = cx.new(|cx| Pick::new(items, &value, false, window, cx));
            subs.push(cx.subscribe(&p, move |this: &mut Self, _, e: &Changed<String>, cx| this.changed(key, &e.0, cx)));
            picks.insert(key, p);
        }
        let port = studio.read(cx).settings.api_port.to_string();
        let port = cx.new(|cx| InputState::new(window, cx).default_value(port));
        subs.push(cx.subscribe(&port, |this: &mut Self, i, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                let v = i.read(cx).value().trim().parse::<u16>().ok().filter(|p| *p >= 1024);
                this.studio.update(cx, |s, cx| {
                    match v {
                        Some(p) if p != s.settings.api_port => {
                            s.settings.api_port = p;
                            s.save_settings();
                            s.open_api();
                        }
                        Some(_) => {}
                        None => s.say_error(tr("ポートは 1024〜65535 の数で書いてください")),
                    }
                    cx.notify();
                });
            }
        }));
        Self { studio, picks, port, resync: true, all_models: false, show_log: false, found: None, subs }
    }

    fn changed(&mut self, key: &str, v: &str, cx: &mut Context<Self>) {
        self.studio.update(cx, |s, cx| {
            match key {
                "vae_chunk" => s.settings.vae_chunk = v.parse().unwrap_or(0),
                "score_scale" => s.settings.score_scale = v.parse().unwrap_or(0.5),
                k => *text(&mut s.settings, k) = v.to_string(),
            }
            s.save_settings();
            if key == "language" {
                s.say(tr("言語は、次に開いたときにすべて切り替わります"));
            }
            cx.emit(Event::Settings);
            cx.notify();
        });
        if key == "language" {
            lang::set(v);
            let dark = self.studio.read(cx).settings.dark;
            theme::apply(dark, v, cx);
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (local, values) = {
            let local = self.studio.read(cx).local.clone();
            let values = self.studio.update(cx, |s, _| ["turbo", "sft", "base", "lm", "vae"].map(|k| (k, text(&mut s.settings, k).clone())));
            (local, values)
        };
        let (items, now) = (self.text_items(cx), self.studio.read(cx).settings.text_model.clone());
        self.picks["text"].update(cx, |p, cx| {
            p.set_items(items, window, cx);
            p.set(&now, window, cx);
        });
        for (k, v) in values {
            let items = std::iter::once((String::new(), tr("自動").to_string()))
                .chain(
                    local
                        .iter()
                        .filter(|m| match k {
                            "turbo" => m.kind == ModelKind::Dit && models::is_turbo(&m.name),
                            "sft" => m.kind == ModelKind::Dit && !models::is_turbo(&m.name),
                            "base" => m.kind == ModelKind::Dit && models::is_base(&m.name),
                            "lm" => m.kind == ModelKind::Lm,
                            _ => m.kind == ModelKind::Vae,
                        })
                        .map(|m| (m.name.clone(), m.name.trim_end_matches(".gguf").to_string())),
                )
                .collect();
            self.picks[k].update(cx, |p, cx| {
                p.set_items(items, window, cx);
                p.set(&v, window, cx);
            });
        }
    }

    /// 英訳と作詞に使う Gemma 4 の選択肢。まだ持っていない大きさも並べる。
    fn text_items(&self, cx: &Context<Self>) -> Vec<(String, String)> {
        let s = self.studio.read(cx);
        let have = |n: &str| s.local.iter().any(|m| m.name == n);
        let vram = s.gpu.as_ref().map_or(0.0, |g| g.vram_gb());
        let mut v = vec![(String::new(), trf("GPU に合わせて自動({})", &[s.tier().text]).to_string())];
        for (size, need, note) in TEXTS {
            let name = text_file(size);
            let bytes = models::catalog().iter().find(|e| e.name == name).map_or(0, |e| e.size);
            let note = if vram < *need { "この GPU に収まらず遅い" } else { note };
            let mut t = format!("Gemma 4 {size} · {} · {}", ui::bytes(bytes), tr(note));
            if have(&name) {
                t += &format!(" · {}", tr("あり"));
            }
            v.push((name, t));
        }
        // 自分で入れた、一覧に無いもの
        for m in s.local.iter().filter(|m| m.kind == ModelKind::Text && !v.iter().any(|i| i.0 == m.name)).collect::<Vec<_>>() {
            v.push((m.name.clone(), m.name.trim_end_matches(".gguf").to_string()));
        }
        let now = &s.settings.text_model;
        if !v.iter().any(|i| i.0 == *now) {
            v.push((now.clone(), std::path::Path::new(now).file_stem().map_or_else(|| now.clone(), |n| n.to_string_lossy().into_owned())));
        }
        v
    }

    /// 手元の Gemma 4 のファイルを、移さずにそのまま使う。
    fn choose_text(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| {
                    let ok = p[0].file_name().is_some_and(|n| models::kind_of(&n.to_string_lossy()) == Some(ModelKind::Text));
                    if ok {
                        this.changed("text", &p[0].to_string_lossy(), cx);
                    } else {
                        this.studio.update(cx, |s, _| s.say_error(tr("Gemma 4 の GGUF ファイルを選んでください")));
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn choose_dir(&mut self, d: Dir, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| this.set_dir(d, p[0].clone(), cx)).ok();
            }
        })
        .detach();
    }

    fn set_dir(&mut self, d: Dir, p: PathBuf, cx: &mut Context<Self>) {
        self.studio.update(cx, |s, cx| {
            match d {
                Dir::Models => s.settings.models_dir = p,
                Dir::Library => s.settings.library_dir = p,
                Dir::Adapters => s.settings.adapters_dir = p,
                Dir::Engine => s.settings.engine_dir = p,
            }
            s.save_settings();
            if let Dir::Library = d {
                s.reload_library(cx);
            }
            s.rescan(cx);
        });
    }

    /// 近くのフォルダから、モデルがもう置いてある場所を探す。
    fn search(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("この中から探す")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                let root = p[0].clone();
                let v = cx.background_executor().spawn(async move { models::find_model_dirs(&root) }).await;
                this.update(cx, |this, cx| {
                    this.found = Some(v);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn add_adapter(&mut self, files: bool, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files, directories: !files, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| {
                    this.studio.update(cx, |s, cx| {
                        let name = p[0].file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        match train::install(&p[0], &s.settings.adapters_dir, &name) {
                            Ok(n) => s.say(trf("「{}」を使えるようにしました", &[&n])),
                            Err(e) => s.say_error(format!("{e:#}")),
                        }
                        s.rescan(cx);
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    fn dir_row(&self, label: &str, path: String, d: Dir, cx: &Context<Self>) -> Div {
        let id = SharedString::from(format!("dir-{}", d as u8));
        row(label).child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(path)).child(ui::button(id, "変える", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| this.choose_dir(d, cx))))
    }

    fn render_models(&self, cx: &Context<Self>) -> Div {
        let s = self.studio.read(cx);
        let tier = s.tier();
        let (mut need, extra) = (tier.required(), tier.optional());
        // Gemma 4 は、選んだ大きさのものを必須として数える
        let chosen = &s.settings.text_model;
        if !chosen.is_empty() {
            let auto = tier.file(Role::Text);
            need.retain(|n| *n != auto);
            if models::catalog().iter().any(|e| e.name == *chosen) {
                need.push(chosen.clone());
            }
        }
        let list = s.downloads.lock().unwrap().clone();
        let busy = list.iter().any(|d| !d.finished && d.error.is_none());
        let have = |n: &str| s.local.iter().any(|m| m.name == n);
        let missing: Vec<String> = need.iter().filter(|n| !have(n)).cloned().collect();
        let size: u64 = models::catalog().iter().filter(|e| missing.contains(&e.name)).map(|e| e.size).sum();
        let gpu = match &s.gpu {
            Some(g) => trf("{}(メモリ {} GB)に合わせて選んでいます", &[&g.name, &format!("{:.0}", g.vram_gb())]),
            None => tr("GPU が見つかりません。CPU ではとても時間がかかります"),
        };
        let mut names: Vec<(String, &str)> = need.iter().map(|n| (n.clone(), "必須")).chain(extra.iter().map(|n| (n.clone(), "任意"))).collect();
        if self.all_models {
            for e in models::catalog() {
                if !names.iter().any(|n| n.0 == e.name) {
                    names.push((e.name.clone(), ""));
                }
            }
        }
        let rows = names.into_iter().enumerate().map(|(i, (name, tag))| {
            let size = models::catalog().iter().find(|e| e.name == name).map_or(0, |e| e.size);
            let d = list.iter().find(|d| d.name == name && !d.finished);
            let state: AnyElement = if have(&name) {
                div().text_size(px(12.5)).text_color(theme::accent()).child(tr("あり")).into_any_element()
            } else if let Some(d) = d {
                match &d.error {
                    Some(e) => div().max_w(px(260.)).truncate().text_size(px(12.)).text_color(theme::danger()).child(e.clone()).into_any_element(),
                    None => div().w(px(160.)).child(ui::bar(d.done as f32 / d.total.max(1) as f32)).into_any_element(),
                }
            } else {
                let n = name.clone();
                ui::button(("get", i), "取得", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| this.studio.update(cx, |s, cx| s.download(vec![n.clone()], cx)))).into_any_element()
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(34.))
                .border_b_1()
                .border_color(theme::line().opacity(0.6))
                .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(name.trim_end_matches(".gguf").to_string()))
                .child(div().w(px(110.)).child(ui::hint(tr(tag))))
                .child(div().w(px(70.)).text_right().child(ui::hint(ui::bytes(size))))
                .child(div().w(px(170.)).flex().justify_end().child(state))
        });
        section("モデル")
            .child(ui::hint(gpu))
            .child(row("GPU の大きさ").child(div().w(px(260.)).child(self.picks["tier"].clone())))
            .child(self.dir_row("モデルの場所", s.settings.models_dir.display().to_string(), Dir::Models, cx))
            .child(
                row("")
                    .child(ui::button("search-models", "持っているモデルを探す", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.search(cx))))
                    .child(ui::button("rescan", "読み直す", Kind::Quiet).on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, cx| s.rescan(cx))))),
            )
            .when_some(self.found.clone(), |d, v| {
                d.when(v.is_empty(), |d| d.child(ui::hint(tr("この中には見つかりませんでした")))).children(v.into_iter().enumerate().map(|(i, p)| {
                    let t = p.display().to_string();
                    ui::menu_item(("found", i), "folder-open", &t).on_click(cx.listener(move |this, _, _, cx| {
                        this.found = None;
                        this.set_dir(Dir::Models, p.clone(), cx);
                    }))
                }))
            })
            .child(
                row("日本語の説明と作詞")
                    .child(div().flex_1().min_w_0().child(self.picks["text"].clone()))
                    .child(ui::button("text-file", "ファイルを選ぶ", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.choose_text(cx)))),
            )
            .when(!missing.is_empty() && !busy, |d| {
                d.child(div().flex().child(ui::button("get-all", "必要なモデルをまとめて取得", Kind::Primary).on_click(cx.listener(move |this, _, _, cx| {
                    let m = missing.clone();
                    this.studio.update(cx, |s, cx| s.download(m, cx))
                }))))
                .child(ui::hint(trf("合計 {} です。途中で止めても、続きから取得できます。", &[&ui::bytes(size)])))
            })
            .when(busy, |d| {
                let (a, b) = list.iter().fold((0, 0), |t, d| (t.0 + d.done, t.1 + d.total));
                d.child(
                    row("取得中")
                        .child(div().flex_1().child(ui::bar(a as f32 / b.max(1) as f32)))
                        .child(ui::hint(format!("{} / {}", ui::bytes(a), ui::bytes(b))))
                        .child(ui::button("stop-dl", "止める", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.studio.update(cx, |s, _| s.stop_downloads())))),
                )
            })
            .child(div().flex().flex_col().children(rows))
            .child(div().flex().child(ui::chip("all-models", "ほかの大きさも見る", self.all_models).on_click(cx.listener(|this, _, _, cx| {
                this.all_models = !this.all_models;
                cx.notify();
            }))))
            .child(ui::caption("品質ごとに使うモデル"))
            .children([("turbo", "速い・標準"), ("sft", "高品質"), ("base", "パートごと"), ("lm", "設計図(LM)"), ("vae", "音声の復元(VAE)")].map(|(k, l)| row(l).child(div().w(px(360.)).child(self.picks[k].clone()))))
    }

    fn render_engine(&self, cx: &Context<Self>) -> Div {
        let s = self.studio.read(cx);
        let engine = s.settings.find_engine().map_or_else(|| tr("見つかりません").to_string(), |p| p.display().to_string());
        let log = s.engine.log_tail(200);
        section("生成エンジン")
            .child(self.dir_row("エンジンの場所", engine, Dir::Engine, cx))
            .child(row("計算する装置").child(div().w(px(260.)).child(self.picks["device"].clone())))
            .child(self.toggle("keep", "モデルを読み込んだままにする(速いがメモリを多く使う)", s.settings.keep_loaded, cx, |s, v| s.keep_loaded = v))
            .child(row("復元の区切り").child(div().w(px(120.)).child(self.picks["vae_chunk"].clone())).child(ui::hint(tr("小さいほどメモリを使いません"))))
            .child(
                row(if s.engine.is_running() { "動いています" } else { "止まっています" })
                    .child(ui::button("stop-engine", "エンジンを止めてメモリを空ける", Kind::Outline).on_click(cx.listener(|this, _, _, cx| {
                        this.studio.update(cx, |s, cx| {
                            s.engine.stop();
                            cx.notify();
                        })
                    })))
                    .child(ui::chip("show-log", "記録を見る", self.show_log).on_click(cx.listener(|this, _, _, cx| {
                        this.show_log = !this.show_log;
                        cx.notify();
                    }))),
            )
            .when(self.show_log, |d| d.child(log_box("engine-log", log)))
    }

    fn render_after(&self, cx: &Context<Self>) -> Div {
        let s = &self.studio.read(cx).settings;
        section("作るとき")
            .child(self.toggle("translate", "日本語の説明を英語に直してから渡す(頼みどおりになりやすい)", s.translate, cx, |s, v| s.translate = v))
            .child(self.toggle("auto-lrc", "歌詞の位置と曲の構成を調べる", s.auto_lrc, cx, |s, v| s.auto_lrc = v))
            .child(self.toggle("auto-score", "出来に点数を付ける", s.auto_score, cx, |s, v| s.auto_score = v))
            .child(row("点数の付け方").child(div().w(px(160.)).child(self.picks["score_scale"].clone())))
            .child(self.toggle("cd-rate", "書き出しを 44.1 kHz にする(切なら 48 kHz)", s.cd_rate, cx, |s, v| s.cd_rate = v))
            .child(self.toggle("export-json", "書き出すとき、作り方のファイル(JSON)も添える", s.export_json, cx, |s, v| s.export_json = v))
            .child(self.dir_row("曲の保存場所", s.library_dir.display().to_string(), Dir::Library, cx))
    }

    fn render_adapters(&self, cx: &Context<Self>) -> Div {
        let s = &self.studio.read(cx).settings;
        let v = train::adapters(&s.adapters_dir);
        section("LoRA")
            .child(self.dir_row("置き場所", s.adapters_dir.display().to_string(), Dir::Adapters, cx))
            .child(if v.is_empty() { ui::hint(tr("まだありません。「学習」で作るか、手持ちのものを追加できます。")) } else { ui::hint(v.join(" / ")) })
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(ui::button("add-lora-dir", "フォルダを追加", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.add_adapter(false, cx))))
                    .child(ui::button("add-lora-file", "ファイルを追加", Kind::Outline).on_click(cx.listener(|this, _, _, cx| this.add_adapter(true, cx)))),
            )
    }

    /// 外のプログラムや AI から頼むための窓口。
    fn render_api(&self, cx: &Context<Self>) -> Div {
        let s = self.studio.read(cx);
        let (on, port, open) = (s.settings.api, s.settings.api_port, s.api.is_some());
        let copy = |id: &'static str, label: &str, text: String| {
            ui::button(id, label, Kind::Outline).on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                this.studio.update(cx, |s, _| s.say(tr("写しました。貼り付けて使ってください")));
            }))
        };
        let exe = std::env::current_exe().unwrap_or_default().display().to_string();
        let config = serde_json::json!({ "mcpServers": { "kanadeic": { "command": exe, "args": ["--mcp"] } } });
        section("外部連携(API・MCP)")
            .child(ui::hint(tr("ほかのソフトや、Claude などの AI から、曲作りを頼めるようにします。Kanadeic を開いている間、このパソコンの中からだけ使えます。")))
            .child(ui::toggle("api", "依頼を受け付ける", on, cx.listener(|this, v: &bool, _, cx| {
                this.studio.update(cx, |s, cx| {
                    s.settings.api = *v;
                    s.save_settings();
                    s.open_api();
                    cx.notify();
                })
            })))
            .when(on, |d| {
                d.child(row("ポート").child(div().w(px(100.)).child(ui::input(&self.port))))
                    .child(row("API の場所").child(ui::hint(if open { format!("http://127.0.0.1:{port}/api").into() } else { tr("開けていません。ほかの番号を試してください") })))
                    .child(row("MCP の場所").child(ui::hint(format!("http://127.0.0.1:{port}/mcp"))))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(copy("copy-claude", "Claude Code に登録する命令を写す", format!("claude mcp add --transport http kanadeic http://127.0.0.1:{port}/mcp")))
                            .child(copy("copy-mcp", "MCP の設定(JSON)を写す", serde_json::to_string_pretty(&config).unwrap_or_default())),
                    )
                    .child(ui::hint(tr("JSON のほうは、Claude Desktop など、プログラムを起動してつなぐソフト用です。")))
            })
    }

    fn render_look(&self, cx: &Context<Self>) -> Div {
        let dark = self.studio.read(cx).settings.dark;
        section("画面").child(row("言語").child(div().w(px(200.)).child(self.picks["language"].clone()))).child(ui::toggle(
            "dark",
            "暗い画面にする",
            dark,
            cx.listener(|this, v: &bool, _, cx| {
                let v = *v;
                let lang = this.studio.update(cx, |s, _| {
                    s.settings.dark = v;
                    s.save_settings();
                    s.settings.language.clone()
                });
                theme::apply(v, &lang, cx);
            }),
        ))
    }

    fn toggle(&self, id: &'static str, label: &str, on: bool, cx: &Context<Self>, f: fn(&mut Settings, bool)) -> Div {
        ui::toggle(id, label, on, cx.listener(move |this, v: &bool, _, cx| {
            this.studio.update(cx, |s, cx| {
                f(&mut s.settings, *v);
                s.save_settings();
                cx.notify();
            })
        }))
    }
}

pub fn section(title: &str) -> Div {
    div().flex().flex_col().gap(px(10.)).pb(px(26.)).child(div().text_size(px(17.)).font_weight(FontWeight::BOLD).child(tr(title)))
}

pub fn row(label: &str) -> Div {
    div().flex().items_center().gap(px(10.)).min_h(px(30.)).child(div().w(px(150.)).flex_none().text_size(px(12.5)).child(tr(label)))
}

/// 記録の末尾を見せる枠。
pub fn log_box(id: &'static str, lines: Vec<String>) -> Div {
    let n = lines.len();
    div().h(px(220.)).rounded(px(6.)).bg(theme::desk()).p(px(8.)).child(
        uniform_list(id, n, move |r, _, _| r.map(|i| div().h(px(17.)).text_size(px(11.5)).whitespace_nowrap().child(lines[n - 1 - i].clone())).collect::<Vec<_>>()).size_full(),
    )
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.resync) {
            self.sync(window, cx);
        }
        debug_assert!(!self.subs.is_empty());
        div().size_full().bg(theme::panel()).child(
            div().size_full().overflow_y_scrollbar().child(
                div()
                    .max_w(px(820.))
                    .mx_auto()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .child(self.render_models(cx))
                    .child(self.render_after(cx))
                    .child(self.render_adapters(cx))
                    .child(self.render_api(cx))
                    .child(self.render_engine(cx))
                    .child(self.render_look(cx)),
            ),
        )
    }
}
