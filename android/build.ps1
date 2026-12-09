# Builds Shorui for Android and, with -Install, puts it on the phone or emulator over adb.
#
#   .\android\build.ps1 [-Release] [-Install] [-Run] [-Device <serial>]
#
# Needs: the Android SDK with NDK 28.2 in %LOCALAPPDATA%\Android\Sdk, JDK 21 (Adoptium), Node,
# Rust's four Android targets.
param([switch]$Release, [switch]$Install, [switch]$Run, [string]$Device)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$here = $PSScriptRoot
$sdk = Join-Path $env:LOCALAPPDATA 'Android\Sdk'
$bin = Join-Path $sdk 'ndk\28.2.13676358\toolchains\llvm\prebuilt\windows-x86_64\bin'
$env:ANDROID_HOME = $sdk
$jdk = Get-ChildItem 'C:\Program Files\Eclipse Adoptium' -Directory -Filter 'jdk-21*' | Select-Object -First 1
if ($jdk) { $env:JAVA_HOME = $jdk.FullName }
$adb = Join-Path $sdk 'platform-tools\adb.exe'
if ($Release) {
    # the release key stays outside the repo (see app\build.gradle.kts)
    $key = if ($env:SHORUI_ANDROID_KEYSTORE) { $env:SHORUI_ANDROID_KEYSTORE } else { Join-Path $env:USERPROFILE '.shorui-release\android-release.jks' }
    if (-not (Test-Path $key) -or -not (Test-Path ($key -replace '\.jks$', '.pass'))) { throw "no release key at ${key} (and its .pass beside it)" }
}

# 1. the pages, for old browsers too
Push-Location (Join-Path $here 'web')
try {
    if (-not (Test-Path 'node_modules\esbuild')) { npm ci --no-audit --no-fund; if ($LASTEXITCODE -ne 0) { throw 'npm failed' } }
    node build.mjs
    if ($LASTEXITCODE -ne 0) { throw 'the pages failed' }
} finally { Pop-Location }

# 2. the book engine (Rust), which holds the pages
$kinds = @{ 'arm64-v8a' = 'aarch64-linux-android', 'aarch64-linux-android'; 'armeabi-v7a' = 'armv7-linux-androideabi', 'armv7a-linux-androideabi'; 'x86_64' = 'x86_64-linux-android', 'x86_64-linux-android'; 'x86' = 'i686-linux-android', 'i686-linux-android' }
# no user names from this PC in what ships
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$root=shorui", '-Clink-arg=-Wl,-z,max-page-size=16384' -join [char]0x1f
foreach ($abi in $kinds.Keys) {
    $target, $clang = $kinds[$abi]
    Set-Item "env:CARGO_TARGET_$($target.ToUpper().Replace('-', '_'))_LINKER" (Join-Path $bin "${clang}21-clang.cmd")
    cargo build --release --locked --target $target --manifest-path (Join-Path $here 'core\Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo failed' }
    $jni = Join-Path $here "app\src\main\jniLibs\$abi"
    New-Item -ItemType Directory -Force $jni | Out-Null
    $so = Join-Path $here "core\target\$target\release\libshorui.so"
    $text = [Text.Encoding]::GetEncoding(28591).GetString([IO.File]::ReadAllBytes($so))
    if ($text.IndexOf("\$env:USERNAME\", [StringComparison]::OrdinalIgnoreCase) -ge 0) { throw "libshorui.so ($abi) holds a user name" }
    Copy-Item $so $jni -Force
    Copy-Item (Join-Path $root "vendor\pdfium\android\$abi\libpdfium.so") $jni -Force
}
$assets = Join-Path $here 'app\src\main\assets'
New-Item -ItemType Directory -Force $assets | Out-Null
$all = foreach ($f in 'ADDITIONAL-TERMS.md', 'LICENSE', 'THIRD_PARTY.md', 'vendor\pdfium\LICENSE', 'assets\rust-libraries.txt') { Get-Content -LiteralPath (Join-Path $root $f) -Raw -Encoding utf8 }
[IO.File]::WriteAllText((Join-Path $assets 'licences.txt'), ($all -join "`n`n"))

# 3. the APK
Push-Location $here
try {
    $task = if ($Release) { 'assembleRelease' } else { 'assembleDebug' }
    & .\gradlew.bat $task --console=plain -q
    if ($LASTEXITCODE -ne 0) { throw "gradle failed" }
} finally { Pop-Location }
$kind = if ($Release) { 'release' } else { 'debug' }
$apk = Join-Path $here "app\build\outputs\apk\$kind\app-$kind.apk"
"{0}  {1:N1} MB" -f $apk, ((Get-Item $apk).Length / 1MB)
if ($Release) {
    # the name phones look for in a GitHub release (Updater.kt): Shorui-<version>.apk, beside the Windows files
    $version = (Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
    $dist = Join-Path $root 'dist'
    New-Item -ItemType Directory -Force $dist | Out-Null
    $out = Join-Path $dist "Shorui-$version.apk"
    Copy-Item $apk $out -Force
    "release: $out"
}

if ($Install -or $Run) {
    $to = if ($Device) { '-s', $Device } else { @() }
    & $adb @to install -r $apk
    if ($LASTEXITCODE -ne 0) { throw "adb install failed" }
}
if ($Run) {
    & $adb @to shell am start -n io.github.invictus1.shorui/.MainActivity | Out-Null
}
