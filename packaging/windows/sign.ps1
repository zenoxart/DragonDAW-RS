<#
.SYNOPSIS
  Signs Dragon DAW's Windows files (dragon-daw.exe, dragon.exe, an .msix) with a code signing certificate.

.DESCRIPTION
  Three ways to give it the certificate:
    -Pfx <file> -Password <pw>   a certificate file (.pfx / .p12)
    -Thumbprint <sha1>           a certificate in your Windows certificate store - also a USB token or a
                                 cloud card (Certum SimplySign, SSL.com eSigner desktop) that shows up there
    (neither)                    signtool picks the best certificate in your store by itself

  Every signature gets a trusted timestamp, so it stays valid after the certificate expires.
  After signing, each file is verified; the script fails if any signature is not valid.

.EXAMPLE
  ./packaging/windows/sign.ps1 -Files target/release/dragon-daw.exe, target/release/dragon.exe -Thumbprint 0123ABCD…

.EXAMPLE
  ./packaging/windows/sign.ps1 -Files dragon-daw.exe -Pfx C:\keys\me.pfx -Password (Read-Host -AsSecureString | ConvertFrom-SecureString -AsPlainText)
#>
param(
    [Parameter(Mandatory = $true)][string[]]$Files,
    [string]$Pfx,
    [string]$Password,
    [string]$Thumbprint,
    [string]$TimestampUrl = "http://timestamp.digicert.com"
)
$ErrorActionPreference = "Stop"

# signtool from the newest Windows SDK (installed with Visual Studio's C++ tools, and on GitHub runners).
function Find-SignTool {
    $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
    $found = Get-ChildItem -Path $kits -Filter signtool.exe -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match "\\x64\\" } | Sort-Object FullName -Descending | Select-Object -First 1
    if (-not $found) { throw "signtool.exe not found: install the Windows SDK (Visual Studio Installer › Individual components › Windows SDK)." }
    return $found.FullName
}

$signtool = Find-SignTool
foreach ($f in $Files) { if (-not (Test-Path $f)) { throw "Not found: $f" } }

$signArgs = @("sign", "/fd", "SHA256", "/tr", $TimestampUrl, "/td", "SHA256", "/d", "Dragon DAW")
if ($Pfx) {
    $signArgs += @("/f", $Pfx)
    if ($Password) { $signArgs += @("/p", $Password) }
} elseif ($Thumbprint) {
    $signArgs += @("/sha1", ($Thumbprint -replace "\s", ""))
} else {
    $signArgs += "/a"
}

# Timestamp servers are sometimes busy: a few tries.
foreach ($f in $Files) {
    $ok = $false
    for ($try = 1; $try -le 3 -and -not $ok; $try++) {
        & $signtool @signArgs $f
        if ($LASTEXITCODE -eq 0) { $ok = $true } else { Write-Warning "Signing $f failed (try $try of 3)"; Start-Sleep -Seconds (5 * $try) }
    }
    if (-not $ok) { throw "Could not sign $f" }
    & $signtool verify /pa /v $f | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "The signature of $f does not verify" }
    Write-Host "Signed: $f"
}
