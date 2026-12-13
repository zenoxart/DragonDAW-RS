# Installs Dragon DAW's stock effects as VST3 plugins, one bundle per effect, so every effect shows up in
# the host (FL Studio, …) as a plugin of its own.
#
#   cargo build --release -p dragon-stock-vst3
#   powershell -ExecutionPolicy Bypass -File packaging\vst3\install.ps1      (as administrator)
#
# -Dll: the built library (default target\release\dragon_stock.dll)
# -Dest: where the bundles go (default the system VST3 folder, subfolder "Dragon DAW")
param(
    [string]$Dll = "$PSScriptRoot\..\..\target\release\dragon_stock.dll",
    [string]$Dest = "$env:CommonProgramFiles\VST3\Dragon DAW"
)
$ErrorActionPreference = "Stop"
if (-not (Test-Path $Dll)) { throw "Not found: $Dll - build it first: cargo build --release -p dragon-stock-vst3" }
# The earlier single bundle with all effects in one plugin.
$old = "$env:CommonProgramFiles\VST3\Dragon Stock.vst3"
if (Test-Path $old) { Remove-Item -Recurse -Force $old }
$names = Get-Content "$PSScriptRoot\plugins.txt" | Where-Object { $_.Trim() -ne "" }
foreach ($n in $names) {
    $dir = Join-Path $Dest "$n.vst3\Contents\x86_64-win"
    New-Item -ItemType Directory -Force $dir | Out-Null
    Copy-Item $Dll (Join-Path $dir "$n.vst3") -Force
}
Write-Host "Installed $($names.Count) plugins to $Dest - rescan plugins in your host."
