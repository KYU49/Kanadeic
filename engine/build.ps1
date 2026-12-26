# 音楽生成エンジン(acestep.cpp)と、翻訳・作詞用の llama.cpp を取得してビルドし、engine\bin に置く。
#   .\engine\build.ps1            このPCのNVIDIA GPU向け
#   .\engine\build.ps1 -AllGpus   いろいろなNVIDIA GPUとCPUで動く配布用(時間がかかる。engine\bin-all に置く)
#   .\engine\build.ps1 -Vulkan    AMD / Intel向け(Vulkan SDKが必要)
param([switch]$AllGpus, [switch]$Vulkan)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$src = Join-Path $root 'src'
$all = if ($AllGpus) { '-all' } else { '' }
$build = Join-Path $root "build$all"
$commit = 'dea01b490beb0a58dfd6d4b8d37bfb8392236176'
$llama = Join-Path $root 'llama'
$llamaBuild = Join-Path $root "llama-build$all"
$llamaTag = 'v1.2.0'

if (-not (Test-Path (Join-Path $src 'CMakeLists.txt'))) {
    git clone https://github.com/ServeurpersoCom/acestep.cpp.git $src
    if ($LASTEXITCODE) { throw 'git clone に失敗しました' }
    git -C $src checkout $commit
    git -C $src submodule update --init --depth 1
    if ($LASTEXITCODE) { throw 'サブモジュールの取得に失敗しました' }
    Get-ChildItem (Join-Path $root 'patches\*.patch') -ErrorAction SilentlyContinue | Sort-Object Name | ForEach-Object {
        git -C $src apply --whitespace=nowarn $_.FullName
        if ($LASTEXITCODE) { throw "パッチを当てられません: $($_.Name)" }
    }
}

if (-not (Test-Path (Join-Path $llama 'CMakeLists.txt'))) {
    git clone --depth 1 --branch $llamaTag https://github.com/ggml-org/llama.cpp.git $llama
    if ($LASTEXITCODE) { throw 'llama.cpp の取得に失敗しました' }
}

$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -version '[17.0,18.0)' -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath }
if (-not $vs) { throw 'Visual Studio の C++ ビルドツールが見つかりません' }
$vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'

$flags = '-DCMAKE_BUILD_TYPE=Release'
if ($Vulkan) { $flags += ' -DGGML_VULKAN=ON' }
else {
    $flags += ' -DGGML_CUDA=ON'
    if (-not $AllGpus) { $flags += ' -DCMAKE_CUDA_ARCHITECTURES=native' }
}
# 切らないと、GPU も CPU もこのPC専用になる
if ($AllGpus) { $flags += ' -DGGML_NATIVE=OFF' }
# 1 つの実行ファイルにまとめる(ggml の DLL が acestep.cpp のものとぶつからないように)
$llamaFlags = "$flags -DBUILD_SHARED_LIBS=OFF -DLLAMA_BUILD_IS_DEV=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_APP=OFF -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF -DLLAMA_OPENSSL=OFF"
$bat = Join-Path $env:TEMP 'kanadeic-engine-build.cmd'
@"
@echo off
call "$vcvars" || exit /b 1
cmake -S "$src" -B "$build" -G Ninja $flags || exit /b 1
cmake --build "$build" --target ace-server mp3-codec || exit /b 1
cmake -S "$llama" -B "$llamaBuild" -G Ninja $llamaFlags || exit /b 1
cmake --build "$llamaBuild" --target llama-server || exit /b 1
"@ | Set-Content -Encoding Default $bat
cmd /c $bat
if ($LASTEXITCODE) { throw 'ビルドに失敗しました' }

$bin = Join-Path $root "bin$all"
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item (Join-Path $build 'ace-server.exe'), (Join-Path $build 'mp3-codec.exe') $bin -Force
Get-ChildItem $build -Recurse -Filter 'ggml*.dll' | Copy-Item -Destination $bin -Force
Copy-Item (Join-Path $llamaBuild 'bin\llama-server.exe') $bin -Force
Copy-Item (Join-Path $llama 'LICENSE') (Join-Path $bin 'llama.cpp-LICENSE.txt') -Force
Copy-Item (Join-Path $src 'LICENSE') (Join-Path $bin 'acestep.cpp-LICENSE.txt') -Force
Write-Host "完了: $bin"
