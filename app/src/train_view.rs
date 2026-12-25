//! 学習の画面。手持ちの曲から LoRA / LoKr を作る。

use crate::lang::{tr, trf};
use crate::settings_view::{log_box, row, section};
use crate::studio::{Event, Studio, Work};
use crate::ui::{self, Changed, Kind, Num, NumSpec, Pick, spec};
use crate::{ime, theme};
use gpui::{prelude::*, *};
use gpui_component::{
    Sizable,
    input::{InputEvent, InputState, Textarea, TextareaState},
    scroll::ScrollableElement,
};
use kanadeic_core::settings;
use kanadeic_core::train::{self, Dataset, Params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    data: Dataset,
    params: Params,
    reuse: bool,
    /// 説明だけを付け、BPM・キー・拍子は付けない
    skip_metas: bool,
}

pub struct TrainView {
    studio: Entity<Studio>,
    s: Saved,
    nums: HashMap<&'static str, Entity<Num>>,
    inputs: HashMap<&'static str, Entity<InputState>>,
    areas: HashMap<&'static str, Entity<TextareaState>>,
    picks: HashMap<&'static str, Entity<Pick>>,
    at: Option<usize>,
    resync: bool,
    more: bool,
    was_running: bool,
    subs: Vec<Subscription>,
}

const NUMS: &[(&str, NumSpec)] = &[
    ("epochs", spec("繰り返す回数", (1., 1000.), 1.)),
    ("rank", spec("Rank", (4., 256.), 4.)),
    ("alpha", spec("Alpha", (4., 512.), 4.)),
    ("dropout", spec("Dropout", (0., 0.5), 0.05)),
    ("lr", spec("学習率(×0.0001)", (0.1, 50.), 0.1)),
    ("batch", spec("バッチ", (1., 8.), 1.)),
    ("accumulation", spec("勾配の蓄積", (1., 16.), 1.)),
    ("warmup", spec("ウォームアップ", (0., 1000.), 10.)),
    ("decay", spec("重みの減衰", (0., 0.1), 0.01)),
    ("grad", spec("勾配の上限", (0.1, 5.), 0.1)),
    ("save", spec("途中保存の間隔", (1., 200.), 1.)),
    ("seed", spec("seed", (0., 9999.), 1.)),
    ("cfg", spec("CFG を外す割合", (0., 0.5), 0.05)),
    ("max", spec("1 曲の上限", (30., 600.), 10.).unit("秒")),
    ("shift", spec("シフト", (0., 5.), 0.1).zero("自動")),
    ("factor", spec("LoKr の分け方", (-1., 32.), 1.).zero("自動")),
    ("genre", spec("ジャンルを使う割合", (0., 100.), 5.).unit("%")),
];

/// 数値の欄の意味。
fn about(key: &str) -> &'static str {
    match key {
        "epochs" => "全部の曲を何回くり返して覚えさせるか。少ないと効きが弱く、多すぎると教材にそっくりな曲しか作れなくなります。10 曲までなら 200〜500 回、50 曲までなら 100〜200 回が目安です",
        "lr" => "1 回に覚える量。大きいと早く覚えますが、音が崩れやすくなります。ふつうは 1 のままで大丈夫です",
        "rank" => "覚えられる量(LoRA の大きさ)。試すだけなら 16、ふつうは 32〜64、曲が多ければ 128。大きいほど GPU のメモリを使います",
        "save" => "この回数ごとに、途中の状態を残します。覚えすぎたときは、手前の状態を LoRA として取り出せます",
        "alpha" => "覚えた内容の効きの強さ。Rank の 2 倍がふつうです",
        "dropout" => "ときどき一部を休ませて、丸暗記を防ぎます",
        "batch" => "一度に学ぶ曲数。増やすと GPU のメモリを多く使います。16 GB なら 1 にします",
        "accumulation" => "何回分の学びをまとめて反映するか。増やすと安定しますが、反映の回数は減ります",
        "warmup" => "始めの何歩かけて、学習率を少しずつ上げるか",
        "decay" => "覚えた数値が大きくなりすぎないように抑える力",
        "grad" => "1 回に変えてよい量の上限。学習が急に乱れるのを防ぎます",
        "cfg" => "ときどき説明を隠して学ばせる割合。説明への従いやすさを保ちます",
        "max" => "これより長い曲は、先頭からここまでを使います。短くするとメモリを節約できます",
        "seed" => "同じ値なら、同じ順番で学びます",
        "shift" => "できた LoRA に記録として残す値です。今の公式の学習では、変えても結果は変わりません。自動なら turbo は 3、ほかは 1 です",
        "factor" => "行列の分け方。小さいほど覚えられる量が増え、ファイルも大きくなります",
        "genre" => "この割合の曲は、説明の代わりに「ジャンル」の言葉で学ばせます。ふつうは 0 にします",
        _ => "",
    }
}

