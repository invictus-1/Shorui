# Builds dist\Shorui-Portable-<version>.zip: one folder that runs from anywhere and keeps its settings inside.
# Run it after build-installer.ps1, which builds and checks the exe.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$version = (Select-String -Path "$root\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
$exe = "$root\target\release\shorui.exe"
if (-not (Test-Path $exe)) { throw 'Build the app first: tools\build-installer.ps1' }
$text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($exe))
if ($text -match 'api-ms-win-crt') { throw 'The exe needs the Visual C++ runtime.' }
if ($text.Contains($env:USERPROFILE)) { throw "The exe contains $env:USERPROFILE." }
$has = (Get-Item $exe).VersionInfo.ProductVersion
if ($has -ne $version) { throw "The exe is version $has, not $version. Build it again." }

# This file beside the exe makes it portable (src/place.rs).
$note = @'
Shorui keeps its settings, your places and the bookshelf in the folder "Data" beside this file.
Without this file it uses the folders of the Windows user, like an installed Shorui.

To update: close Shorui and put the files of the new version over these. "Data" stays as it is.
Take the whole folder along to move Shorui. To remove it, delete the folder.
'@
$files = [ordered]@{
    'Shorui/shorui.exe' = $exe
    'Shorui/pdfium.dll' = "$root\vendor\pdfium\pdfium.dll"
    'Shorui/LICENSE.txt' = "$root\LICENSE"
    'Shorui/THIRD_PARTY.txt' = "$root\THIRD_PARTY.md"
    'Shorui/rust-libraries.txt' = "$root\assets\rust-libraries.txt"
}
foreach ($dll in 'msvcp140', 'msvcp140_1', 'vcruntime140', 'vcruntime140_1') {
    $files["Shorui/$dll.dll"] = "$root\vendor\vcruntime\$dll.dll"
}
foreach ($f in $files.Values) { if (-not (Test-Path $f)) { throw "$f is missing." } }

New-Item -ItemType Directory -Force "$root\dist" | Out-Null
$zip = "$root\dist\Shorui-Portable-$version.zip"
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$stream = [IO.File]::Create($zip)
try {
    $pack = [IO.Compression.ZipArchive]::new($stream, 'Create')
    foreach ($name in $files.Keys) {
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($pack, $files[$name], $name, 'Optimal') | Out-Null
    }
    $writer = [IO.StreamWriter]::new($pack.CreateEntry('Shorui/portable.txt').Open())
    $writer.Write($note)
    $writer.Dispose()
    $pack.Dispose()
} finally {
    $stream.Dispose()
}
Get-Item $zip
