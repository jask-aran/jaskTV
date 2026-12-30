<#
.SYNOPSIS
  Builds the Rune client (clients/rune) as an Android / Android TV APK entirely on the Windows side:
  Windows cargo/rustc, Windows NDK clang, Windows JDK 21 kotlinc/aapt2/d8/apksigner. No compilation
  happens in WSL (WSL must never run heavy builds). Windows-side counterpart of tools/rune-android.sh,
  which uses the same pinned Rune revision and the same patches (clients/rune/native).
  tools/rune.sh builds the desktop and web apps on the same Rune and patches.

.DESCRIPTION
  From WSL (the usual way to run it):
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/rune-android-win.ps1")" -Abi x86_64
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(wslpath -w "$PWD/tools/rune-android-win.ps1")" -Abi arm64-v8a,x86_64 -InstallDeps

  Or from a Windows PowerShell prompt, from the jaskTV checkout:
    .\tools\rune-android-win.ps1 -Abi x86

  The client is built inside a dedicated Rune checkout (default
  C:\Users\jaska\jaskTV-build\rune-android-6e57ad7, separate from the desktop build's
  C:\Users\jaska\jaskTV-build\rune) copied in as examples/jasktv, sharing Rune's patches and profile.
  clients/rune and rust/ are synced from -Repo (default: this script's repository, so a WSL UNC path
  when invoked that way) into Windows-local copies first; cargo then runs in the Windows checkout.
  Pinned revision: 6e57ad774e94b3409cd24ba138678b43e7e9ff5a (override with -RuneRev / $env:RUNE_REV).

  ABIs: arm64-v8a (real Fire TV), x86_64 (jask_phone emulator), x86 (jasktv_firetv emulator,
  a 32-bit Android TV image), armeabi-v7a. Comma-separate several to build more than one APK.
  Output APKs land in -OutDir (default C:\Users\jaska\jaskTV-build\rune-android-out) and are also
  copied best-effort back to <Repo>\.local\android\ so the usual WSL-side install commands work.

  Signing uses the debug keystore (copied from <Repo>\.local\rune-android-debug.keystore into the
  cache when present, generated with JDK keytool when not), alias androiddebugkey / pass android,
  like tools/rune-android.sh. For another key: -Keystore <path> -KeystorePass <pass> -KeyAlias <alias>.

  -InstallDeps installs missing pieces on the Windows side only: rustup Android targets for the
  requested ABIs and, via sdkmanager, the pinned NDK / platform / build-tools when absent.
  Without it, a missing piece fails with the exact command to run.

  -SkipCargo reuses an existing libjasktv_rune.so in the Rune checkout target dir (Kotlin/packaging
  iteration without rebuilding Rust; -Tooling has no effect with it, the reused .so decides).
  -SkipSoCheck skips the .so symbol/DT_NEEDED verification.

  -Tooling builds libjasktv_rune.so with Rune's live-inspect tooling compiled in
  (cargo --features tooling on the jasktv package, i.e. rune/tooling) and names the APKs
  jasktv-rune-<abi>-tooling.apk. At runtime on Android, set the endpoint before launch, then
  forward it: adb -s <serial> shell setprop debug.jasktv.inspect localabstract:rune-inspect,
  launch the app, adb -s <serial> forward tcp:9222 localabstract:rune-inspect. Default builds
  are unchanged and never open the inspect socket.
  -PreflightOnly stops after resolving/checking the Windows toolchain (repo, JDK, cargo, SDK/NDK,
  Rust targets) without cloning Rune or compiling anything. -StopAfterKotlin stops after the
  Kotlin compile + d8 step (resources/Kotlin verified, no cargo build run).

  Media3/ExoPlayer 1.5.0 (Kotlin ExoPlayer host, the sole Android player) resolves like ZXing below: AARs/jars are copied
  from the Windows Gradle cache (%USERPROFILE%\.gradle\...\files-2.1) into the cache dir when present,
  otherwise downloaded (androidx.* from https://maven.google.com - androidx.media3 is NOT on Maven
  Central; OkHttp/Okio/Guava from repo1.maven.org). Extracted classes.jar files join the kotlinc
  classpath and the d8 inputs; library res/ is compiled/linked with --extra-packages R generation.
#>
param(
  [string]$Abi = 'arm64-v8a',
  [switch]$Names,
  [switch]$Quick,
  [switch]$Debug,
  [switch]$Tooling,
  [switch]$SkipCargo,
  [switch]$SkipSoCheck,
  [switch]$InstallDeps,
  [switch]$PreflightOnly,
  [switch]$StopAfterKotlin,
  [string]$Repo = '',
  [string]$RuneDir = '',
  [string]$RustCoreDir = '',
  [string]$Sdk = '',
  [string]$NdkDir = '',
  [string]$Jdk = 'C:\Users\jaska\jaskTV-build\toolchain\jdk-21.0.13+9',
  [string]$OutDir = '',
  [string]$CacheDir = '',
  [string]$RuneRev = '',
  [string]$PlatformName = 'android-35',
  [string]$BuildToolsVersion = '',
  [string]$KotlinCompilerDir = '',
  [string]$Keystore = '',
  [string]$KeystorePass = 'android',
  [string]$KeyAlias = 'androiddebugkey',
  [string]$ZxingJar = ''
)
$ErrorActionPreference = 'Continue'   # native exit codes are checked explicitly (PS 5.1 turns stderr into terminating errors otherwise)

function Log([string]$Msg) { Write-Host "[rune-android-win] $Msg" }
function Fail([string]$Msg) { throw "rune-android-win: $Msg" }
function Require-Path([string]$Path, [string]$What) {
  if (-not (Test-Path -LiteralPath $Path)) { Fail "$What not found: $Path" }
}
function Invoke-Native([string]$Exe, [string[]]$Argv, [string]$What) {
  Log $What
  & $Exe @Argv
  if ($LASTEXITCODE -ne 0) { Fail "$What failed with exit code $LASTEXITCODE (command: $Exe $($Argv -join ' '))" }
}
function Sync-Tree([string]$Src, [string]$Dst, [string]$What) {
  # robocopy /MIR mirrors (deletes extras), like rsync -a --delete; exit 0-7 is success.
  Log "sync $What -> $Dst"
  New-Item -ItemType Directory -Force -Path $Dst | Out-Null
  & robocopy.exe $Src $Dst /MIR /R:2 /W:2 /NFL /NDL /NJH /NJS /NP /XD target dist 2>$null | Out-Null
  if ($LASTEXITCODE -ge 8) { Fail "sync of $What failed (robocopy exit $LASTEXITCODE, $Src -> $Dst)" }
}

