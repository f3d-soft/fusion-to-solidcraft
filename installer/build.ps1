# Builds the Fusion to SolidCraft installer and puts it here (the installer folder).
#
#   powershell -ExecutionPolicy Bypass -File installer\build.ps1
#
# Tauri's bundler (NSIS) through the Tauri command-line tool, fetched by npx. A per-machine
# installer: installs to C:\Program Files\Fusion to SolidCraft (f3dconvert.exe, cadmpeg
# linked into it) and asks for administrator rights. Settings live in
# %APPDATA%\Fusion to SolidCraft.

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$app = Join-Path $here ".."

# Paths to the package cache and the source folder are written into the binary (panic messages);
# remap them so the installer carries no user name or local folder.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$src = (Resolve-Path $app).Path
$env:RUSTFLAGS = "--remap-path-prefix=$cargoHome=cargo --remap-path-prefix=$src=f3d2sc"

Push-Location $app
try {
    npx --yes "@tauri-apps/cli@2.12.4" build --bundles nsis
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}

$built = Get-ChildItem (Join-Path $app "target\release\bundle\nsis") -Filter "*-setup.exe" |
    Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $built) { throw "no installer was made" }
Copy-Item $built.FullName (Join-Path $here $built.Name) -Force
Write-Host "Installer: $(Join-Path $here $built.Name)"
