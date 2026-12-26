//! Kanadeic の土台。画面に依存しない処理(エンジン・モデル・曲・音声)をまとめる。

pub mod align;
pub mod edit;
pub mod engine;
pub mod export;
pub mod form;
pub mod generate;
pub mod gpu;
pub mod library;
pub mod models;
pub mod pcm;
pub mod player;
pub mod request;
pub mod settings;
pub mod text;
pub mod train;
pub mod update;
pub mod writer;

use std::process::Command;

/// 黒いコンソール窓を出さずに外部プログラムを起動するための Command を作る。
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// 途中で電源が落ちても壊れたファイルが残らないように、別名で書いてから置き換える。
pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
}
