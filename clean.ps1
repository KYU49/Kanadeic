# 公開が済んだ zip を、手元から片付ける。release.ps1 で作り、GitHub に公開したあとに使う。
#   powershell -ExecutionPolicy Bypass -File clean.ps1          何を消すかを見るだけ
#   powershell -ExecutionPolicy Bypass -File clean.ps1 -Delete  ごみ箱に入れる
# 消すのは、このファイルと同じ場所にある Kanadeic-<バージョン>.zip と Kanadeic-<バージョン>-needs-cuda<番号>.zip のうち、
# 公開済みのリリースに同じ名前・大きさ・SHA-256 のファイルがあるものだけ。1 つでも確かめられなければ残す。
# 動かしている間は、release.ps1 で zip を作り直さないこと。
[CmdletBinding(PositionalBinding = $false)]  # 知らない引数を黙って無視せず、エラーで止める
param([switch]$Delete)
$ErrorActionPreference = "Stop"
Set-StrictMode -Version 2
Add-Type -AssemblyName Microsoft.VisualBasic

# ごみ箱に入らないと完全に消え、あふれると中の古いものが完全に消える。消す前に設定と空きを、消した後に入ったことを確かめる。
# 1 つでも読めなければ、例外で止まる
$bin = Join-Path ([IO.Path]::GetPathRoot($PSScriptRoot)) ('$RECYCLE.BIN\' + [Security.Principal.WindowsIdentity]::GetCurrent().User.Value)
function Get-Recycled { @(Get-ChildItem -LiteralPath $bin -Force -Recurse -File) }
function Assert-Bin($size) {
    for ($dir = Get-Item -LiteralPath $PSScriptRoot -Force; $dir; $dir = $dir.Parent) {
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "リンクの先にあります: $($dir.FullName)" }
    }
    $volume = Get-Volume -FilePath $PSScriptRoot
    if ($volume.DriveType -ne "Fixed") { throw "パソコン内のドライブではありません: $PSScriptRoot" }
    $policy = "Software\Microsoft\Windows\CurrentVersion\Policies\Explorer"
    if (Get-ItemProperty "HKCU:\$policy", "HKLM:\$policy" -Name NoRecycleFiles -ErrorAction SilentlyContinue) { throw "ごみ箱が使えない設定です" }
    $guid = [regex]::Match($volume.UniqueId, '\{[0-9a-fA-F-]+\}').Value
    if (-not $guid) { throw "ドライブの番号を読めません" }
    $setting = Get-ItemProperty -LiteralPath "HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\$guid"
    if ($setting.NukeOnDelete -ne 0) { throw "ごみ箱が使えない設定です" }
    $used = 0L
    foreach ($f in Get-Recycled) { $used += $f.Length }
    # 余裕を見て、上限の半分まで
    if ($used + $size -gt $setting.MaxCapacity * 1MB / 2) { throw "ごみ箱の空きが足りません" }
}

# 残す理由を返す。消してよいときだけ、何も返さない
function Get-Reason($file, $tag) {
    if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { return "リンクです" }
    $json = gh release view $tag -R KYU49/Kanadeic --json "tagName,isDraft,assets"
    if ($LASTEXITCODE -ne 0 -or -not $json) { return "リリースを確かめられません" }
    $release = $json | ConvertFrom-Json
    if ($release.tagName -cne $tag -or $release.isDraft -ne $false) { return "まだ公開されていません" }
    $asset = @($release.assets | Where-Object { $_.name -ceq $file.Name })
    if ($asset.Count -ne 1 -or $asset[0].state -cne "uploaded") { return "リリースに同じ名前のファイルがありません" }
    if ($asset[0].size -ne $file.Length) { return "公開したものと大きさが違います" }
    $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash
    if ($asset[0].digest -ne "sha256:$hash") { return "公開したものと中身が違います" }
}

foreach ($file in @(Get-ChildItem -LiteralPath $PSScriptRoot -File)) {
    if ($file.Name -cnotmatch '^Kanadeic-([0-9]+\.[0-9]+\.[0-9]+)(-needs-cuda[0-9]+)?\.zip$') { continue }
    $tag = "v$($Matches[1])"
    try { $reason = Get-Reason $file $tag } catch { $reason = "$_" }
    if ($reason) { Write-Host "残します: $($file.Name)($reason)"; continue }
    if (-not $Delete) { Write-Host "消せます: $($file.Name)"; continue }
    Assert-Bin $file.Length
    $before = @(Get-Recycled | ForEach-Object { $_.FullName })
    [Microsoft.VisualBasic.FileIO.FileSystem]::DeleteFile($file.FullName, "OnlyErrorDialogs", "SendToRecycleBin", "ThrowException")
    $new = @(Get-Recycled | Where-Object { $_.Name -like '$R*.zip' -and $before -notcontains $_.FullName })
    if ($new.Count -ne 1 -or $new[0].Length -ne $file.Length) { throw "ごみ箱に入ったことを確かめられないので、ここで止めます: $($file.Name)" }
    Write-Host "ごみ箱に入れました: $($file.Name)"
}