impl TrainView {
    pub fn new(studio: Entity<Studio>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut s: Saved = serde_json::from_value(studio.read(cx).settings.train.clone()).unwrap_or_default();
        if s.data.metadata.name.is_empty() {
            s.data.metadata.name = "my-style".into();
        }
        let mut subs = vec![
            cx.observe(&studio, |this: &mut Self, st, cx| {
                // 学習が終わったら、できた LoRA をすぐ選べるようにする
                let run = st.read(cx).trainer.status().running;
                if this.was_running && !run {
                    st.update(cx, |s, cx| s.rescan(cx));
                }
                this.was_running = run;
                cx.notify();
            }),
            cx.subscribe(&studio, |this: &mut Self, _, e: &Event, cx| {
                if let Event::Labeled(i, s) = e
                    && let Some(o) = this.s.data.samples.get_mut(*i).filter(|o| o.audio_path == s.audio_path)
                {
                    *o = (**s).clone();
                    this.resync = true;
                    this.touched(cx);
                }
            }),
        ];
        let mut nums = HashMap::new();
        for (key, p) in NUMS {
            let p = NumSpec { label: p.label, unit: p.unit, zero: p.zero, range: p.range, step: p.step };
            let v = get(&s, key);
            let n = cx.new(|cx| Num::new(p, v, window, cx));
            subs.push(cx.subscribe(&n, move |this: &mut Self, _, e: &Changed<f32>, cx| {
                put(&mut this.s, key, e.0);
                this.touched(cx);
            }));
            nums.insert(*key, n);
        }
        let mut inputs = HashMap::new();
        for key in ["name", "tag", "genre", "key", "time", "bpm", "language", "resume"] {
            let i = cx.new(|cx| InputState::new(window, cx));
            subs.push(cx.subscribe(&i, move |this: &mut Self, i, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    let t = i.read(cx).value().to_string();
                    if this.text(key) != t {
                        this.set_text(key, t);
                        this.touched(cx);
                    }
                }
            }));
            inputs.insert(key, i);
        }
        let mut areas = HashMap::new();
        for key in ["caption", "lyrics"] {
            let a = cx.new(|cx| TextareaState::new(window, cx).auto_grow(3, 10));
            subs.push(cx.subscribe(&a, move |this: &mut Self, i, e: &InputEvent, cx| {
                if let InputEvent::Change = e {
                    let t = i.read(cx).value().to_string();
                    if this.text(key) != t {
                        this.set_text(key, t);
                        this.touched(cx);
                    }
                }
            }));
            areas.insert(key, a);
        }
        let mut picks = HashMap::new();
        let same = |v: &[&str]| v.iter().map(|s| (s.to_string(), s.to_string())).collect::<Vec<_>>();
        for (key, items) in [
            ("variant", same(&["turbo", "base", "sft", "xl_turbo", "xl_base", "xl_sft"])),
            ("optimizer", same(&["adamw", "adamw8bit", "adafactor", "prodigy"])),
            ("scheduler", same(&["cosine", "cosine_restarts", "linear", "constant", "constant_with_warmup"])),
            ("position", [("prepend", "説明の前"), ("append", "説明の後ろ"), ("replace", "説明の代わり")].map(|(a, b)| (a.to_string(), tr(b).to_string())).to_vec()),
        ] {
            let v = pick_ref(&mut s, key).clone();
            let p = cx.new(|cx| Pick::new(items, &v, false, window, cx));
            subs.push(cx.subscribe(&p, move |this: &mut Self, _, e: &Changed<String>, cx| {
                *pick_ref(&mut this.s, key) = e.0.clone();
                this.touched(cx);
            }));
            picks.insert(key, p);
        }
        Self { studio, s, nums, inputs, areas, picks, at: None, resync: true, more: false, was_running: false, subs }
    }

    fn touched(&mut self, cx: &mut Context<Self>) {
        let v = serde_json::to_value(&self.s).unwrap_or_default();
        self.studio.update(cx, |s, _| {
            s.settings.train = v;
            s.save_settings();
        });
        cx.notify();
    }

    fn text(&self, key: &str) -> String {
        let m = &self.s.data.metadata;
        let x = self.at.and_then(|i| self.s.data.samples.get(i));
        match key {
            "name" => m.name.clone(),
            "tag" => m.custom_tag.clone(),
            "resume" => self.s.params.resume.clone(),
            _ => x.map_or_else(String::new, |x| match key {
                "caption" => x.caption.clone(),
                "lyrics" => x.lyrics.clone(),
                "genre" => x.genre.clone(),
                "key" => x.keyscale.clone(),
                "time" => x.timesignature.clone(),
                "language" => x.language.clone(),
                _ => x.bpm.map(|b| b.to_string()).unwrap_or_default(),
            }),
        }
    }

    fn set_text(&mut self, key: &str, t: String) {
        let m = &mut self.s.data.metadata;
        match key {
            "name" => m.name = t,
            "tag" => m.custom_tag = t,
            "resume" => self.s.params.resume = t,
            _ => {
                let Some(x) = self.at.and_then(|i| self.s.data.samples.get_mut(i)) else { return };
                match key {
                    "caption" => x.caption = t,
                    "lyrics" => {
                        x.formatted_lyrics.clear();
                        x.lyrics = t;
                    }
                    "genre" => x.genre = t,
                    "key" => x.keyscale = t,
                    "time" => x.timesignature = t,
                    "language" => x.language = t,
                    _ => x.bpm = t.trim().parse().ok(),
                }
                x.labeled = true;
            }
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (k, i) in &self.inputs {
            let v = self.text(k);
            i.update(cx, |i, cx| {
                if i.value() != v {
                    i.set_value(v, window, cx)
                }
            });
        }
        for (k, i) in &self.areas {
            let v = self.text(k);
            i.update(cx, |i, cx| {
                if i.value() != v {
                    i.set_value(v, window, cx)
                }
            });
        }
        for (k, n) in &self.nums {
            let v = get(&self.s, k);
            n.update(cx, |n, cx| n.set(v, window, cx));
        }
        for (k, p) in &self.picks {
            let v = pick_ref(&mut self.s, k).clone();
            p.update(cx, |p, cx| p.set(&v, window, cx));
        }
    }

    fn say(&self, r: anyhow::Result<()>, cx: &mut Context<Self>) {
        if let Err(e) = r {
            self.studio.update(cx, |s, cx| {
                s.say_error(tr(&format!("{e:#}")));
                cx.notify();
            });
        }
    }

    fn scan(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some(tr("曲の入ったフォルダ")) });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| {
                    let r = this.s.data.scan(&p[0]);
                    this.studio.update(cx, |s, _| match r {
                        Ok(n) => s.say(trf("{} 曲を加えました", &[&n.to_string()])),
                        Err(e) => s.say_error(format!("{e:#}")),
                    });
                    this.touched(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// 一覧でお気に入りにした曲を、そのまま教材にする。
    fn add_favorites(&mut self, cx: &mut Context<Self>) {
        let (lib, songs) = {
            let s = self.studio.read(cx);
            (s.library(), s.songs.iter().filter(|s| s.favorite).cloned().collect::<Vec<_>>())
        };
        for s in songs {
            let path = lib.audio_path(&s.id).display().to_string();
            if self.s.data.samples.iter().any(|x| x.audio_path == path) {
                continue;
            }
            let r = &s.request;
            self.s.data.samples.push(train::Sample {
                filename: s.title.clone(),
                audio_path: path,
                caption: r.caption.clone(),
                lyrics: r.lyrics.clone(),
                bpm: (r.bpm > 0).then_some(r.bpm),
                keyscale: r.keyscale.clone(),
                timesignature: r.timesignature.clone(),
                duration: s.duration as u32,
                language: if r.vocal_language.is_empty() { "unknown".into() } else { r.vocal_language.clone() },
                is_instrumental: s.is_instrumental(),
                labeled: true,
                ..Default::default()
            });
        }
        self.touched(cx);
    }

    fn label(&mut self, all: bool, cx: &mut Context<Self>) {
        let samples: Vec<_> = self.s.data.samples.iter().cloned().enumerate().filter(|(_, s)| all || !s.labeled).collect();
        if samples.is_empty() {
            return;
        }
        let metas = !self.s.skip_metas;
        let m = self.studio.read(cx).models();
        match m.reader() {
            Ok(req) => self.studio.update(cx, |s, cx| s.submit(tr("曲の説明を付ける"), Work::Label { samples, models: Box::new(req), metas }, cx)),
            Err(e) => self.say(Err(e), cx),
        }
    }

    fn save_json(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_new_path(&settings::home(), Some(&format!("{}.json", self.s.data.metadata.name)));
        let d = self.s.data.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| {
                    let r = d.save(&p);
                    this.say(r, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    fn load_json(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| match Dataset::load(&p[0]) {
                    Ok(d) => {
                        this.s.data = d;
                        this.at = None;
                        this.resync = true;
                        this.touched(cx);
                    }
                    Err(e) => this.say(Err(e), cx),
                })
                .ok();
            }
        })
        .detach();
    }

    fn choose_root(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: false, directories: true, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(p))) = rx.await {
                this.update(cx, |this, cx| {
                    this.studio.update(cx, |s, cx| {
                        s.settings.trainer_dir = p[0].clone();
                        s.save_settings();
                        cx.notify();
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.studio.read(cx).jobs.is_empty() {
            return self.say(Err(anyhow::anyhow!("曲を作り終わってから始めてください")), cx);
        }
        let s = self.studio.read(cx);
        // 学習は GPU のメモリを使い切るので、生成エンジンは止めておく
        s.engine.stop();
        let (root, adapters) = (s.settings.trainer_dir.clone(), s.settings.adapters_dir.clone());
        let r = s.trainer.start(root, settings::config_dir().join("training"), adapters, self.s.data.clone(), self.s.params.clone(), self.s.reuse);
        self.say(r, cx);
        cx.notify();
    }

    fn render_data(&self, cx: &Context<Self>) -> Div {
        let d = &self.s.data;
        let todo = d.samples.iter().filter(|s| !s.labeled).count();
        section("1. 教材にする曲")
            .child(ui::hint(tr("まねしたい雰囲気や声の曲を 5〜30 曲ほど用意します。自分に使う権利がある曲だけにしてください。")))
            .child(ui::hint(tr("曲と同じ名前の .lyrics.txt(歌詞)や .caption.txt(説明)を並べておくと、一緒に読み込みます。曲の名前を押すと、中身を直せます。")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(ui::button("scan", "フォルダから加える", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.scan(cx))))
                    .child(ui::button("favs", "お気に入りの曲を加える", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.add_favorites(cx))))
                    .child(ui::button("load-set", "読み込む", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.load_json(cx))))
                    .child(ui::button("save-set", "保存", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.save_json(cx))))
                    .child(ui::button("clear-set", "空にする", Kind::Quiet).on_click(cx.listener(|s, _, _, cx| {
                        s.s.data.samples.clear();
                        s.at = None;
                        s.resync = true;
                        s.touched(cx);
                    }))),
            )
            .child(div().flex().flex_col().children(d.samples.iter().enumerate().map(|(i, s)| {
                let on = self.at == Some(i);
                div()
                    .id(("sample", i))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(32.))
                    .px(px(8.))
                    .border_b_1()
                    .border_color(theme::line().opacity(0.6))
                    .cursor_pointer()
                    .map(|d| if on { d.bg(theme::picked()) } else { d.hover(|s| s.bg(theme::hover())) })
                    .child(div().w(px(240.)).truncate().text_size(px(12.5)).child(s.filename.clone()))
                    .child(div().flex_1().min_w_0().child(ui::hint(if s.labeled { s.caption.clone().into() } else { tr("まだ説明がありません") }).truncate()))
                    .child(ui::icon_button(("drop", i), "x", "外す").on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.s.data.samples.remove(i);
                        this.at = None;
                        this.resync = true;
                        this.touched(cx);
                    })))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.at = (this.at != Some(i)).then_some(i);
                        this.resync = true;
                        cx.notify();
                    }))
            })))
            .when(!d.samples.is_empty(), |x| {
                x.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ui::button("label", "説明を自動で付ける", Kind::Primary).on_click(cx.listener(|s, _, _, cx| s.label(false, cx))))
                        .child(ui::button("relabel", "すべて付け直す", Kind::Quiet).on_click(cx.listener(|s, _, _, cx| s.label(true, cx))))
                        .child(ui::hint(trf("{} 曲のうち {} 曲に、まだ説明がありません", &[&d.samples.len().to_string(), &todo.to_string()]))),
                )
                .child(ui::hint(tr("説明と歌詞は、AI が曲を聴いて書きます。歌詞は聴き間違いが多いので、始める前に目を通して直してください。")))
                .child(ui::toggle("skip-metas", "BPM・キー・拍子は付けない", self.s.skip_metas, cx.listener(|this, v: &bool, _, cx| {
                    this.s.skip_metas = *v;
                    this.touched(cx);
                })))
                .child(ui::toggle("all-inst", "すべて歌なしの曲", d.samples.iter().all(|s| s.is_instrumental), cx.listener(|this, v: &bool, _, cx| {
                    this.s.data.samples.iter_mut().for_each(|s| s.is_instrumental = *v);
                    this.touched(cx);
                })))
            })
            .when(self.at.is_some(), |x| x.child(self.render_sample(cx)))
    }

    fn render_sample(&self, cx: &Context<Self>) -> Div {
        let inst = self.at.and_then(|i| self.s.data.samples.get(i)).is_some_and(|s| s.is_instrumental);
        let t = |k: &str| div().flex_1().child(ui::input(&self.inputs[k]));
        // 0 = 全体の割合に従う、1 = 必ず説明、2 = 必ずジャンル
        let prompt = match self.at.and_then(|i| self.s.data.samples.get(i)).and_then(|s| s.prompt_override.as_deref()) {
            Some("caption") => 1,
            Some("genre") => 2,
            _ => 0,
        };
        let me = cx.entity().downgrade();
        let area = |k: &str| ime::field(&self.areas[k], Textarea::new(&self.areas[k]).small());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(theme::desk())
            .child(ui::field("説明", area("caption")))
            .child(ui::field("歌詞", area("lyrics")))
            .child(row("ジャンル").child(t("genre")))
            .child(row("BPM / キー / 拍子").child(t("bpm")).child(t("key")).child(t("time")))
            .child(row("言語").child(t("language")))
            .child(row("学習に使う文").child(div().w(px(320.)).child(ui::segments("prompt", &[(0, "割合に従う"), (1, "説明"), (2, "ジャンル")], prompt, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    if let Some(s) = this.at.and_then(|i| this.s.data.samples.get_mut(i)) {
                        s.prompt_override = [None, Some("caption"), Some("genre")][v].map(Into::into);
                    }
                    this.touched(cx);
                })
                .ok();
            }))))
            .child(ui::toggle("inst", "歌なしの曲", inst, cx.listener(|this, v: &bool, _, cx| {
                if let Some(s) = this.at.and_then(|i| this.s.data.samples.get_mut(i)) {
                    s.is_instrumental = *v;
                }
                this.touched(cx);
            })))
    }

    fn render_params(&self, cx: &Context<Self>) -> Div {
        let me = cx.entity().downgrade();
        let p = &self.s.params;
        let num = |k: &str| div().flex().flex_col().child(self.nums[k].clone()).child(ui::hint(tr(about(k))).pl(px(106.)));
        let nums = |k: &[&str]| k.iter().map(|k| num(k)).collect::<Vec<_>>();
        let on = |id: &'static str, label: &str, v: bool, f: fn(&mut Saved, bool)| {
            ui::toggle(id, label, v, cx.listener(move |this, v: &bool, _, cx| {
                f(&mut this.s, *v);
                this.touched(cx);
            }))
        };
        section("2. 学習のしかた")
            .child(row("名前").child(div().w(px(260.)).child(ui::input(&self.inputs["name"]))))
            .child(row("合言葉").child(div().w(px(260.)).child(ui::input(&self.inputs["tag"]))).child(ui::hint(tr("作るときの説明に入れると、効きが強くなる言葉です"))))
            .child(row("元にするモデル").child(div().w(px(160.)).child(self.picks["variant"].clone())).child(ui::hint(tr("作った LoRA は、同じ大きさ(XL か無印か)のモデルでだけ使えます"))))
            .child(row("種類").child(div().w(px(200.)).child(ui::segments("kind", &[(false, "LoRA"), (true, "LoKr")], p.lokr, move |v, _, cx| {
                me.update(cx, |this, cx| {
                    this.s.params.lokr = v;
                    this.touched(cx);
                })
                .ok();
            }))).child(ui::hint(tr("迷ったら LoRA。LoKr は少ない回数で覚えやすい、試験的な方式です"))))
            .children(nums(&["epochs", "lr", "rank", "save"]))
            .child(div().flex().child(ui::chip("more", "くわしい設定", self.more).on_click(cx.listener(|this, _, _, cx| {
                this.more = !this.more;
                cx.notify();
            }))))
            .when(self.more, |d| {
                d.children(nums(&["alpha", "dropout", "batch", "accumulation", "warmup", "decay", "grad", "cfg", "max", "seed", "genre", "shift"]))
                    .child(row("最適化").child(div().w(px(200.)).child(self.picks["optimizer"].clone())).child(ui::hint(tr("adamw8bit はメモリを節約します。prodigy は学習率を自分で決めます(上の学習率は使いません)"))))
                    .child(row("学習率の変え方").child(div().w(px(200.)).child(self.picks["scheduler"].clone())))
                    .child(row("合言葉の入れ方").child(div().w(px(200.)).child(self.picks["position"].clone())))
                    .child(row("途中から続ける").child(div().flex_1().child(ui::input(&self.inputs["resume"]))))
                    .child(on("ckpting", "メモリを節約する(少し遅い)", p.checkpointing, |s, v| s.params.checkpointing = v))
                    .child(on("offload", "使わない部品をメインメモリへ移す", p.offload, |s, v| s.params.offload = v))
                    .child(on("reuse", "前回変換した教材を使い回す", self.s.reuse, |s, v| s.reuse = v))
                    .when(p.lokr, |d| {
                        d.child(num("factor"))
                            .child(on("source", "教材を LoKr 用に変換する", p.lokr_source, |s, v| s.params.lokr_source = v))
                            .child(ui::hint(tr("公式の「Preprocess For: LoKr」と同じ変換です。曲の音そのものも手がかりに入れて学ばせます。切ると LoRA と同じ変換になります")))
                            .child(on("both", "両方の行列を分ける", p.lokr_decompose_both, |s, v| s.params.lokr_decompose_both = v))
                            .child(on("tucker", "Tucker 分解", p.lokr_tucker, |s, v| s.params.lokr_tucker = v))
                            .child(on("scalar", "Scalar を使う", p.lokr_scalar, |s, v| s.params.lokr_scalar = v))
                            .child(on("dora", "DoRA", p.lokr_dora, |s, v| s.params.lokr_dora = v))
                    })
            })
    }

    /// 途中保存を LoRA として、作るときに選べる場所へ写す。
    fn take_out(&mut self, from: &std::path::Path, cx: &mut Context<Self>) {
        let name = kanadeic_core::export::safe_name(&self.s.data.metadata.name);
        let name = train::checkpoint_info(from).map_or(name.clone(), |(e, _)| format!("{name}-epoch{e}"));
        let r = train::install(from, &self.studio.read(cx).settings.adapters_dir, &name);
        self.studio.update(cx, |s, cx| match r {
            Ok(n) => {
                s.say(trf("左の欄の「LoRA」で「{}」を選べるようにしました", &[&n]));
                s.rescan(cx);
            }
            Err(e) => s.say_error(tr(&format!("{e:#}"))),
        });
    }

    /// 途中保存の一覧。
    fn render_saves(&self, cx: &Context<Self>) -> Div {
        let list = train::checkpoints(&settings::config_dir().join("training"), &self.s.data.metadata.name);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .when(!list.is_empty(), |d| {
                d.pt(px(10.)).child(ui::caption("途中保存")).child(ui::hint(tr("学習の途中の状態です。最後まで学んだものが教材に似すぎるときは、手前のものを取り出して試してください")))
            })
            .children(list.into_iter().enumerate().map(|(i, c)| {
                let text = match train::checkpoint_info(&c) {
                    Some((e, l)) => trf("{} 回目(誤差 {})", &[&e.to_string(), &format!("{l:.4}")]),
                    None => c.file_name().unwrap_or_default().to_string_lossy().to_string().into(),
                };
                let on = self.s.params.resume == t_of(&c);
                let (a, b) = (c.clone(), c);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(32.))
                    .border_b_1()
                    .border_color(theme::line().opacity(0.6))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(text))
                    .child(ui::button(("take", i), "LoRA として取り出す", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| this.take_out(&a, cx))))
                    .child(ui::button(("resume", i), if on { "ここから続ける ✓" } else { "ここから続ける" }, Kind::Quiet).on_click(cx.listener(move |this, _, _, cx| {
                        this.s.params.resume = if on { String::new() } else { t_of(&b) };
                        this.resync = true;
                        this.touched(cx);
                    })))
            }))
    }

    /// 学習で何ができるか。
    fn render_intro(&self) -> Div {
        let step = |n: &str, t: &str| div().flex().gap(px(8.)).child(div().w(px(16.)).flex_none().text_color(theme::accent()).font_weight(FontWeight::BOLD).child(n.to_string())).child(div().flex_1().min_w_0().child(ui::hint(tr(t))));
        section("学習でできること")
            .child(div().text_size(px(13.)).line_height(px(21.)).child(tr("手持ちの曲の「らしさ」(曲調、楽器の鳴らし方、歌い方など)を AI に覚えさせ、「LoRA」という小さな追加データにします。左の欄で LoRA を選ぶと、そのらしさを帯びた新しい曲を作れます。元のモデルは書き換えません。")))
            .child(step("1", "覚えさせたい曲を集め、説明と歌詞を付けます。"))
            .child(step("2", "名前とくり返す回数を決めます。ほかはそのままで構いません。"))
            .child(step("3", "学習を始めます。時間は「曲数 × 回数」に比例します。その間、曲は作れません。"))
            .child(step("4", "左の欄の「LoRA(学習した個性)」で選び、効きの強さを変えながら曲を作ります。"))
    }

    fn render_run(&self, cx: &Context<Self>) -> Div {
        let s = self.studio.read(cx);
        let root = s.settings.trainer_dir.clone();
        let st = s.trainer.status();
        let ready = train::is_ready(&root);
        let weights = train::has_checkpoint(&root, &self.s.params.variant);
        let (r1, r2) = (root.clone(), root.clone());
        section("3. 学習する")
            .child(row("学習用の一式").child(div().flex_1().min_w_0().truncate().text_size(px(12.5)).child(root.display().to_string())).child(ui::button("root", "変える", Kind::Outline).on_click(cx.listener(|s, _, _, cx| s.choose_root(cx)))))
            .when(!ready && !st.running, |d| {
                d.child(ui::hint(tr("学習には ACE-Step 公式の Python 一式(数 GB)が必要です。持っている場合は、上でその場所を選んでください。"))).child(div().flex().child(
                    ui::button("setup", "一式を取得する", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| {
                        let r = this.studio.read(cx).trainer.setup(r1.clone());
                        this.say(r, cx);
                    })),
                ))
            })
            .when(ready && !weights && !st.running, |d| {
                d.child(ui::hint(tr("このモデルの学習用データがまだありません。始めるときに自動で取得します(5〜20 GB)。"))).child(div().flex().child(
                    ui::button("weights", "先に取得しておく", Kind::Outline).on_click(cx.listener(move |this, _, _, cx| {
                        let v = this.s.params.variant.clone();
                        let r = this.studio.read(cx).trainer.download(r2.clone(), v);
                        this.say(r, cx);
                    })),
                ))
            })
            .child(div().flex().gap_2().map(|d| {
                if st.running {
                    d.child(ui::button("stop-train", "止める", Kind::Danger).on_click(cx.listener(|this, _, _, cx| this.studio.read(cx).trainer.stop())))
                } else {
                    d.child(ui::plain_button(ui::button("start-train", "学習を始める", Kind::Primary), ready && !self.s.data.samples.is_empty()).on_click(cx.listener(|s, _, _, cx| s.start(cx))))
                }
            }))
            .when(!st.stage.is_empty(), |d| {
                d.child(ui::hint(format!("{} {}", tr(&st.stage), if st.epochs > 0 && st.epoch > 0 { format!("{}/{}", st.epoch, st.epochs) } else { String::new() })))
                    .child(ui::bar(st.epoch as f32 / st.epochs.max(1) as f32))
            })
            .when_some(st.error.clone(), |d, e| d.child(div().text_size(px(12.5)).text_color(theme::danger()).child(e)))
            .when_some(st.done.clone(), |d, n| d.child(div().text_color(theme::accent()).child(trf("できました。左の欄の「LoRA」で「{}」を選べます。", &[&n]))))
            .when(st.losses.len() > 1, |d| d.child(ui::caption("誤差の変化(下がるほどよく覚えています)")).child(loss_chart(st.losses.clone())))
            .when(!st.running, |d| d.child(self.render_saves(cx)))
            .when(!st.log.is_empty(), |d| d.child(log_box("train-log", st.log.clone())))
    }
}

