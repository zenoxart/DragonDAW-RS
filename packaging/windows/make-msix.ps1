<#
.SYNOPSIS
  Packs a built Dragon DAW folder (dragon-daw.exe, dragon.exe, assets, ffmpeg …) into an .msix for the
  Microsoft Store.

.DESCRIPTION
  The Store signs MSIX packages itself, so the package is left unsigned here: upload it in Partner Center.
  Its identity must match the app you reserved there (Product management › Product identity):
    -IdentityName      Package/Identity/Name        (repository variable MSIX_IDENTITY_NAME)
    -Publisher         Package/Identity/Publisher   (MSIX_PUBLISHER, "CN=…")
    -PublisherDisplay  Package/Properties/PublisherDisplayName (MSIX_PUBLISHER_DISPLAY_NAME)

.EXAMPLE
  ./packaging/windows/make-msix.ps1 -AppDir dragon-daw-2.0.0-windows-x86_64 -Version 2.0.0 -Out dragon-daw-2.0.0.msix
#>
param(
    [Parameter(Mandatory = $true)][string]$AppDir,
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Out,
    [string]$IdentityName = "ZenoxArt.DragonDAW",
    [string]$Publisher = "CN=ZenoxArt",
    [string]$PublisherDisplay = "ZenoxArt"
)
$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

function Find-KitTool([string]$name) {
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    $found = Get-ChildItem -Path $kits -Filter $name -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match "\\x64\\" } | Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $found) { throw "$name not found: install the Windows SDK." }
    return $found.FullName
}

# MSIX versions are four numbers; the Store wants the last one 0.
$core = ($Version -split "[-+]")[0]
$parts = @($core -split "\." | ForEach-Object { [int]$_ })
while ($parts.Count -lt 3) { $parts += 0 }
$msixVersion = "{0}.{1}.{2}.0" -f $parts[0], $parts[1], $parts[2]

# The package's content: the app folder, the manifest and the tile images.
$stage = Join-Path ([IO.Path]::GetTempPath()) ("dragon-msix-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $stage | Out-Null
Copy-Item -Recurse -Path (Join-Path $AppDir "*") -Destination $stage
Copy-Item -Recurse -Path (Join-Path $here "Assets") -Destination (Join-Path $stage "Assets") -Force
$esc = { param($s) [Security.SecurityElement]::Escape($s) }
$manifest = Get-Content -Raw -Path (Join-Path $here "AppxManifest.xml")
$manifest = $manifest.Replace('$IDENTITY_NAME$', (& $esc $IdentityName)).Replace('$PUBLISHER$', (& $esc $Publisher)).Replace('$PUBLISHER_DISPLAY$', (& $esc $PublisherDisplay)).Replace('$VERSION$', $msixVersion)
Set-Content -Path (Join-Path $stage "AppxManifest.xml") -Value $manifest -Encoding UTF8

# A resource index, so Windows picks the sharp icon sizes (Square44x44Logo.targetsize-*) for the
# taskbar and Start; without it the package still works, with scaled icons.
try {
    $makepri = Find-KitTool "makepri.exe"
    $cfg = Join-Path ([IO.Path]::GetTempPath()) ("priconfig-" + [Guid]::NewGuid() + ".xml")
    & $makepri createconfig /cf $cfg /dq en-US /pv 10.0.0 /o | Out-Null
    & $makepri new /pr $stage /cf $cfg /mn (Join-Path $stage "AppxManifest.xml") /of (Join-Path $stage "resources.pri") /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "makepri failed" }
} catch {
    Write-Warning "No resource index ($_); the package uses the plain icons."
    Remove-Item -ErrorAction SilentlyContinue (Join-Path $stage "resources.pri")
}

$makeappx = Find-KitTool "makeappx.exe"
& $makeappx pack /d $stage /p $Out /o
if ($LASTEXITCODE -ne 0) { throw "makeappx failed" }
Remove-Item -Recurse -Force $stage
Write-Host "Packed $Out (version $msixVersion, $IdentityName, $Publisher)"
