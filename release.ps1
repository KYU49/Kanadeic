# 配布用の zip を 2 つ作る。先に engine/build.ps1 -AllGpus で、いろいろな GPU で動くエンジンを用意しておくこと。
#   powershell -ExecutionPolicy Bypass -File release.ps1
#     Kanadeic-<バージョン>.zip               CUDA の DLL 入り。これだけで動く
#     Kanadeic-<バージョン>-needs-cuda13.zip  DLL なし。CUDA Toolkit 13 が入っているパソコン向け
# アプリの自動更新(core/src/update.rs)は、この名前で選ぶ。バージョン番号は Cargo.toml、リリースのタグは v<バージョン> にする。
# GitHub に公開したら、clean.ps1 で手元の zip を片付ける。
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

if (-not (Test-Path "engine/bin-all/ace-server.exe")) { throw "先に engine/build.ps1 -AllGpus を実行してください" }
if (-not $env:CUDA_PATH) { throw "CUDA_PATH がありません" }
$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+?)"').Groups[1].Value

cargo build --release -p kanadeic
if ($LASTEXITCODE -ne 0) { throw "ビルドに失敗しました" }
$target = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory

# 起動できるものを残さないよう、一時フォルダで組んで最後に消す
$temp = Join-Path $env:TEMP "kanadeic-release-$PID"
$app = Join-Path $temp "Kanadeic"
New-Item -ItemType Directory -Force "$app/engine" | Out-Null
try {
    Move-Item (Join-Path $target "release/kanadeic.exe") "$app/Kanadeic.exe"
    Copy-Item "engine/bin-all/*" "$app/engine" -Recurse

    # 組み立てた場所の記録に、Windows のユーザー名が残る。動作には使わないので、同じ長さの別の名前に変える
    $latin = [Text.Encoding]::GetEncoding(28591)
    $fake = "user".PadRight($env:USERNAME.Length, "_").Substring(0, $env:USERNAME.Length)
    foreach ($f in Get-ChildItem $app -Recurse -File) {
        $old = $text = $latin.GetString([IO.File]::ReadAllBytes($f.FullName))
        foreach ($e in [Text.Encoding]::UTF8, [Text.Encoding]::Unicode) {
            foreach ($q in "\", "/") {
                $text = $text.Replace($latin.GetString($e.GetBytes("Users$q$env:USERNAME$q")), $latin.GetString($e.GetBytes("Users$q$fake$q")))
            }
            if ($text.IndexOf($latin.GetString($e.GetBytes($env:USERNAME)), [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "ユーザー名が残っています: $($f.Name)" }
        }
        if (-not [object]::ReferenceEquals($old, $text) -and $old -cne $text) { [IO.File]::WriteAllBytes($f.FullName, $latin.GetBytes($text)) }
    }
    Copy-Item "LICENSE", "README.md" $app
    Copy-Item "docs" $app -Recurse
    Copy-Item "app/assets/fonts/OFL.txt" "$app/OFL-ZenKakuGothicNew.txt"

    # Visual C++ の部品。入っていないパソコンでも動くよう、使う exe の隣に置く
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $redist = & $vswhere -products * -find "VC\Redist\MSVC\*\x64\*\*.dll" | Where-Object { $_ -match '\\Microsoft\.VC\d+\.(CRT|OpenMP)\\(msvcp140|vcruntime140|vcruntime140_1|vcomp140)\.dll$' }
    foreach ($n in "msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll", "vcomp140.dll") {
        $f = $redist | Where-Object { $_ -like "*\$n" } | Sort-Object { [version](Get-Item $_).VersionInfo.FileVersionRaw } | Select-Object -Last 1
        if (-not $f) { throw "$n が見つかりません" }
        Copy-Item $f "$app/engine"
        if ($n -like "vcruntime*") { Copy-Item $f $app }
    }

    # アプリに組み込んだ Rust の部品のライセンス
    $used = cargo tree -p kanadeic -e normal --target x86_64-pc-windows-msvc --prefix none -f "{p}" | ForEach-Object { ($_ -split ' ')[0..1] -join ' ' } | Sort-Object -Unique
    $meta = cargo metadata --format-version 1 | Out-String
    $text = New-Object Text.StringBuilder
    foreach ($p in ($meta | ConvertFrom-Json).packages | Sort-Object name) {
        if (-not $p.source -or $used -notcontains "$($p.name) v$($p.version)") { continue }
        [void]$text.AppendLine("==== $($p.name) $($p.version) / $($p.license) / $($p.repository)")
        Get-ChildItem (Split-Path $p.manifest_path) -File | Where-Object { $_.Name -match '^(LICEN[SC]E|COPYING|NOTICE)' } | ForEach-Object { [void]$text.AppendLine([IO.File]::ReadAllText($_.FullName)) }
    }
    [IO.File]::WriteAllText("$app/THIRD-PARTY-LICENSES.txt", $text.ToString())

    Add-Type -AssemblyName System.IO.Compression.FileSystem
    function Save-Zip($name) {
        $zip = Join-Path $PSScriptRoot $name
        if (Test-Path $zip) { Remove-Item $zip }
        [IO.Compression.ZipFile]::CreateFromDirectory($app, $zip, "Optimal", $true)
        Write-Host ("できました: {0} ({1:N0} MB)" -f $zip, ((Get-Item $zip).Length / 1MB))
    }
    $cuda = foreach ($n in "cublas64_*.dll", "cublasLt64_*.dll") {
        $f = Get-ChildItem "$env:CUDA_PATH/bin", "$env:CUDA_PATH/bin/x64" -Filter $n -ErrorAction SilentlyContinue | Select-Object -First 1
        if (-not $f) { throw "$n が見つかりません" }
        $f
    }
    Save-Zip "Kanadeic-$version-needs-cuda$([regex]::Match($cuda[0].Name, '_(\d+)\.dll').Groups[1].Value).zip"
    $cuda | ForEach-Object { Copy-Item $_.FullName "$app/engine" }
    Copy-Item "$env:CUDA_PATH/EULA.txt" "$app/engine/NVIDIA-CUDA-EULA.txt"
    Save-Zip "Kanadeic-$version.zip"
} finally {
    Remove-Item $temp -Recurse -Force
}
