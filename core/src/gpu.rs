//! 搭載 GPU を調べ、合うモデルの組を決める。

use crate::models::Kind;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gpu {
    pub name: String,
    pub vram: u64,
    pub free: u64,
}

impl Gpu {
    pub fn vram_gb(&self) -> f32 {
        self.vram as f32 / (1u64 << 30) as f32
    }
}

/// 一番 VRAM の多い GPU。見つからなければ None。
#[cfg(windows)]
pub fn detect() -> Option<Gpu> {
    use windows::Win32::Graphics::Dxgi::*;
    use windows::core::Interface;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<Gpu> = None;
        for i in 0.. {
            let Ok(a) = factory.EnumAdapters1(i) else { break };
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let name = String::from_utf16_lossy(&d.Description);
            let mut g = Gpu { name: name.trim_end_matches('\0').trim().to_string(), vram: d.DedicatedVideoMemory as u64, free: 0 };
            if let Ok(a3) = a.cast::<IDXGIAdapter3>() {
                let mut m = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                if a3.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut m).is_ok() {
                    g.free = m.Budget.saturating_sub(m.CurrentUsage);
                }
            }
            if best.as_ref().is_none_or(|b| g.vram > b.vram) {
                best = Some(g);
            }
        }
        best
    }
}

#[cfg(not(windows))]
pub fn detect() -> Option<Gpu> {
    let out = crate::quiet_command("nvidia-smi")
        .args(["--query-gpu=name,memory.total,memory.free", "--format=csv,noheader,nounits"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let p: Vec<&str> = text.lines().next()?.split(',').map(str::trim).collect();
    let mb = |i: usize| p.get(i).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) << 20;
    Some(Gpu { name: p.first()?.to_string(), vram: mb(1), free: mb(2) })
}

/// VRAM の階層ごとのモデルの組。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tier {
    pub id: &'static str,
    pub min_gb: f32,
    /// 楽譜の下書きと音のモデルに使う量子化
    pub dit_quant: &'static str,
    pub xl: bool,
    pub lm: &'static str,
    pub lm_fast: &'static str,
    /// 英訳と作詞に使う Gemma 4(音のモデルとは入れ替わりで載るので、VRAM を丸ごと使える)
    pub text: &'static str,
    /// 一度に作れる曲数の目安
    pub batch: usize,
}

pub const TIERS: &[Tier] = &[
    Tier { id: "22GB", min_gb: 21.5, dit_quant: "BF16", xl: true, lm: "4B-Q8_0", lm_fast: "1.7B-Q8_0", text: "26B-A4B", batch: 4 },
    Tier { id: "12GB", min_gb: 11.0, dit_quant: "Q8_0", xl: true, lm: "4B-Q8_0", lm_fast: "1.7B-Q8_0", text: "12B", batch: 2 },
    Tier { id: "10GB", min_gb: 9.0, dit_quant: "Q6_K", xl: true, lm: "4B-Q6_K", lm_fast: "1.7B-Q8_0", text: "12B", batch: 1 },
    Tier { id: "8GB", min_gb: 7.0, dit_quant: "Q4_K_M", xl: true, lm: "1.7B-Q8_0", lm_fast: "1.7B-Q8_0", text: "E4B", batch: 1 },
    Tier { id: "6GB", min_gb: 5.0, dit_quant: "Q8_0", xl: false, lm: "1.7B-Q8_0", lm_fast: "0.6B-Q8_0", text: "E4B", batch: 1 },
    Tier { id: "4GB", min_gb: 0.0, dit_quant: "Q4_K_M", xl: false, lm: "0.6B-Q8_0", lm_fast: "0.6B-Q8_0", text: "E2B", batch: 1 },
];

/// 選べる Gemma 4。(大きさ, 全部載せるのに要る VRAM の目安 GB, 一言)
pub const TEXTS: &[(&str, f32, &str)] = &[
    ("E2B", 4.0, "いちばん軽い。英訳向き"),
    ("E4B", 6.0, "軽くて、作詞もそこそこ"),
    ("12B", 9.0, "作詞が上手。ふだんはこれ"),
    ("26B-A4B", 18.0, "12B より上手で、大きさのわりに速い"),
    ("31B", 21.5, "いちばん上手だが、遅い"),
];

