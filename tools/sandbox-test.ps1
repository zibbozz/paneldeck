# Bereitet einen Lauf der Installer-Szenarien von #472 in der Windows Sandbox vor – STARTET sie aber nicht.
# Dort laufen die echten Installer und Deinstaller (Registry, %LOCALAPPDATA%, Startmenü) – auf dem Entwicklungsrechner
# nie. Die Sandbox ist eine Wegwerf-VM ohne Netz; nach dem Schließen ist alles weg außer dem gemappten Ordner.
#   .\tools\sandbox-test.ps1 -Old <alter Setup.exe> -New <neuer Setup.exe> [-NewFull <neuer Setup-full.exe>] [-Out <ordner>] [-Exe <paneldeck.exe>] [-Manual]
# -Old:     der alte Installer, z. B. Paneldeck-Setup-3.4.1-full.exe (selbst bereitstellen – das Skript lädt nichts herunter).
# -New:     der neue Installer (Lite), z. B. dist\Paneldeck-Setup-3.5.2.exe oder ein Probelauf von release.sh --no-git.
# -NewFull: optional der neue Full-Installer (für update-test.ps1 -Full).
# -Exe:     die paneldeck.exe zum neuen Installer (Standard: dist\paneldeck-<version>.exe neben -New).
# -Out:     der Ordner, der in die Sandbox gemappt wird (Standard: %TEMP%\pd-sandbox-<zeit>); wird neu angelegt.
# -Manual:  nach den automatischen Szenarien auch die Schritte zum Klicken (Seite „Daten gefunden“, Übersicht,
#           Deinstaller mit „Daten löschen“) – das Fenster in der Sandbox führt durch und prüft danach.
# Danach: Windows-Feature „Windows-Sandbox“ muss aktiv sein (Windows Pro/Enterprise). <Out>\paneldeck-installer.wsb
# doppelklicken; in der Sandbox öffnet sich ein PowerShell-Fenster und führt C:\pd\run-in-sandbox.ps1 aus. Ergebnisse:
# <Out>\out\results.txt (Zeile „Ergebnis: N bestanden, M fehlgeschlagen“) und <Out>\out\log.txt. TESTPLAN.md Abschnitt 123.
param(
  [Parameter(Mandatory = $true)][string]$Old,
  [Parameter(Mandatory = $true)][string]$New,
  [string]$NewFull = '',
  [string]$Out = '',
  [string]$Exe = '',
  [switch]$Manual
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
foreach ($f in @($Old, $New) + @(if ($NewFull) { $NewFull })) { if (-not (Test-Path $f)) { throw "Datei fehlt: $f" } }
if (-not $Out) { $Out = Join-Path $env:TEMP ('pd-sandbox-' + (Get-Date -Format 'yyyyMMdd-HHmmss')) }
if ((Test-Path $Out) -and (Get-ChildItem $Out -Force | Select-Object -First 1)) { throw "Ordner ist nicht leer: $Out" }
New-Item -ItemType Directory -Force (Join-Path $Out 'in'), (Join-Path $Out 'out'), (Join-Path $Out 'tools') | Out-Null
$Out = (Resolve-Path $Out).Path

Copy-Item $Old (Join-Path $Out 'in\old-setup.exe')
Copy-Item $New (Join-Path $Out 'in\new-setup.exe')
if ($NewFull) { Copy-Item $NewFull (Join-Path $Out 'in\new-setup-full.exe') }
# Version des neuen Installers aus dem Dateinamen (Paneldeck-Setup-<version>[-full].exe), sonst leer (keine Prüfung).
$ver = if ((Split-Path -Leaf $New) -match 'Paneldeck-Setup-(\d+\.\d+\.\d+)') { $Matches[1] } else { '' }
# update-test.ps1 vergleicht die installierte paneldeck.exe mit der gebauten (-Exe): Standard ist die von release.sh
# daneben abgelegte dist\paneldeck-<version>.exe (und paneldeck-ls-<version>.exe, falls vorhanden).
$dir = Split-Path -Parent (Resolve-Path $New).Path
if (-not $Exe -and $ver) { $Exe = Join-Path $dir "paneldeck-$ver.exe" }
if (-not $Exe -or -not (Test-Path $Exe)) { throw "paneldeck.exe zum neuen Installer fehlt (-Exe angeben): $Exe" }
Copy-Item $Exe (Join-Path $Out 'in\paneldeck.exe')
$ls = Join-Path (Split-Path -Parent (Resolve-Path $Exe).Path) "paneldeck-ls-$ver.exe"
if ($ver -and (Test-Path $ls)) { Copy-Item $ls (Join-Path $Out 'in\paneldeck-ls.exe') }
$cfg = @{ new_version = $ver; full = [bool]$NewFull; manual = [bool]$Manual; old_name = (Split-Path -Leaf $Old); new_name = (Split-Path -Leaf $New) }
[IO.File]::WriteAllText((Join-Path $Out 'in\config.json'), ($cfg | ConvertTo-Json))
Copy-Item "$repo\tools\update-test.ps1", "$repo\tools\test-env.ps1" (Join-Path $Out 'tools')
Copy-Item "$repo\tools\sandbox\run-in-sandbox.ps1" $Out
$wsb = (Get-Content -Raw "$repo\tools\sandbox\paneldeck-installer.wsb.template").Replace('__HOST_FOLDER__', [Security.SecurityElement]::Escape($Out))
[IO.File]::WriteAllText((Join-Path $Out 'paneldeck-installer.wsb'), $wsb)

Write-Host "Vorbereitet: $Out"
Write-Host "  Start (von Hand): $Out\paneldeck-installer.wsb doppelklicken"
Write-Host "  Ergebnis danach:  $Out\out\results.txt"
if ($Manual) { Write-Host '  Mit -Manual: das Fenster in der Sandbox sagt, was zu klicken ist.' }