fn t_of(p: &std::path::Path) -> String {
    p.display().to_string()
}

fn get(s: &Saved, key: &str) -> f32 {
    let p = &s.params;
    match key {
        "epochs" => p.epochs as f32,
        "rank" => p.rank as f32,
        "alpha" => p.alpha as f32,
        "dropout" => p.dropout,
        "lr" => p.lr * 1e4,
        "batch" => p.batch as f32,
        "accumulation" => p.accumulation as f32,
        "warmup" => p.warmup as f32,
        "decay" => p.weight_decay,
        "grad" => p.max_grad_norm,
        "save" => p.save_every as f32,
        "seed" => p.seed as f32,
        "cfg" => p.cfg_ratio,
        "max" => p.max_duration as f32,
        "shift" => p.shift,
        "factor" => p.lokr_factor as f32,
        _ => s.data.metadata.genre_ratio as f32,
    }
}

fn put(s: &mut Saved, key: &str, v: f32) {
    let p = &mut s.params;
    match key {
        "epochs" => p.epochs = v as u32,
        "rank" => p.rank = v as u32,
        "alpha" => p.alpha = v as u32,
        "dropout" => p.dropout = v,
        "lr" => p.lr = v / 1e4,
        "batch" => p.batch = v as u32,
        "accumulation" => p.accumulation = v as u32,
        "warmup" => p.warmup = v as u32,
        "decay" => p.weight_decay = v,
        "grad" => p.max_grad_norm = v,
        "save" => p.save_every = v as u32,
        "seed" => p.seed = v as u32,
        "cfg" => p.cfg_ratio = v,
        "max" => p.max_duration = v as u32,
        "shift" => p.shift = v,
        "factor" => p.lokr_factor = v as i32,
        _ => s.data.metadata.genre_ratio = v as u32,
    }
}