# --- Resolve repo / dirs -------------------------------------------------------
if (-not $RuneRev) { $RuneRev = if ($env:RUNE_REV) { $env:RUNE_REV } else { '6e57ad774e94b3409cd24ba138678b43e7e9ff5a' } }
if (-not $RuneDir) { $RuneDir = if ($env:RUNE) { $env:RUNE } else { 'C:\Users\jaska\jaskTV-build\rune-android-6e57ad7' } }
$buildRoot = Split-Path -Parent $RuneDir
if (-not $RustCoreDir) { $RustCoreDir = Join-Path $buildRoot 'jasktv-rust-android' }
if (-not $CacheDir) { $CacheDir = Join-Path $buildRoot 'rune-android-cache' }
if (-not $OutDir) { $OutDir = Join-Path $buildRoot 'rune-android-out' }
if (-not $Sdk) { $Sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { 'C:\Users\jaska\AppData\Local\Android\Sdk' } }

$repoCandidates = @()
if ($Repo) { $repoCandidates += $Repo }
if ($env:JASKTV_REPO) { $repoCandidates += $env:JASKTV_REPO }
if ($PSScriptRoot) { $repoCandidates += (Split-Path -Parent $PSScriptRoot) }
$repoCandidates += 'C:\Users\jaska\jaskTV-build\tree'
$repoCandidates += '\\wsl.localhost\Ubuntu\home\jask\jaskTV'
$Repo = $null
foreach ($cand in $repoCandidates) {
  if ($cand -and (Test-Path -LiteralPath (Join-Path $cand 'clients\rune\Cargo.toml'))) { $Repo = $cand; break }
}
if (-not $Repo) { Fail "no jaskTV repo found (looked in: $($repoCandidates -join ', ')); pass -Repo <path>" }
Log "repo: $Repo"
Log "Rune checkout (Windows): $RuneDir @ $RuneRev"

# --- ABI table ---------------------------------------------------------------
$abiTable = @{
  'arm64-v8a'   = @{ Target = 'aarch64-linux-android';  ClangPrefix = 'aarch64-linux-android' }
  'armeabi-v7a' = @{ Target = 'armv7-linux-androideabi'; ClangPrefix = 'armv7a-linux-androideabi' }
  'x86_64'      = @{ Target = 'x86_64-linux-android';   ClangPrefix = 'x86_64-linux-android' }
  'x86'         = @{ Target = 'i686-linux-android';     ClangPrefix = 'i686-linux-android' }
}
$abis = @($Abi -split '[,;\s]+' | ForEach-Object { $_.Trim() } | Where-Object { $_ })
if ($abis.Count -eq 0) { Fail "no ABI given (-Abi arm64-v8a|x86_64|x86|armeabi-v7a)" }
foreach ($a in $abis) { if (-not $abiTable.ContainsKey($a)) { Fail "unsupported ABI: $a (choose arm64-v8a, x86_64, x86 or armeabi-v7a)" } }
$cargoProfile = if ($Debug) { 'debug' } else { 'release' }   # not $profile (PowerShell automatic variable)
$minApi = 26

# --- JDK / Rust --------------------------------------------------------------
Require-Path (Join-Path $Jdk 'bin\java.exe') 'JDK 21 java (Android Studio JDK 25 breaks this build)'
$env:JAVA_HOME = $Jdk
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path $cargo)) { $cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue; if ($cargoCmd) { $cargo = $cargoCmd.Source } }
Require-Path $cargo 'Windows cargo (%USERPROFILE%\.cargo\bin\cargo.exe)'
$rustup = Join-Path (Split-Path -Parent $cargo) 'rustup.exe'

# --- SDK: platform, build-tools, NDK -----------------------------------------
function Highest-VersionDir([string]$Parent) {
  if (-not (Test-Path $Parent)) { return $null }
  $dirs = @(Get-ChildItem -LiteralPath $Parent -Directory | Where-Object { $_.Name -match '^\d+(\.\d+)*$' } | Sort-Object { [version]$_.Name })
  if ($dirs.Count -eq 0) { return $null }
  return $dirs[$dirs.Count - 1].FullName
}
$platformDir = Join-Path $Sdk "platforms\$PlatformName"
$androidJar = Join-Path $platformDir 'android.jar'
if (-not $BuildToolsVersion) {
  $btDir = Highest-VersionDir (Join-Path $Sdk 'build-tools')
  if ($btDir) { $BuildToolsVersion = Split-Path -Leaf $btDir } else { $BuildToolsVersion = '35.0.0' }
}
$buildToolsDir = Join-Path $Sdk "build-tools\$BuildToolsVersion"
function Test-NdkDir([string]$Dir) {
  return ($Dir -and (Test-Path (Join-Path $Dir 'toolchains\llvm\prebuilt\windows-x86_64\bin')))
}
function Highest-NdkDir {
  $parent = Join-Path $Sdk 'ndk'
  if (-not (Test-Path $parent)) { return $null }
  $dirs = @(Get-ChildItem -LiteralPath $parent -Directory | Where-Object { $_.Name -match '^\d+(\.\d+)*$' -and (Test-NdkDir $_.FullName) } | Sort-Object { [version]$_.Name })
  if ($dirs.Count -eq 0) { return $null }
  return $dirs[$dirs.Count - 1].FullName
}
$ndkExplicit = [bool]($NdkDir -or $env:ANDROID_NDK_HOME)
if (-not $NdkDir) {
  if ($env:ANDROID_NDK_HOME) { $NdkDir = $env:ANDROID_NDK_HOME }
  else { $NdkDir = Highest-NdkDir }
}
$missingSdkPackages = @()
if (-not (Test-Path $androidJar)) { $missingSdkPackages += "platforms;$PlatformName" }
if (-not (Test-Path (Join-Path $buildToolsDir 'aapt2.exe'))) { if (-not $missingSdkPackages.Contains("build-tools;$BuildToolsVersion")) { $missingSdkPackages += "build-tools;$BuildToolsVersion" } }
if (-not $ndkExplicit -and -not (Test-NdkDir $NdkDir)) { $missingSdkPackages += 'ndk;27.2.12479018' }
if ($missingSdkPackages.Count -gt 0) {
  if (-not $InstallDeps) {
    Fail "missing Android SDK pieces: $($missingSdkPackages -join ', ') under $Sdk. Re-run with -InstallDeps, or run: `"$Sdk\cmdline-tools\latest\bin\sdkmanager.bat`" --sdk_root=`"$Sdk`" $($missingSdkPackages -join ' ')"
  }
  $sdkmanager = Get-ChildItem -LiteralPath (Join-Path $Sdk 'cmdline-tools') -Recurse -Filter 'sdkmanager.bat' -ErrorAction SilentlyContinue | Select-Object -First 1
  if (-not $sdkmanager) { Fail "sdkmanager.bat not found under $Sdk\cmdline-tools; install Android cmdline-tools first" }
  Log "installing SDK packages via sdkmanager (Windows): $($missingSdkPackages -join ', ')"
  if (Test-Path (Join-Path $Sdk 'licenses\android-sdk-license')) {
    $sdkArgs = @("--sdk_root=$Sdk") + $missingSdkPackages
    Invoke-Native $sdkmanager.FullName $sdkArgs 'sdkmanager install'
  } else {
    Log 'accepting SDK licenses (piping y)...'
    1..30 | ForEach-Object { 'y' } | & $sdkmanager.FullName "--sdk_root=$Sdk" @($missingSdkPackages)
    if ($LASTEXITCODE -ne 0) { Fail "sdkmanager failed (exit $LASTEXITCODE); install manually: sdkmanager $($missingSdkPackages -join ' ')" }
  }
  if (-not $ndkExplicit) { $NdkDir = Highest-NdkDir }
  if (-not (Test-Path $androidJar)) { Fail "platform $PlatformName still missing after sdkmanager install ($platformDir)" }
}
Require-Path $androidJar "platform android.jar ($PlatformName)"
foreach ($tool in 'aapt2.exe', 'd8.bat', 'zipalign.exe', 'apksigner.bat') {
  Require-Path (Join-Path $buildToolsDir $tool) "build-tools $BuildToolsVersion $tool"
}
Require-Path $NdkDir 'Android NDK dir'
$ndkBin = Join-Path $NdkDir 'toolchains\llvm\prebuilt\windows-x86_64\bin'
if (-not (Test-Path $ndkBin)) { Fail "NDK windows toolchain bin not found: $ndkBin (is this a Windows NDK? a Linux NDK under $NdkDir will not work here)" }
Log "SDK: $Sdk | platform $PlatformName | build-tools $BuildToolsVersion | NDK $NdkDir"

