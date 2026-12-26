//! 再生。音の出力は専用スレッドが持ち、画面からは共有の状態を通して操作する。

use crate::pcm::{Pcm, RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct State {
    pcm: Pcm,
    pos: f64,
    playing: bool,
    /// 繰り返す範囲(サンプル)
    repeat: Option<(usize, usize)>,
    /// ここで止まる(選択範囲だけの再生)
    stop_at: Option<usize>,
    volume: f32,
    /// 再生・停止のプチ音を防ぐための今の音量
    env: f32,
    finished: bool,
    /// 止まったら、再生を始めた位置へ戻る
    back: bool,
    /// 再生を始めた位置
    from: f64,
    /// 止まった位置。戻った後も、音はここから小さくして消す
    tail: Option<f64>,
}

impl State {
    fn start(&mut self) {
        self.playing = !self.pcm.is_empty();
        self.from = self.pos;
        self.tail = None;
    }

    fn stop(&mut self) {
        if std::mem::take(&mut self.playing) && self.back {
            self.tail = Some(self.pos);
            self.pos = self.from;
        }
    }
}

#[derive(Clone)]
pub struct Player {
    state: Arc<Mutex<State>>,
    error: Arc<Mutex<Option<String>>>,
}

impl Player {
    pub fn new(volume: f32) -> Self {
        let state = Arc::new(Mutex::new(State { volume, ..Default::default() }));
        let error: Arc<Mutex<Option<String>>> = Default::default();
        let (s, e) = (state.clone(), error.clone());
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                // 画面側が消えたら終わる。機器が抜けたら開き直す
                while Arc::strong_count(&s) > 1 {
                    if !s.lock().unwrap().playing {
                        std::thread::sleep(Duration::from_millis(30));
                        continue;
                    }
                    let broken = Arc::new(AtomicBool::new(false));
                    match open(&s, &broken) {
                        Ok(_stream) => {
                            *e.lock().unwrap() = None;
                            let mut idle = 0;
                            // 止まって 30 秒たったら機器を手放す
                            while !broken.load(Ordering::Relaxed) && Arc::strong_count(&s) > 1 && idle < 600 {
                                std::thread::sleep(Duration::from_millis(50));
                                idle = if s.lock().unwrap().playing { 0 } else { idle + 1 };
                            }
                        }
                        Err(x) => {
                            *e.lock().unwrap() = Some(format!("音を出せません: {x}"));
                            s.lock().unwrap().playing = false;
                        }
                    }
                }
            })
            .expect("音声スレッドを作れません");
        Self { state, error }
    }

    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap())
    }

    /// 音を差し替える。keep なら位置と再生状態を保つ(編集中)。
    pub fn load(&self, pcm: Pcm, keep: bool) {
        self.with(|s| {
            if keep {
                s.pos = s.pos.min(pcm.len() as f64);
                s.from = s.from.min(pcm.len() as f64);
                // 範囲だけの再生中にバリアントを替えても、範囲の終わりで止まる
                s.stop_at = s.stop_at.filter(|e| *e <= pcm.len());
            } else {
                s.pos = 0.0;
                s.playing = false;
                s.repeat = None;
                s.stop_at = None;
                s.env = 0.0;
            }
            s.tail = None;
            s.finished = false;
            s.pcm = pcm;
        });
    }

    pub fn play(&self) {
        self.with(|s| {
            if s.pos >= s.pcm.len() as f64 {
                s.pos = 0.0;
            }
            s.stop_at = None;
            s.finished = false;
            s.start();
        });
    }

    /// 範囲を 1 回だけ再生する。
    pub fn play_range(&self, a: usize, b: usize) {
        self.with(|s| {
            s.pos = a as f64;
            s.stop_at = Some(b);
            s.finished = false;
            s.start();
            s.playing &= b > a;
        });
    }

    pub fn pause(&self) {
        self.with(State::stop);
    }

    /// 止まったときに、再生を始めた位置へ戻るか。
    pub fn set_back(&self, on: bool) {
        self.with(|s| s.back = on);
    }

    pub fn toggle(&self) {
        if self.playing() { self.pause() } else { self.play() }
    }

    pub fn seek(&self, sample: usize) {
        self.with(|s| {
            s.pos = sample.min(s.pcm.len()) as f64;
            (s.from, s.tail) = (s.pos, None);
            s.stop_at = None;
            s.env = 0.0;
        });
    }

    pub fn set_repeat(&self, r: Option<(usize, usize)>) {
        self.with(|s| s.repeat = r.filter(|(a, b)| b > a));
    }

    pub fn set_volume(&self, v: f32) {
        self.with(|s| s.volume = v.clamp(0.0, 1.0));
    }

    pub fn volume(&self) -> f32 {
        self.with(|s| s.volume)
    }

    pub fn position(&self) -> usize {
        self.with(|s| s.pos as usize)
    }

    pub fn len(&self) -> usize {
        self.with(|s| s.pcm.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn playing(&self) -> bool {
        self.with(|s| s.playing)
    }

    /// 最後まで再生し終えたか(1 度だけ true)。
    pub fn take_finished(&self) -> bool {
        self.with(|s| std::mem::take(&mut s.finished))
    }

    pub fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap().take()
    }
}

