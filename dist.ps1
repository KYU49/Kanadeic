# アプリを組み立てて dist に書き出す。使うのも配るのも dist/Kanadeic.exe だけ。先に engine/build.ps1 でエンジンを用意しておくこと。
#   powershell -ExecutionPolicy Bypass -File dist.ps1 [-Cuda] [-Zip]
#     -Cuda  CUDA Toolkit の入っていないパソコンでも動くよう、必要な DLL も入れる(数百 MB 増える)
#     -Zip   配布用の Kanadeic.zip も作る
param([switch]$Cuda, [switch]$Zip)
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
if ($Cuda) {
    if (-not $env:CUDA_PATH) { throw "CUDA_PATH がありません" }
    foreach ($n in "cublas64_*.dll", "cublasLt64_*.dll") { Copy-Item (Join-Path $env:CUDA_PATH "bin/$n"), (Join-Path $env:CUDA_PATH "bin/x64/$n") "$out/engine" -Force -ErrorAction SilentlyContinue }
}
if ($Zip) { Compress-Archive -Path "$out/*" -DestinationPath "Kanadeic.zip" -Force }
Write-Host "できました: $((Resolve-Path "$out/Kanadeic.exe").Path)"
