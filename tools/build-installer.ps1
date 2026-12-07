# Builds dist\Shorui-Setup-<version>.exe.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Push-Location $root
try {
    # Keeps the name of whoever built it out of the exes, and builds in Microsoft's C runtime,
    # which a fresh Windows does not have.
    $env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~ -Ctarget-feature=+crt-static"
    cargo build --release --locked -p shorui
    if ($LASTEXITCODE) { throw 'The app did not build.' }
    cargo build --release --locked -p shorui-setup
    if ($LASTEXITCODE) { throw 'The setup did not build.' }
    foreach ($exe in 'shorui', 'shorui-setup') {
        $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$root\target\release\$exe.exe"))
        if ($text -match 'api-ms-win-crt') { throw "$exe needs the Visual C++ runtime." }
        if ($text.Contains($env:USERPROFILE)) { throw "$exe contains $env:USERPROFILE." }
    }
    $version = (Select-String -Path Cargo.toml -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item target\release\shorui-setup.exe "dist\Shorui-Setup-$version.exe"
    # Signed, so installed copies and Seikatsu accept it. The suite's key lives outside the project.
    $setup = "dist\Shorui-Setup-$version.exe"
    $key = "$env:USERPROFILE\.seikatsu-release\update.key"
    $signer = "$root\..\Seikatsu\node_modules\@tauri-apps\cli\tauri.js"
    if ((Test-Path $key) -and (Test-Path $signer)) {
        node $signer signer sign -f $key -p '' $setup | Out-Null
        if ($LASTEXITCODE) { throw 'Signing failed.' }
        cargo test --release --locked -p shorui own_setup -- --ignored
        if ($LASTEXITCODE) { throw 'Shorui would refuse this setup as an update.' }
    } else {
        Write-Warning 'No signing key here. Installed copies of Shorui will refuse this setup as an update.'
    }
    Get-Item "$setup*"
} finally {
    $env:RUSTFLAGS = $null
    Pop-Location
}