fn open(state: &Arc<Mutex<State>>, broken: &Arc<AtomicBool>) -> anyhow::Result<cpal::Stream> {
    let dev = cpal::default_host().default_output_device().ok_or_else(|| anyhow::anyhow!("出力先がありません"))?;
    let conf = dev.default_output_config()?;
    let conf = cpal::StreamConfig { channels: conf.channels(), sample_rate: conf.sample_rate(), buffer_size: cpal::BufferSize::Default };
    let (ch, step) = (conf.channels as usize, RATE as f64 / conf.sample_rate as f64);
    let (s, b) = (state.clone(), broken.clone());
    let stream = dev.build_output_stream(
        conf,
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| fill(&mut s.lock().unwrap(), out, ch, step),
        move |_| b.store(true, Ordering::Relaxed),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

fn fill(s: &mut State, out: &mut [f32], ch: usize, step: f64) {
    // 耳の感じ方に合わせ、つまみの 2 乗を音量にする
    let vol = s.volume * s.volume;
    for f in out.chunks_mut(ch) {
        let target = if s.playing { vol } else { 0.0 };
        s.env += (target - s.env) * 0.01;
        if !s.playing && s.env < 1e-5 {
            f.fill(0.0);
            continue;
        }
        let v = sample(&s.pcm, s.tail.unwrap_or(s.pos));
        let v = [v[0] * s.env, v[1] * s.env];
        match f {
            [m] => *m = (v[0] + v[1]) * 0.5,
            _ => f.iter_mut().enumerate().for_each(|(i, o)| *o = if i < 2 { v[i] } else { 0.0 }),
        }
        if !s.playing {
            continue;
        }
        s.pos += step;
        if let Some(end) = s.stop_at {
            if s.pos >= end as f64 {
                s.stop_at = None;
                s.stop();
                continue;
            }
        } else if let Some((a, b)) = s.repeat
            && s.pos >= b as f64
            && s.pos < b as f64 + 4800.0
        {
            s.pos = a as f64;
        }
        if s.pos >= s.pcm.len() as f64 {
            s.finished = true;
            s.stop();
        }
    }
}

/// 位置が端数でも滑らかに読む(3 次補間)。
fn sample(p: &[[f32; 2]], pos: f64) -> [f32; 2] {
    let i = pos as usize;
    let t = (pos - i as f64) as f32;
    let g = |k: isize| p.get((i as isize + k).max(0) as usize).copied().unwrap_or([0.0; 2]);
    if t < 1e-6 {
        return g(0);
    }
    let (a, b, c, d) = (g(-1), g(0), g(1), g(2));
    std::array::from_fn(|n| {
        let (a, b, c, d) = (a[n], b[n], c[n], d[n]);
        b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> State {
        State { pcm: vec![[0.5, 0.5]; 1000].into(), playing: true, volume: 1.0, ..Default::default() }
    }

    #[test]
    fn 繰り返しと範囲再生と終わり() {
        let mut out = vec![0.0; 600];
        let mut s = State { repeat: Some((100, 200)), pos: 150.0, ..state() };
        fill(&mut s, &mut out, 2, 1.0);
        assert!(s.playing && s.pos >= 100.0 && s.pos < 200.0);
        let mut s = State { stop_at: Some(250), ..state() };
        fill(&mut s, &mut out, 2, 1.0);
        assert!(!s.playing && !s.finished && s.pos == 250.0);
        let mut s = State { pos: 900.0, ..state() };
        fill(&mut s, &mut out, 2, 1.0);
        assert!(!s.playing && s.finished);
    }

    #[test]
    fn 止めると再生を始めた位置へ戻る() {
        let mut out = vec![0.0; 600];
        let p = Player { state: Arc::new(Mutex::new(State { playing: false, ..state() })), error: Default::default() };
        let mut run = || fill(&mut p.state.lock().unwrap(), &mut out, 2, 1.0);
        // 戻らない設定なら、その場で止まる
        p.seek(100);
        p.play();
        run();
        p.toggle();
        assert_eq!((p.playing(), p.position()), (false, 400));
        p.set_back(true);
        p.toggle();
        run();
        p.toggle();
        assert_eq!((p.playing(), p.position()), (false, 400));
        // もう一度止めても動かない。消えていく音は、止まった所のもの
        p.pause();
        assert_eq!((p.position(), p.state.lock().unwrap().tail), (400, Some(700.0)));
        // 再生中に位置を動かしたら、そこが始めた位置になる
        p.play();
        p.seek(200);
        run();
        p.pause();
        assert_eq!(p.position(), 200);
        // 範囲の終わりと曲の終わりで止まったときも戻る
        p.play_range(300, 450);
        run();
        assert_eq!((p.playing(), p.position()), (false, 300));
        p.seek(900);
        p.play();
        run();
        assert_eq!((p.playing(), p.position(), p.take_finished()), (false, 900, true));
    }
}
