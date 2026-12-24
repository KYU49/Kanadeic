//! Windows の実行ファイルにアイコンと名前を付ける。

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    #[cfg(windows)]
    {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico").set("ProductName", "Kanadeic").set("FileDescription", "Kanadeic");
        if let Err(e) = r.compile() {
            println!("cargo:warning=アイコンを付けられませんでした: {e}");
        }
    }
}
