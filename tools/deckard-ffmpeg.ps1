# Builds Deckard's FFmpeg fork (github.com/timsoret/deckard-ffmpeg, LGPL-2.1-or-later, based on FFmpeg 9.1) for the
# Rune client's optional second engine, so the player can be tried on it (JASKTV_FFMPEG=deckard) beside the stock
# FFmpeg. Run once on Windows, from PowerShell:
#
#   powershell -ExecutionPolicy Bypass -File tools\deckard-ffmpeg.ps1 [-Nvdec] [-Jobs 8]
#
# then build the client with `DECKARD=1 tools/rune.sh`. Needs what Deckard's own build script needs: Visual Studio 2022
# (C++ tools, CMake, Ninja), Git for Windows (bash), nasm, make, meson and python on PATH. -Nvdec adds NVIDIA's decoder
# (what 12-bit HEVC uses on a GTX 1080); it also needs Clang with the NVPTX target (MSYS2's mingw-w64-ucrt-x86_64-clang).
#
# It runs Deckard's scripts/build_win64_msvc.ps1 on a copy with three changes the player needs: network protocols on
# (http, https, tls; Deckard's build is local files only), and the atempo filter (playback speed). The DLLs are loaded
# dynamically, Deckard's licence goes beside them, and SOURCE.txt records where their source is.
param(
    [string]$Tag = "deckard-9.1-p9.2",
    [string]$Root = "C:\Users\jaska\jaskTV-build\deckard-ffmpeg",
    [string]$Out = "C:\Users\jaska\jaskTV-build\ffmpeg\deckard-9.1-p9.2",
    [int]$Jobs = 6,
    [switch]$Nvdec
)
$ErrorActionPreference = "Stop"
$src = Join-Path $Root "src"
if (-not (Test-Path $src)) {
    New-Item -ItemType Directory -Force -Path $Root | Out-Null
    git clone --depth 1 --branch $Tag https://github.com/timsoret/deckard-ffmpeg $src
    if ($LASTEXITCODE) { throw "git clone failed" }
}
$commit = (git -C $src rev-parse HEAD).Trim()

# The copy must sit in scripts\ (the script finds the source as its parent folder).
$script = Get-Content -Raw (Join-Path $src "scripts\build_win64_msvc.ps1")
$changes = @(
    @('"--disable-network",', '"--enable-network", "--enable-schannel",'),
    @('"--enable-protocol=file,pipe",', '"--enable-protocol=file,pipe,http,https,tcp,tls,crypto,httpproxy",'),
    @('$filters  = "scale,', '$filters  = "atempo,scale,')
)
foreach ($c in $changes) {
    if (-not $script.Contains($c[0])) { throw "Deckard's build script changed: no '$($c[0])'. Update tools\deckard-ffmpeg.ps1 for tag $Tag." }
    $script = $script.Replace($c[0], $c[1])
}
$copy = Join-Path $src "scripts\build_win64_msvc_jasktv.ps1"
Set-Content -Path $copy -Value $script -Encoding UTF8

$buildArgs = @{ OutDir = $Out; WorkDir = (Join-Path $Root "build"); Jobs = $Jobs }
if ($Nvdec) { $buildArgs.EnableNvidiaCuda = $true }
& $copy @buildArgs
if (-not (Test-Path (Join-Path $Out "bin\avcodec-63.dll"))) { throw "Deckard's build left no bin\avcodec-63.dll in $Out" }

Copy-Item (Join-Path $src "COPYING.LGPLv2.1") (Join-Path $Out "COPYING.LGPLv2.1") -Force
Set-Content -Path (Join-Path $Out "SOURCE.txt") -Encoding UTF8 -Value @"
Deckard FFmpeg (deckard-ffmpeg), LGPL-2.1-or-later.
Source: https://github.com/timsoret/deckard-ffmpeg tag $Tag (commit $commit)
Built by jaskTV's tools/deckard-ffmpeg.ps1 with Deckard's scripts/build_win64_msvc.ps1, changed to enable the network
protocols (http, https, tcp, tls, crypto, httpproxy) and the atempo filter$(if ($Nvdec) { ', with -EnableNvidiaCuda' }).
"@
Write-Host "Deckard FFmpeg is in $Out. Build the client with: DECKARD=1 tools/rune.sh"
