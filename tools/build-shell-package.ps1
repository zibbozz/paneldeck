# Sparse-Paket für das erste Windows-11-Kontextmenü bauen (#525): unsigniert, mit makeappx aus dem Windows SDK
# (kostenlos). Signiert wird erst auf dem Zielrechner mit einem dort erzeugten Schlüssel (Paneldeck, Einstellung
# „Im ersten Windows-11-Menü“) – im Download steckt kein Schlüssel.
#
#   powershell -File tools\build-shell-package.ps1 -Version 3.11.0 -Dll target\release\paneldeck_shell.dll -Out dist
#
# Ergebnis: <Out>\paneldeck-shell.msix (nur Manifest und Logo; die DLL liegt im Programmordner = externer Ort) und eine
# Kopie der DLL daneben.
param(
    [Parameter(Mandatory = $true)][string]$Version,
    [Parameter(Mandatory = $true)][string]$Dll,
    [string]$Out = "dist"
)
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

# Paketversion wie ctxmenu::win11::package_version: 3.11.0-rc.1 -> 3.11.0.0
$core = ($Version -split '[-+]')[0]
$parts = @($core.Split('.') | ForEach-Object { [int]$_ })
while ($parts.Count -lt 4) { $parts += 0 }
$pv = ($parts[0..3] -join '.')

$kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$makeappx = Get-ChildItem -Path $kits -Filter makeappx.exe -Recurse -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName -Descending | Select-Object -First 1
if (-not $makeappx) { throw "makeappx.exe nicht gefunden (Windows SDK installieren: winget install Microsoft.WindowsSDK.10.0.26100)" }

$stage = Join-Path ([IO.Path]::GetTempPath()) ("pd-shell-" + [guid]::NewGuid())
New-Item -ItemType Directory -Force $stage | Out-Null
try {
    $tpl = Get-Content -Raw -Encoding UTF8 (Join-Path $root "installer\shell\AppxManifest.xml.in")
    [IO.File]::WriteAllText((Join-Path $stage "AppxManifest.xml"), $tpl.Replace("@VERSION@", $pv), (New-Object Text.UTF8Encoding($false)))
    Copy-Item (Join-Path $root "assets\icon256.png") (Join-Path $stage "paneldeck-shell.png")
    New-Item -ItemType Directory -Force $Out | Out-Null
    $msix = Join-Path $Out "paneldeck-shell.msix"
    & $makeappx.FullName pack /d $stage /p $msix /nv /o
    if ($LASTEXITCODE -ne 0) { throw "makeappx fehlgeschlagen ($LASTEXITCODE)" }
    Copy-Item $Dll (Join-Path $Out "paneldeck_shell.dll") -Force
    Write-Host "Paket: $msix (Version $pv, unsigniert)"
} finally {
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}
