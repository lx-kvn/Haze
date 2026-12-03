# 打包發布檔：Haze.exe（正式版）→ 免安裝 zip ＋ Inno Setup 安裝檔 ＋ SHA256SUMS.txt
# 流程說明見 docs/release.md。
#
#   pwsh -File tools/build-release.ps1              # 版本號讀 Cargo.toml
#   pwsh -File tools/build-release.ps1 -SkipTests   # 跳過 cargo test（不建議）
#
# 產物放在 dist/<版本>/（不進 Git）。
param(
    [switch]$SkipTests,
    [string]$TargetDir = $(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path (Split-Path $PSScriptRoot) 'target' }),
    [string]$Iscc = $(if ($env:ISCC) { $env:ISCC } else { 'C:\Program Files (x86)\Inno Setup 6\ISCC.exe' })
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path $PSScriptRoot
Set-Location $repo

$version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
if (-not $version) { throw '讀不到 Cargo.toml 的 version' }
Write-Host "Haze $version"

$env:CARGO_TARGET_DIR = $TargetDir
if (-not $SkipTests) {
    cargo test --release
    if ($LASTEXITCODE) { throw 'cargo test 失敗' }
}
cargo build --release
if ($LASTEXITCODE) { throw 'cargo build 失敗' }
$exe = Join-Path $TargetDir 'release\Haze.exe'

# 確認 C 執行環境真的包進去了（.cargo/config.toml 的 crt-static）：exe 裡不該出現 VCRUNTIME140.dll
$bytes = [IO.File]::ReadAllBytes($exe)
$ascii = [Text.Encoding]::ASCII.GetString($bytes)
if ($ascii -match 'VCRUNTIME140') { throw 'Haze.exe 還依賴 VCRUNTIME140.dll，crt-static 沒生效' }

$out = Join-Path $repo "dist\$version"
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force $out | Out-Null

# 免安裝 zip
$stage = Join-Path $out 'Haze'
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe (Join-Path $stage 'Haze.exe')
Copy-Item LICENSE (Join-Path $stage 'LICENSE.txt')
$zip = Join-Path $out "Haze-$version-portable-x64.zip"
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
Remove-Item -Recurse -Force $stage

# 安裝檔
if (-not (Test-Path $Iscc)) { throw "找不到 Inno Setup：$Iscc（winget install JRSoftware.InnoSetup）" }
& $Iscc /Q "/DAppVersion=$version" "/DSourceExe=$exe" "/DOutputDir=$out" installer\haze.iss
if ($LASTEXITCODE) { throw 'Inno Setup 編譯失敗' }

# 雜湊值：給下載的人核對檔案沒被動過
Get-ChildItem $out -File | Where-Object Name -ne 'SHA256SUMS.txt' | ForEach-Object {
    "{0}  {1}" -f (Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower(), $_.Name
} | Set-Content -Encoding utf8NoBOM (Join-Path $out 'SHA256SUMS.txt')

Get-ChildItem $out | Format-Table Name, Length
