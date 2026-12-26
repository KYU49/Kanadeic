# アプリを組み立てて dist に書き出す。使うのは dist/Kanadeic.exe だけ。先に engine/build.ps1 でエンジンを用意しておくこと。
#   powershell -ExecutionPolicy Bypass -File dist.ps1
# 人に配る zip は release.ps1 で作る。
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not (Test-Path "engine/bin/ace-server.exe")) { throw "先に engine/build.ps1 を実行してください" }
if (Get-Process kanadeic -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $PSScriptRoot "dist\Kanadeic.exe") }) { throw "Kanadeic を閉じてから実行してください" }
cargo build --release -p kanadeic
if ($LASTEXITCODE -ne 0) { throw "ビルドに失敗しました" }

$out = "dist"
New-Item -ItemType Directory -Force "$out/engine" | Out-Null
# 起動できるものを 1 つだけにするため、写さずに移す
Move-Item "target/release/kanadeic.exe" "$out/Kanadeic.exe" -Force
Copy-Item "engine/bin/*" "$out/engine" -Recurse -Force
Copy-Item "LICENSE", "README.md" $out -Force
Copy-Item "docs" $out -Recurse -Force
Copy-Item "app/assets/fonts/OFL.txt" "$out/OFL-ZenKakuGothicNew.txt" -Force
Write-Host "できました: $((Resolve-Path "$out/Kanadeic.exe").Path)"