fn pick_ref<'a>(s: &'a mut Saved, key: &str) -> &'a mut String {
    match key {
        "variant" => &mut s.params.variant,
        "optimizer" => &mut s.params.optimizer,
        "scheduler" => &mut s.params.scheduler,
        _ => &mut s.data.metadata.tag_position,
    }
}

/// 誤差の折れ線。
fn loss_chart(v: Vec<(u32, f32)>) -> Div {
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |t, x| (t.0.min(x.1), t.1.max(x.1)));
    let (a, b) = (format!("{hi:.4}"), format!("{lo:.4}"));
    div()
        .flex()
        .gap(px(8.))
        .h(px(140.))
        .child(div().flex().flex_col().justify_between().child(ui::hint(a)).child(ui::hint(b)))
        .child(
            canvas(
                |_, _, _| (),
                move |r, _, window, _| {
                    window.paint_quad(fill(r, theme::desk()));
                    let at = |i: usize| {
                        let y = (v[i].1 - lo) / (hi - lo).max(1e-6);
                        point(r.left() + r.size.width * (i as f32 / (v.len() - 1) as f32), r.bottom() - px(6.) - (r.size.height - px(12.)) * y)
                    };
                    let mut p = PathBuilder::stroke(px(2.));
                    p.move_to(at(0));
                    (1..v.len()).for_each(|i| p.line_to(at(i)));
                    if let Ok(p) = p.build() {
                        window.paint_path(p, theme::accent());
                    }
                },
            )
            .flex_1()
            .h_full(),
        )
}

impl Render for TrainView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.resync) {
            self.sync(window, cx);
        }
        debug_assert!(!self.subs.is_empty());
        div().size_full().bg(theme::panel()).child(div().size_full().overflow_y_scrollbar().child(
            div().max_w(px(860.)).mx_auto().p(px(24.)).flex().flex_col().child(self.render_intro()).child(self.render_data(cx)).child(self.render_params(cx)).child(self.render_run(cx)),
        ))
    }
}
