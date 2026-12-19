# Packs the Windows distribution build (experimental) into a zip: run from desktop/ (CI: .github/workflows/build-windows.yml)
# after
#   cargo build --release --locked --no-default-features --features h264-cisco   (KANAL_DR_CLIENT_ID set: the login works)
#   pwsh scripts/package-windows.ps1 [-Bin path\to\kanal.exe] [-GstRoot C:\gstreamer\1.0\msvc_x86_64]
#   -> dist\Kanal-<version>-windows-x86_64.zip and its .sha256
# The zip holds one folder: kanal.exe with GStreamer's runtime DLLs beside it (bin\*.dll: the loader finds them next to
# the exe), lib\gstreamer-1.0 (the plugins), lib\gio\modules (glib-networking: TLS for HTTPS), libexec\gstreamer-1.0
# (the plugin scanner), etc\ and share\licenses from the same runtime, the MSVC runtime DLLs, LICENSE,
# THIRD-PARTY-NOTICES.txt (the distribution build's), SOURCE.txt and README-Windows.txt. The app points GStreamer at
# these folders itself (src/player/gst.rs `use_bundled_runtime`). Set KANAL_COMMIT when the sources here are not a git
# checkout, so SOURCE.txt names the commit.
param(
    [string]$Bin = "$(if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' })\release\kanal.exe",
    [string]$GstRoot = $(if ($env:GSTREAMER_1_0_ROOT_MSVC_X86_64) { $env:GSTREAMER_1_0_ROOT_MSVC_X86_64 } else { 'C:\gstreamer\1.0\msvc_x86_64' })
)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

if (-not (Test-Path $Bin -PathType Leaf)) { throw "package-windows: no binary at $Bin" }
if (-not (Test-Path (Join-Path $GstRoot 'bin\gstreamer-1.0-0.dll'))) { throw "package-windows: no GStreamer runtime at $GstRoot" }
# Only the distribution build may be handed to others (native/docs/h264-variants.md)
$exe = [IO.File]::ReadAllBytes((Resolve-Path $Bin))
if (-not [Text.Encoding]::ASCII.GetString($exe).Contains('kanal-h264=cisco')) {
    throw "package-windows: $Bin is not the distribution build (--no-default-features --features h264-cisco)"
}

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$gstVersion = if ($env:GSTREAMER_VERSION) { $env:GSTREAMER_VERSION } else { (Get-Item (Join-Path $GstRoot 'bin\gstreamer-1.0-0.dll')).VersionInfo.ProductVersion }
$name = "Kanal-$version-windows-x86_64"
$out = "dist\$name"
Remove-Item -Recurse -Force $out, "dist\$name.zip", "dist\$name.zip.sha256" -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $out | Out-Null

# GStreamer's OpenH264 (compiled from source: Cisco's patent licence covers only Cisco's own binaries) and x264 (an
# encoder the app never uses) stay out
function Test-Wanted([IO.FileInfo]$f) { $f.Name -notmatch 'openh264|x264' }

function Copy-Dlls([string]$from, [string]$to) {
    $src = Join-Path $GstRoot $from
    if (-not (Test-Path $src)) { Write-Warning "package-windows: $src not found"; return }
    $dst = Join-Path $out $to
    New-Item -ItemType Directory -Force $dst | Out-Null
    Get-ChildItem $src -File -Filter *.dll | Where-Object { Test-Wanted $_ } | Copy-Item -Destination $dst
}

Copy-Item $Bin "$out\kanal.exe"
Copy-Dlls 'bin' '.'
Copy-Dlls 'lib\gstreamer-1.0' 'lib\gstreamer-1.0'
Copy-Dlls 'lib\gio\modules' 'lib\gio\modules'
$libexec = Join-Path $GstRoot 'libexec\gstreamer-1.0'
if (Test-Path $libexec) {
    New-Item -ItemType Directory -Force "$out\libexec\gstreamer-1.0" | Out-Null
    Get-ChildItem $libexec -File -Filter *.exe | Copy-Item -Destination "$out\libexec\gstreamer-1.0"
}
foreach ($dir in 'etc', 'share\licenses') {
    $src = Join-Path $GstRoot $dir
    if (Test-Path $src) {
        New-Item -ItemType Directory -Force (Split-Path "$out\$dir") | Out-Null
        Copy-Item -Recurse $src "$out\$dir"
    }
}
Get-ChildItem "$out\share\licenses" -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -match 'openh264|x264' } |
    Remove-Item -Recurse -Force