# Rust Android targets (Windows rustup). Rune's rust-toolchain.toml pins a toolchain, so ask that
# toolchain (not rustup's default) whether the target is installed and add it there when missing.
$runeToolchain = ''
$runeToolchainFile = Join-Path $RuneDir 'rust-toolchain.toml'
if (Test-Path $runeToolchainFile) {
  $tcMatch = Select-String -LiteralPath $runeToolchainFile -Pattern '^\s*channel\s*=\s*"([^"]+)"' | Select-Object -First 1
  if ($tcMatch) { $runeToolchain = $tcMatch.Matches[0].Groups[1].Value }
}
$rustupTcArgs = @()
if ($runeToolchain) { $rustupTcArgs = @('--toolchain', $runeToolchain) }
$installedTargets = ''
if (Test-Path $rustup) {
  if ($rustupTcArgs.Count -gt 0) { $installedTargets = (& $rustup target list --installed @rustupTcArgs 2>$null) -join "`n" }
  else { $installedTargets = (& $rustup target list --installed 2>$null) -join "`n" }
}
foreach ($a in $abis) {
  $t = $abiTable[$a].Target
  if ($installedTargets -notlike "*$t*") {
    if (-not $InstallDeps) { Fail "Rust target $t not installed for Windows rustup toolchain '$runeToolchain'. Re-run with -InstallDeps, or run: `"$rustup`" target add $t $($rustupTcArgs -join ' ')" }
    Invoke-Native $rustup (@('target', 'add', $t) + $rustupTcArgs) "rustup target add $t (Windows)"
  }
}

if ($PreflightOnly) {
  Log "preflight OK: repo, JDK 21, Windows cargo, SDK tools and Rust targets for $($abis -join ', ') are ready (nothing compiled, Rune checkout untouched)"
  return
}

# --- Rune checkout: pinned rev + patches -------------------------------------
$git = (Get-Command git -ErrorAction SilentlyContinue).Source
if (-not $git) { Fail 'git not found on Windows PATH (install Git for Windows; tools/rune.sh needs it too)' }
New-Item -ItemType Directory -Force -Path $buildRoot | Out-Null
if (-not (Test-Path (Join-Path $RuneDir '.git'))) {
  Log "cloning Rune into $RuneDir (Windows side)"
  Invoke-Native $git @('clone', 'https://github.com/anomalyco/rune', $RuneDir) 'git clone Rune'
  Invoke-Native $git @('-C', $RuneDir, 'checkout', $RuneRev) "git checkout $RuneRev"
}
$head = (& $git -C $RuneDir rev-parse HEAD 2>$null)
$want = (& $git -C $RuneDir rev-parse "$RuneRev^{commit}" 2>$null)
if (-not $want) {
  Log "pinned rev $RuneRev not present locally; fetching it"
  & $git -C $RuneDir fetch origin $RuneRev 2>$null | Out-Null
  $want = (& $git -C $RuneDir rev-parse "$RuneRev^{commit}" 2>$null)
}
if (-not $want -or $head -ne $want) {
  Fail "Rune checkout at $RuneDir is not at pinned rev $RuneRev (HEAD=$head). Point -RuneDir at a checkout at that rev, or check out $RuneRev there yourself; patches are then applied on top."
}
# Copy the client in as examples/jasktv (mirrors tools/rune.sh / rune-android.sh).
Sync-Tree (Join-Path $Repo 'clients\rune') (Join-Path $RuneDir 'examples\jasktv') 'clients/rune'
# Patches (clients/rune/native, in name order, as tools/rune-android.sh), applied idempotently via a
# per-patch content-hash marker (.jasktv-patches/applied/<name>.sha256). The marker is the
# authority: the reverse-check heuristic alone breaks when a later patch overlaps an
# earlier patch's files (powervr-swapchain under present-bounded), so a matching marker
# skips without any check, and a mismatched marker is an error, never a silent skip.
$patchDir = Join-Path $RuneDir '.jasktv-patches'
$markerDir = Join-Path $patchDir 'applied'
New-Item -ItemType Directory -Force -Path $markerDir | Out-Null
foreach ($p in (Get-ChildItem -LiteralPath (Join-Path $Repo 'clients\rune\native') -Filter '*.patch' | Sort-Object Name | ForEach-Object { $_.BaseName })) {
  $patchSrc = Join-Path $Repo "clients\rune\native\$p.patch"
  Require-Path $patchSrc "Rune patch $p"
  $patchDst = Join-Path $patchDir "$p.patch"
  Copy-Item -LiteralPath $patchSrc -Destination $patchDst -Force
  $hash = (Get-FileHash -LiteralPath $patchDst -Algorithm SHA256).Hash.ToLowerInvariant()
  $marker = Join-Path $markerDir "$p.sha256"
  if (Test-Path $marker) {
    $marked = ([IO.File]::ReadAllText($marker)).Trim().ToLowerInvariant()
    if ($marked -eq $hash) { Log "patch already applied: $p"; continue }
    Fail "patch $p changed since it was applied (marker hashes to $marked, current patch to $hash). Reset the Rune checkout at $RuneDir to the pinned rev, delete $markerDir, and rebuild so every patch re-applies in order."
  }
  & $git -C $RuneDir apply --reverse --check --ignore-space-change $patchDst 2>$null | Out-Null
  if ($LASTEXITCODE -eq 0) {
    [IO.File]::WriteAllText($marker, "$hash`n", (New-Object Text.UTF8Encoding($false)))
    Log "patch already applied: $p"
  } else {
    Invoke-Native $git @('-C', $RuneDir, 'apply', '--ignore-space-change', $patchDst) "apply patch $p"
    [IO.File]::WriteAllText($marker, "$hash`n", (New-Object Text.UTF8Encoding($false)))
    Log "patch applied: $p"
  }
}
# jasktv core (rust/) as a Windows-local copy beside the checkout, like tools/rune.sh's jasktv-rust.
Sync-Tree (Join-Path $Repo 'rust') $RustCoreDir 'rust (jasktv core)'
# The app's key for OpenSubtitles, which stays out of the source.
$subtitlesKey = Join-Path $Repo '.local\opensubtitles-key'
if (-not $env:JASKTV_OPENSUBTITLES_KEY -and (Test-Path $subtitlesKey)) { $env:JASKTV_OPENSUBTITLES_KEY = [IO.File]::ReadAllText($subtitlesKey).Trim() }
$jaskCargoPath = Join-Path $RuneDir 'examples\jasktv\Cargo.toml'
$jaskToml = [IO.File]::ReadAllText($jaskCargoPath)
$coreWinPath = $RustCoreDir.Replace('\', '/')
if ($jaskToml.Contains('path = "../../rust/core"')) {
  $jaskToml = $jaskToml.Replace('path = "../../rust/core"', "path = `"$coreWinPath/core`"")
} elseif ($jaskToml -match 'path = "[^"]*rust/core"') {
  $jaskToml = [regex]::Replace($jaskToml, 'path = "[^"]*rust/core"', "path = `"$coreWinPath/core`"")
} else { Fail "jasktv-core path dependency not found in $jaskCargoPath" }
[IO.File]::WriteAllText($jaskCargoPath, $jaskToml, (New-Object Text.UTF8Encoding($false)))
$runeTomlPath = Join-Path $RuneDir 'Cargo.toml'
$runeToml = [IO.File]::ReadAllText($runeTomlPath)
if ($runeToml -notlike '*"examples/jasktv"*') {
  if (-not $runeToml.Contains('"examples/hello",')) { Fail '"examples/hello", anchor not found in Rune Cargo.toml; add "examples/jasktv" to workspace members manually' }
  $runeToml = $runeToml.Replace('"examples/hello",', "`"examples/hello`",`n    `"examples/jasktv`",")
  [IO.File]::WriteAllText($runeTomlPath, $runeToml, (New-Object Text.UTF8Encoding($false)))
  Log 'added examples/jasktv to Rune workspace members'
}

# --- Cached artifacts: ZXing, debug keystore, kotlinc ------------
New-Item -ItemType Directory -Force -Path $CacheDir | Out-Null
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
function Resolve-Artifact([string]$ParamPath, [string[]]$Candidates, [string]$CacheName, [string]$Url, [string]$What) {
  $cachePath = Join-Path $CacheDir $CacheName
  if ($ParamPath) { Require-Path $ParamPath $What; return $ParamPath }
  if (Test-Path $cachePath) { return $cachePath }
  foreach ($cand in $Candidates) {
    if ($cand -and (Test-Path -LiteralPath $cand)) {
      Log "caching $What from $cand"
      Copy-Item -LiteralPath $cand -Destination $cachePath -Force
      return $cachePath
    }
  }
  Log "downloading $What from $Url"
  Invoke-WebRequest -Uri $Url -OutFile $cachePath -UseBasicParsing
  return $cachePath
}
$zxingPath = Resolve-Artifact $ZxingJar @((Join-Path $Repo '.local\zxing-core-3.5.3.jar')) 'zxing-core-3.5.3.jar' 'https://repo1.maven.org/maven2/com/google/zxing/core/3.5.3/core-3.5.3.jar' 'ZXing jar'

# --- Media3/ExoPlayer 1.5.0 + OkHttp data source -----------------------------------------------
# Same pinned set as tools/rune-android.sh: the media3 artifacts the Compose app uses
# (tag compose-final, gradle/libs.versions.toml media3=1.5.0, app/build.gradle.kts) plus their POM runtime transitives at
# the versions Media3 1.5.0 asks for (not Gradle-upgraded): guava/annotation/collection/core/media/
# recyclerview/customview/exifinterface/concurrent-futures, and OkHttp 4.12.0 + Okio 3.6.0 for
# media3-datasource-okhttp. androidx.* is on Google Maven only (repo1.maven.org returns 404 for
# androidx.media3); Guava/OkHttp/Okio come from Maven Central.
# Deliberately NOT included: media3-session + androidx.media (unused by the host; their colliding
# resource tables fail aapt2 link), com.google.guava:listenablefuture (the 9999 stub / 1.0 jar
# duplicates ListenableFuture, which guava-33.3.1-android.jar already carries - a d8 duplicate-class
# error), and lifecycle-runtime/lifecycle-common (androidx.core runtime transitives; the core classes
# media3 uses - NotificationCompat, ContextCompat, ViewCompat - do not need them, d8 may warn).
$googleMaven = 'https://maven.google.com'
$centralMaven = 'https://repo1.maven.org/maven2'
function Resolve-Dep([string]$RelPath, [string]$Base) {
  $file = Split-Path -Leaf $RelPath
  $dest = Join-Path $CacheDir $file
  if (Test-Path -LiteralPath $dest) { return $dest }
  $gradleRel = (Split-Path -Parent $RelPath).Replace('/', '\')
  $gradleDir = Join-Path $env:USERPROFILE ".gradle\caches\modules-2\files-2.1\$gradleRel"
  $hit = $null
  if (Test-Path -LiteralPath $gradleDir) { $hit = Get-ChildItem -LiteralPath $gradleDir -Recurse -Filter $file -ErrorAction SilentlyContinue | Select-Object -First 1 }
  if ($hit) { Log "caching $file from Gradle cache $($hit.FullName)"; Copy-Item -LiteralPath $hit.FullName -Destination $dest -Force; return $dest }
  Log "downloading $file from $Base/$RelPath"
  Invoke-WebRequest -Uri "$Base/$RelPath" -OutFile $dest -UseBasicParsing
  return $dest
}
$tarExeEarly = (Get-Command tar -ErrorAction SilentlyContinue).Source
if (-not $tarExeEarly) { Fail 'tar.exe (Windows bsdtar) not found; needed to extract classes.jar/res from Media3 AARs' }
$mediaJars = @()
$mediaResDirs = @()
$mediaExtractRoot = Join-Path $CacheDir 'media3'
New-Item -ItemType Directory -Force -Path $mediaExtractRoot | Out-Null
$mediaAars = @(
  'androidx/media3/media3-common/1.5.0/media3-common-1.5.0.aar',
  'androidx/media3/media3-container/1.5.0/media3-container-1.5.0.aar',
  'androidx/media3/media3-database/1.5.0/media3-database-1.5.0.aar',
  'androidx/media3/media3-datasource/1.5.0/media3-datasource-1.5.0.aar',
  'androidx/media3/media3-datasource-okhttp/1.5.0/media3-datasource-okhttp-1.5.0.aar',
  'androidx/media3/media3-decoder/1.5.0/media3-decoder-1.5.0.aar',
  'androidx/media3/media3-exoplayer/1.5.0/media3-exoplayer-1.5.0.aar',
  'androidx/media3/media3-exoplayer-dash/1.5.0/media3-exoplayer-dash-1.5.0.aar',
  'androidx/media3/media3-exoplayer-hls/1.5.0/media3-exoplayer-hls-1.5.0.aar',
  'androidx/media3/media3-exoplayer-rtsp/1.5.0/media3-exoplayer-rtsp-1.5.0.aar',
  'androidx/media3/media3-extractor/1.5.0/media3-extractor-1.5.0.aar',
  'androidx/media3/media3-ui/1.5.0/media3-ui-1.5.0.aar',
  'androidx/core/core/1.8.0/core-1.8.0.aar',
  'androidx/recyclerview/recyclerview/1.3.0/recyclerview-1.3.0.aar',
  'androidx/customview/customview/1.0.0/customview-1.0.0.aar',
  'androidx/customview/customview-poolingcontainer/1.0.0/customview-poolingcontainer-1.0.0.aar',
  'androidx/exifinterface/exifinterface/1.3.6/exifinterface-1.3.6.aar',
  'androidx/annotation/annotation-experimental/1.3.1/annotation-experimental-1.3.1.aar',
  'androidx/versionedparcelable/versionedparcelable/1.1.1/versionedparcelable-1.1.1.aar'
)
foreach ($rel in $mediaAars) {
  $depAar = Resolve-Dep $rel $googleMaven
  $artVer = [IO.Path]::GetFileNameWithoutExtension((Split-Path -Leaf $rel))
  $dir = Join-Path $mediaExtractRoot $artVer
  if (-not (Test-Path (Join-Path $dir '.ok'))) {
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force }
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    & $tarExeEarly -xf $depAar -C $dir 'classes.jar' 2>$null | Out-Null
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path (Join-Path $dir 'classes.jar'))) { Fail "extracting classes.jar from $(Split-Path -Leaf $rel) failed (tar exit $LASTEXITCODE): $depAar" }
    & $tarExeEarly -xf $depAar -C $dir 'res/*' 2>$null | Out-Null
    # Many AARs carry no res/ (tar then exits nonzero and extracts nothing); that is fine, handled below.
    New-Item -ItemType File -Force -Path (Join-Path $dir '.ok') | Out-Null
  }
  $mediaJars += (Join-Path $dir 'classes.jar')
  $resDir = Join-Path $dir 'res'
  if (Get-ChildItem -LiteralPath $resDir -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1) { $mediaResDirs += $resDir }
}
foreach ($rel in @('androidx/annotation/annotation-jvm/1.6.0/annotation-jvm-1.6.0.jar', 'androidx/collection/collection/1.2.0/collection-1.2.0.jar', 'androidx/concurrent/concurrent-futures/1.0.0/concurrent-futures-1.0.0.jar')) {
  $mediaJars += Resolve-Dep $rel $googleMaven
}
foreach ($rel in @('com/google/guava/guava/33.3.1-android/guava-33.3.1-android.jar', 'com/google/guava/failureaccess/1.0.2/failureaccess-1.0.2.jar', 'com/squareup/okhttp3/okhttp/4.12.0/okhttp-4.12.0.jar', 'com/squareup/okio/okio-jvm/3.6.0/okio-jvm-3.6.0.jar')) {
  $mediaJars += Resolve-Dep $rel $centralMaven
}
Log "Media3: $($mediaJars.Count) classes/jars for kotlinc+d8, $($mediaResDirs.Count) library res dirs"

if ($Keystore) { Require-Path $Keystore 'signing keystore (-Keystore)' }
else {
  $Keystore = Join-Path $CacheDir 'rune-android-debug.keystore'
  if (-not (Test-Path $Keystore)) {
    $repoKs = Join-Path $Repo '.local\rune-android-debug.keystore'
    if (Test-Path $repoKs) { Copy-Item -LiteralPath $repoKs -Destination $Keystore -Force; Log "copied debug keystore from $repoKs" }
    else {
      $keytool = Join-Path $Jdk 'bin\keytool.exe'
      Require-Path $keytool 'JDK keytool (to generate the debug keystore)'
      Invoke-Native $keytool @('-genkeypair', '-noprompt', '-keystore', $Keystore, '-storepass', 'android', '-keypass', 'android', '-alias', 'androiddebugkey', '-keyalg', 'RSA', '-keysize', '2048', '-validity', '10000', '-dname', 'CN=jaskTV Debug') 'keytool generate debug keystore'
      $KeystorePass = 'android'; $KeyAlias = 'androiddebugkey'
    }
  }
}

# Kotlin compiler: the repo's .local/kotlin-compiler dist is a plain Java distribution (compiler jar +
# stdlib), so copy it to the Windows cache and invoke JDK java.exe directly on kotlin-compiler.jar.
# Do NOT go through kotlinc-jvm.bat: cmd/PowerShell mangles the ';'-separated -classpath argument
# (the .bat loop splits it, so trailing jars become source entries and stdlib references go missing).
$kotlinDir = ''
foreach ($cand in @($KotlinCompilerDir, $env:KOTLINC_HOME, (Join-Path $CacheDir 'kotlinc'), (Join-Path $Repo '.local\kotlin-compiler\kotlinc'))) {
  if ($cand -and (Test-Path (Join-Path $cand 'lib\kotlin-compiler.jar'))) { $kotlinDir = $cand; break }
}
if (-not $kotlinDir) {
  Fail "no Kotlin compiler dist found (expected lib\kotlin-compiler.jar; the repo's .local\kotlin-compiler\kotlinc under -Repo has one), or pass -KotlinCompilerDir / set KOTLINC_HOME."
}
if ($kotlinDir -ne (Join-Path $CacheDir 'kotlinc')) {
  $cacheKotlin = Join-Path $CacheDir 'kotlinc'
  Log "copying Kotlin compiler dist $kotlinDir -> $cacheKotlin (one-off, Windows-local)"
  Sync-Tree $kotlinDir $cacheKotlin 'kotlinc dist'
  $kotlinDir = $cacheKotlin
}
$kotlinCompilerJar = Join-Path $kotlinDir 'lib\kotlin-compiler.jar'
$kotlinStdlib = Join-Path $kotlinDir 'lib\kotlin-stdlib.jar'
Require-Path $kotlinCompilerJar 'kotlin-compiler.jar'
Require-Path $kotlinStdlib 'kotlin-stdlib.jar'
$javaExe = Join-Path $Jdk 'bin\java.exe'

# --- Shared Android packaging inputs (resources, Kotlin) ---------------------
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$workRoot = Join-Path $OutDir '_work'
New-Item -ItemType Directory -Force -Path $workRoot | Out-Null
$aapt2 = Join-Path $buildToolsDir 'aapt2.exe'
$resZip = Join-Path $workRoot 'res.zip'
Invoke-Native $aapt2 @('compile', '--dir', (Join-Path $Repo 'clients\rune\android\res'), '-o', $resZip) 'aapt2 compile resources'
Require-Path $resZip 'aapt2 compiled resources'
$libResZips = @()
$libResIdx = 0
foreach ($resDir in $mediaResDirs) {
  $libResIdx++
  $libZip = Join-Path $workRoot "media3-lib-$libResIdx.zip"
  Invoke-Native $aapt2 @('compile', '--dir', $resDir, '-o', $libZip) "aapt2 compile Media3 library resources ($resDir)"
  $libResZips += $libZip
}
# Library manifests declare no components (package, minSdkVersion 21 - below this app's $minApi - and
# ACCESS_NETWORK_STATE, already in the app manifest), so there is no manifest merge; resources only.
# --extra-packages also generates R.java under each library package: AAR classes.jar files reference
# their own R$styleable/R$layout (PlayerView inflates media3-ui layouts), which would otherwise be missing.
$rgenDir = Join-Path $workRoot 'rgen'
if (Test-Path -LiteralPath $rgenDir) { Remove-Item -LiteralPath $rgenDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $rgenDir | Out-Null
$baseApk = Join-Path $workRoot 'base.apk'
$linkArgs = @('link', '-I', $androidJar, '--manifest', (Join-Path $Repo 'clients\rune\android\AndroidManifest.xml'), '--java', $rgenDir)
foreach ($extraPkg in @('androidx.core','androidx.media3.exoplayer','androidx.media3.ui','androidx.customview','androidx.recyclerview')) {
  $linkArgs += @('--extra-packages', $extraPkg)
}
$linkArgs += $libResZips + @($resZip, '-o', $baseApk)
Invoke-Native $aapt2 $linkArgs 'aapt2 link (base APK + Media3 library resources)'
Require-Path $baseApk 'aapt2 linked base APK'
# Compile the generated R.java into r.jar for the Kotlin classpath + d8 (--release 8: old enough for d8).
$rFiles = @(Get-ChildItem -LiteralPath $rgenDir -Recurse -Filter 'R.java' | ForEach-Object { $_.FullName })
if ($rFiles.Count -eq 0) { Fail "aapt2 link produced no R.java under $rgenDir" }
$javacExe = Join-Path $Jdk 'bin\javac.exe'
Require-Path $javacExe 'JDK javac (to compile aapt2-generated R.java for Media3)'
$rClassesDir = Join-Path $workRoot 'r-classes'
if (Test-Path -LiteralPath $rClassesDir) { Remove-Item -LiteralPath $rClassesDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path $rClassesDir | Out-Null
Invoke-Native $javacExe (@('--release', '8', '-d', $rClassesDir) + $rFiles) 'javac generated R.java (app + Media3/library R classes)'
$jarExeEarly = Join-Path $Jdk 'bin\jar.exe'
Require-Path $jarExeEarly 'JDK jar (to package generated R classes)'
$rJar = Join-Path $workRoot 'r.jar'
if (Test-Path $rJar) { Remove-Item -LiteralPath $rJar -Force }
Invoke-Native $jarExeEarly @('cf', $rJar, '-C', $rClassesDir, '.') 'jar generated R classes'
$mediaJars += $rJar

$kotlinSources = @()
$kotlinSources += @(Get-ChildItem -LiteralPath (Join-Path $RuneDir 'crates\rune\android\src\main\java\dev\rune') -Recurse -Filter '*.kt' | ForEach-Object { $_.FullName })
# Client Kotlin from the synced Windows copy (examples/jasktv), not the repo path (possibly UNC).
$syncedClientSrc = Join-Path $RuneDir 'examples\jasktv\android\src'
$clientSources = @(Get-ChildItem -LiteralPath $syncedClientSrc -Recurse -Filter '*.kt' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
if ($clientSources.Count -eq 0) {
  Log "no Kotlin sources under synced $syncedClientSrc; falling back to repo clients/rune/android/src"
  $clientSources = @(Get-ChildItem -LiteralPath (Join-Path $Repo 'clients\rune\android\src') -Recurse -Filter '*.kt' -ErrorAction SilentlyContinue | ForEach-Object { $_.FullName })
}
$kotlinSources += $clientSources
if ($kotlinSources.Count -eq 0) { Fail 'no Kotlin sources found under Rune dev/rune or clients/rune/android/src' }
$classesJar = Join-Path $workRoot 'classes.jar'
if (Test-Path $classesJar) { Remove-Item -LiteralPath $classesJar -Force }
# Direct java.exe (no cmd/.bat layer): the ';' classpath arrives as ONE argument. kotlin-stdlib is on
# the compilation classpath explicitly so stdlib extensions (abs, round, let, runCatching...) resolve.
$compileClasspath = (@($androidJar, $zxingPath, $kotlinStdlib) + $mediaJars) -join ';'
Invoke-Native $javaExe (@('-Xmx1g', '-cp', $kotlinCompilerJar, 'org.jetbrains.kotlin.cli.jvm.K2JVMCompiler', '-classpath', $compileClasspath, '-jvm-target', '11', '-d', $classesJar) + $kotlinSources) 'kotlinc compile Kotlin (Windows java.exe direct, JDK 21)'
$jarExe = Join-Path $Jdk 'bin\jar.exe'
$classList = & $jarExe tf $classesJar 2>$null
foreach ($wantClass in 'app/jasktv/rune/JaskActivity.class', 'dev/rune/RuneActivity.class') {
  if (($classList -join "`n") -notlike "*$wantClass*") { Fail "kotlinc did not build $wantClass" }
}
Log 'verified classes.jar contains JaskActivity and RuneActivity'
$dexDir = Join-Path $workRoot 'dex'
New-Item -ItemType Directory -Force -Path $dexDir | Out-Null
Get-ChildItem -LiteralPath $dexDir -Filter '*.dex' -ErrorAction SilentlyContinue | Remove-Item -Force
$d8 = Join-Path $buildToolsDir 'd8.bat'
Invoke-Native $d8 (@('--lib', $androidJar, '--min-api', "$minApi", '--output', $dexDir, $classesJar, $kotlinStdlib, $zxingPath) + $mediaJars) 'd8 dex (+ Media3)'
if (-not (Get-ChildItem -LiteralPath $dexDir -Filter '*.dex' -ErrorAction SilentlyContinue)) { Fail 'd8 produced no .dex files' }
if ($StopAfterKotlin) {
  Log 'stopping after Kotlin compile + d8 (-StopAfterKotlin); cargo/Rust build not run'
  return
}

# --- .so verification ---------------------------------------------------------
function Test-SoFallback([string]$So, [string]$Clang, [string]$Nm, [string]$Readelf) {
  # PowerShell equivalent of Rune's check_android_so.py (Python's subprocess cannot exec NDK .cmd wrappers).
  $defined = & $Nm -D --defined-only $So 2>$null
  if (($defined -join "`n") -notlike '*JNI_OnLoad*') { Fail "required exported symbol missing from libjasktv_rune.so: JNI_OnLoad" }
  $provided = @{}
  foreach ($line in $defined) { $parts = $line -split '\s+'; if ($parts.Count -ge 3) { $provided[$parts[2].Split('@')[0]] = $true } }
  $queue = New-Object System.Collections.Queue
  $seen = @{}
  foreach ($line in (& $Readelf -d $So 2>$null)) { if ($line -match '\(NEEDED\).*\[([^\]]+)\]') { $queue.Enqueue($Matches[1].Trim()) } }
  while ($queue.Count -gt 0) {
    $lib = [string]$queue.Dequeue()
    if ($seen.ContainsKey($lib)) { continue }
    $seen[$lib] = $true
    $resolved = (& $Clang "-print-file-name=$lib" 2>$null | Select-Object -First 1)
    if (-not $resolved -or $resolved.Trim() -eq $lib -or -not (Test-Path $resolved.Trim())) {
      Fail "DT_NEEDED library not found in NDK sysroot: $lib"
    }
    $resolved = $resolved.Trim()
    foreach ($line in (& $Nm -D --defined-only $resolved 2>$null)) { $parts = $line -split '\s+'; if ($parts.Count -ge 3) { $provided[$parts[2].Split('@')[0]] = $true } }
    foreach ($line in (& $Readelf -d $resolved 2>$null)) { if ($line -match '\(NEEDED\).*\[([^\]]+)\]') { $queue.Enqueue($Matches[1].Trim()) } }
  }
  $missing = @()
  foreach ($line in (& $Nm -D --undefined-only $So 2>$null)) {
    $parts = $line -split '\s+'
    if ($parts.Count -eq 2 -and $parts[0] -eq 'U') {
      $sym = $parts[1].Split('@')[0]
      if (-not $provided.ContainsKey($sym)) { $missing += $sym }
    }
  }
  if ($missing.Count -gt 0) { Fail "unresolved strong undefined symbols in libjasktv_rune.so: $($missing -join ', ')" }
  Log "verified libjasktv_rune.so: JNI_OnLoad present, DT_NEEDED resolved in NDK sysroot, no unresolved strong symbols ($($seen.Count) libraries)"
}
function Test-So([string]$So, [string]$Clang, [string]$Nm, [string]$Readelf) {
  if ($SkipSoCheck) { Log 'skipping .so check (-SkipSoCheck)'; return }
  $pyExe = $null; $pyPrefix = @()
  $pyCmd = Get-Command python -ErrorAction SilentlyContinue
  if ($pyCmd) { $pyExe = $pyCmd.Source }
  elseif (Get-Command py -ErrorAction SilentlyContinue) { $pyExe = (Get-Command py).Source; $pyPrefix = @('-3') }
  $checkPy = Join-Path $RuneDir 'scripts\check_android_so.py'
  if ($pyExe -and (Test-Path $checkPy)) {
    Log "checking .so with Rune's check_android_so.py (python)"
    $pyArgs = @($checkPy, '--so', $So, '--clang', $Clang, '--nm', $Nm, '--readelf', $Readelf, '--require-symbol', 'JNI_OnLoad')
    if ($pyPrefix.Count -gt 0) { $pyArgs = @($pyPrefix) + $pyArgs }
    & $pyExe @pyArgs
    if ($LASTEXITCODE -eq 0) { return }
    Log 'python .so check failed or unavailable on Windows (Python cannot exec NDK .cmd clang wrappers); falling back to the PowerShell llvm-nm/readelf check'
  } else {
    Log 'no Windows python found; using the PowerShell .so check'
  }
  Test-SoFallback $So $Clang $Nm $Readelf
}

# --- Per-ABI: Rust build, native lib staging, zip, sign --------------------------
foreach ($a in $abis) {
  $info = $abiTable[$a]
  $target = $info.Target
  $clang = Join-Path $ndkBin "$($info.ClangPrefix)${minApi}-clang.cmd"
  if (-not (Test-Path $clang)) { $clang = Join-Path $ndkBin "$($info.ClangPrefix)${minApi}-clang.exe" }
  Require-Path $clang "NDK clang for $a (API $minApi)"
  $llvmAr = Join-Path $ndkBin 'llvm-ar.exe'; $llvmNm = Join-Path $ndkBin 'llvm-nm.exe'
  $llvmReadelf = Join-Path $ndkBin 'llvm-readelf.exe'; $llvmStrip = Join-Path $ndkBin 'llvm-strip.exe'
  foreach ($t in $llvmAr, $llvmNm, $llvmReadelf, $llvmStrip) { Require-Path $t "NDK llvm tool $t" }

  $so = Join-Path $RuneDir "target\$target\$cargoProfile\libjasktv_rune.so"
  if ($SkipCargo) {
    Require-Path $so "existing libjasktv_rune.so (-SkipCargo)"
    Log "skipping cargo build (-SkipCargo); reusing $so"
  } else {
    $targetEnv = $target.Replace('-', '_')
    $cargoLinkerVar = 'CARGO_TARGET_' + $targetEnv.ToUpper() + '_LINKER'
    Set-Item -Path "env:CC_$targetEnv" -Value $clang
    $cxx = $clang.Replace('-clang.cmd', '-clang++.cmd').Replace('-clang.exe', '-clang++.exe')
    if (-not (Test-Path $cxx)) { $cxx = $clang }
    Set-Item -Path "env:CXX_$targetEnv" -Value $cxx
    Set-Item -Path "env:AR_$targetEnv" -Value $llvmAr
    Set-Item -Path "env:$cargoLinkerVar" -Value $clang
    $cargoArgs = @('build', '--lib', '--target', $target, '-p', 'jasktv')
    if (-not $Debug) { $cargoArgs += '--release' }
    # -Quick: the app and core are compiled in pieces side by side, for trying something out. A release goes without it.
    if ($Quick) { $cargoArgs += '--config', 'profile.release.package.jasktv.codegen-units=16', '--config', 'profile.release.package.jasktv-core.codegen-units=16' }
    # Rune's release profile is built for size (opt-level s), which makes building and painting a page slow.
    $env:CARGO_PROFILE_RELEASE_OPT_LEVEL = '3'
    # -Names keeps function names in the library, for simpleperf.
    $env:CARGO_PROFILE_RELEASE_STRIP = if ($Names) { 'none' } else { 'symbols' }
    # jasktv/tooling = rune/tooling (clients/rune/Cargo.toml); bare name is correct with -p jasktv,
    # as in tools/rune.sh (`cargo build -p jasktv --features tooling`).
    if ($Tooling) { $cargoArgs += '--features', 'tooling' }
    Push-Location $RuneDir
    try { Invoke-Native $cargo $cargoArgs "cargo build libjasktv_rune.so ($target, $cargoProfile$(if ($Tooling) { ', tooling' }), Windows cargo + NDK clang)" }
    finally { Pop-Location }
    Require-Path $so 'built libjasktv_rune.so'
  }
  Test-So $so $clang $llvmNm $llvmReadelf

  $work = Join-Path $workRoot $a
  if (Test-Path $work) { Remove-Item -LiteralPath $work -Recurse -Force }
  $libStage = Join-Path $work "apk\lib\$a"
  New-Item -ItemType Directory -Force -Path $libStage | Out-Null
  $tarExe = (Get-Command tar -ErrorAction SilentlyContinue).Source
  Invoke-Native $llvmStrip @('--strip-debug', '-o', (Join-Path $libStage 'libjasktv_rune.so'), $so) "llvm-strip libjasktv_rune.so ($a)"

  # Assemble the APK zip with bsdtar in store mode: every entry Stored (not deflated), so native libs
  # load straight from the APK on 16 KiB page boundaries (extractNativeLibs=false).
  # (.NET ZipArchive CompressionLevel.NoCompression on PowerShell 5.1/.NET Framework writes Deflate
  # stored-blocks (method 8), not Stored entries, and ZipArchiveMode needs both Compression assemblies loaded.)
  if (-not $tarExe) { Fail 'tar.exe (Windows bsdtar) not found; needed to assemble the APK zip with Stored entries' }
  $apkStage = Join-Path $work 'apk'
  & $tarExe -xf $baseApk -C $apkStage 2>$null | Out-Null
  if ($LASTEXITCODE -ne 0) { Fail "extracting base APK failed (tar exit $LASTEXITCODE): $baseApk" }
  Copy-Item -Path (Join-Path $dexDir '*.dex') -Destination $apkStage -Force
  if (-not (Get-ChildItem -LiteralPath $apkStage -Filter '*.dex' -ErrorAction SilentlyContinue)) { Fail "no .dex staged into $apkStage" }
  $unaligned = Join-Path $work 'unaligned.apk'
  if (Test-Path $unaligned) { Remove-Item -LiteralPath $unaligned -Force }
  $apkPrefix = $apkStage.TrimEnd('\') + '\'
  $apkEntries = @(Get-ChildItem -LiteralPath $apkStage -Recurse -File | ForEach-Object { $_.FullName.Substring($apkPrefix.Length).Replace('\', '/') })
  if ($apkEntries.Count -eq 0) { Fail "no files staged for APK assembly under $apkStage" }
  Invoke-Native $tarExe (@('--format', 'zip', '--options', 'zip:compression=store', '-cf', $unaligned, '-C', $apkStage) + $apkEntries) "assemble APK zip (Stored entries, $a)"
  $aligned = Join-Path $work 'aligned.apk'
  Invoke-Native (Join-Path $buildToolsDir 'zipalign.exe') @('-f', '-P', '16', '4', $unaligned, $aligned) "zipalign ($a)"
  $apkName = if ($Tooling) { "jasktv-rune-$a-tooling.apk" } else { "jasktv-rune-$a.apk" }
  $apk = Join-Path $OutDir $apkName
  if (Test-Path $apk) { Remove-Item -LiteralPath $apk -Force }
  Invoke-Native (Join-Path $buildToolsDir 'apksigner.bat') @('sign', '--ks', $Keystore, '--ks-pass', "pass:$KeystorePass", '--key-pass', "pass:$KeystorePass", '--ks-key-alias', $KeyAlias, '--out', $apk, $aligned) "apksigner sign ($a)"
  Invoke-Native (Join-Path $buildToolsDir 'apksigner.bat') @('verify', $apk) "apksigner verify ($a)"
  $sizeMb = [math]::Round((Get-Item -LiteralPath $apk).Length / 1MB, 1)
  Log "built $apk ($sizeMb MB)"
  # Best-effort copy back to the repo's .local/android (standard install location); Windows path above is authoritative.
  try {
    $repoOut = Join-Path $Repo '.local\android'
    New-Item -ItemType Directory -Force -Path $repoOut | Out-Null
    Copy-Item -LiteralPath $apk -Destination (Join-Path $repoOut $apkName) -Force
    Log "also copied to $repoOut\$apkName"
  } catch { Log "note: could not copy APK back to repo .local\android ($($_.Exception.Message)); use $apk" }
  Log "install ($a): & `"$Sdk\platform-tools\adb.exe`" -s <serial> install -r `"$apk`""
}
Log 'done. All Rust/Kotlin/Android compilation ran on Windows (no WSL compile).'