pub fn text_file(size: &str) -> String {
    format!("gemma-4-{size}-it-qat-UD-Q4_K_XL.gguf")
}

/// 手動指定(id)があればそれを、無ければ GPU から階層を選ぶ。
pub fn tier(gpu: Option<&Gpu>, manual: &str) -> &'static Tier {
    if let Some(t) = TIERS.iter().find(|t| t.id == manual) {
        return t;
    }
    let gb = gpu.map_or(0.0, Gpu::vram_gb);
    TIERS.iter().find(|t| gb >= t.min_gb).unwrap_or(&TIERS[TIERS.len() - 1])
}

impl Tier {
    fn dit(&self, variant: &str) -> String {
        format!("acestep-v15-{}{variant}-{}.gguf", if self.xl { "xl-" } else { "" }, self.dit_quant)
    }

    /// 役割ごとのファイル名。
    pub fn file(&self, role: Role) -> String {
        match role {
            Role::Turbo => self.dit("turbo"),
            Role::Sft => self.dit("sft"),
            // XL 版の base は、パートの抜き出しで音が壊れることが多い(量子化なしでも同じ)。
            // 2B 版は安定しているので、大きな GPU でもこちらを使う
            Role::Base => format!("acestep-v15-base-{}.gguf", if self.xl { "Q8_0" } else { self.dit_quant }),
            Role::Lm => format!("acestep-5Hz-lm-{}.gguf", self.lm),
            Role::LmFast => format!("acestep-5Hz-lm-{}.gguf", self.lm_fast),
            Role::TextEnc => "Qwen3-Embedding-0.6B-Q8_0.gguf".into(),
            Role::Vae => "vae-BF16.gguf".into(),
            Role::Text => text_file(self.text),
        }
    }

    /// これだけあれば曲を作れる組。
    pub fn required(&self) -> Vec<String> {
        let mut v: Vec<String> = [Role::Vae, Role::TextEnc, Role::Turbo, Role::Lm, Role::Text].iter().map(|r| self.file(*r)).collect();
        v.dedup();
        v
    }

    /// 高品質・編集向けの追加分。
    pub fn optional(&self) -> Vec<String> {
        let req = self.required();
        [Role::Sft, Role::Base, Role::LmFast].iter().map(|r| self.file(*r)).filter(|f| !req.contains(f)).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Turbo,
    Sft,
    Base,
    Lm,
    LmFast,
    TextEnc,
    Vae,
    Text,
}

impl Role {
    pub fn kind(self) -> Kind {
        match self {
            Role::Turbo | Role::Sft | Role::Base => Kind::Dit,
            Role::Lm | Role::LmFast => Kind::Lm,
            Role::TextEnc => Kind::TextEnc,
            Role::Vae => Kind::Vae,
            Role::Text => Kind::Text,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 階層は容量に合わせて選ばれ_全て一覧にある() {
        let g = |gb: u64| Gpu { name: "t".into(), vram: gb << 30, free: 0 };
        assert_eq!(tier(Some(&g(16)), "").id, "12GB");
        assert_eq!(tier(Some(&g(24)), "").id, "22GB");
        assert_eq!(tier(Some(&g(8)), "").id, "8GB");
        assert_eq!(tier(None, "").id, "4GB");
        assert_eq!(tier(Some(&g(24)), "6GB").id, "6GB");
        for t in TIERS {
            for f in t.required().into_iter().chain(t.optional()) {
                assert!(crate::models::catalog().iter().any(|m| m.name == f), "一覧に無い: {f}");
            }
        }
        for t in TEXTS {
            let m = crate::models::catalog().iter().find(|m| m.name == text_file(t.0)).expect(t.0);
            assert!(m.size as f32 / (1u64 << 30) as f32 + 1.0 < t.1, "{} の目安が小さすぎる", t.0);
        }
    }
}