# The MSVC runtime (kanal.exe and GStreamer's DLLs need it; a fresh Windows may lack it): Microsoft's redistributable
# files from the build machine's Visual Studio, when GStreamer did not bring them
if (-not (Test-Path "$out\vcruntime140.dll")) {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    $crt = Get-ChildItem "$vs\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT" -Directory | Sort-Object FullName | Select-Object -Last 1
    if (-not $crt) { throw 'package-windows: no MSVC runtime (VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT) found' }
    Copy-Item "$($crt.FullName)\*.dll" $out
    Write-Host "MSVC runtime from $($crt.FullName)"
}

Copy-Item ..\LICENSE "$out\LICENSE.txt"
Copy-Item ..\THIRD-PARTY-NOTICES-desktop-dist.txt "$out\THIRD-PARTY-NOTICES.txt"
$commit = if ($env:KANAL_COMMIT) { $env:KANAL_COMMIT } else { (git rev-parse HEAD 2>$null) }
$src = 'https://github.com/jufa2401/kanal'
if ($commit -match '^[0-9a-f]{12,40}$') { $src = "$src/tree/$commit" }
@"
Kanal $version is free software under the GNU General Public License, version 3 only (LICENSE.txt).
Its corresponding source code, build instructions in README.md: $src
Build: distribution (cargo feature h264-cisco): the scrub preview uses Cisco's OpenH264 library, downloaded from Cisco when the user switches it on
GStreamer runtime: $gstVersion (MSVC x86_64), from https://gstreamer.freedesktop.org/data/pkg/windows/; its source: https://gstreamer.freedesktop.org/src/
Third-party notices: THIRD-PARTY-NOTICES.txt
"@ | Set-Content -Encoding utf8 "$out\SOURCE.txt"

@"
Kanal $version for Windows (x86_64) - EXPERIMENTAL
=================================================

Kanal is an unofficial player for DR (DRTV): live channels, programmes, the guide and your own DR account.
This Windows build is new: it is built automatically and has not yet been tried on real Windows hardware.
Expect rough edges; reports are welcome at https://github.com/jufa2401/kanal/issues

Install
- Unzip the whole folder anywhere (for example into your Documents or C:\Programs) and run kanal.exe.
  Keep the files together: kanal.exe needs the DLLs and the lib, libexec and etc folders next to it.
- Kanal is not code-signed, so Windows SmartScreen warns the first time: click "More info", then "Run anyway".
- To remove it, delete the folder. Kanal keeps its settings and login in %APPDATA%\dk.kanal.desktop, its log
  and GStreamer's plugin cache in %LOCALAPPDATA%\dk.kanal.desktop, and the key that seals your DR login in
  Windows' Credential Manager (dk.kanal.desktop).

Keys
- F11: full screen on and off. Ctrl+Q: quit.

Video
- Playback uses GStreamer (bundled). Hardware decoding uses Direct3D 12/11 (any GPU) or NVIDIA NVDEC where
  available; Indstillinger > Videoafkodning chooses.

Licences
- Kanal: GPL-3.0-only (LICENSE.txt); the corresponding source is named in SOURCE.txt.
- The bundled GStreamer runtime (${gstVersion}: the DLLs next to kanal.exe and in lib\ and libexec\) is the GStreamer
  project's own MSVC build, unmodified. GStreamer and most of its libraries (GLib, libsoup, FFmpeg's libav, ...)
  are under the GNU LGPL 2.1 or later, others under their own free licences (share\licenses). Their source code:
  https://gstreamer.freedesktop.org/src/ (and the Cerbero build recipes,
  https://gitlab.freedesktop.org/gstreamer/cerbero). As separate DLLs they can be replaced with your own build of
  the same GStreamer version.
- The Microsoft Visual C++ runtime DLLs (vcruntime140*.dll, msvcp140*.dll) are Microsoft's redistributable files.
- Everything compiled into kanal.exe: THIRD-PARTY-NOTICES.txt.
"@ | Set-Content -Encoding utf8 "$out\README-Windows.txt"

$size = (Get-ChildItem $out -Recurse -File | Measure-Object -Property Length -Sum).Sum
Write-Host ("package folder: {0:N0} MB, {1} files" -f ($size / 1MB), (Get-ChildItem $out -Recurse -File).Count)
Push-Location dist
try {
    7z a -tzip -mx=7 "$name.zip" $name | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "7z failed ($LASTEXITCODE)" }
    $hash = (Get-FileHash -Algorithm SHA256 "$name.zip").Hash.ToLower()
    # sha256sum's format, so `sha256sum -c` checks it
    [IO.File]::WriteAllText("$PWD\$name.zip.sha256", "$hash  $name.zip`n")
    Write-Host ("packaged dist\{0}.zip ({1:N0} MB): {2}" -f $name, ((Get-Item "$name.zip").Length / 1MB), $hash)
}
finally {
    Pop-Location
}
