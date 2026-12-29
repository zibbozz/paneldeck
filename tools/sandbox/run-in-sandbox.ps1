# Läuft NUR in der Windows Sandbox (vorbereitet von tools\sandbox-test.ps1, gestartet über paneldeck-installer.wsb).
# Spielt die Installer-Szenarien von #472 mit den echten Installern durch – die Sandbox ist eine Wegwerf-VM, die Registry,
# %LOCALAPPDATA% und das Startmenü darin gehören niemandem. Ergebnisse nach C:\pd\out\ (results.txt, log.txt).
#   A  tools\update-test.ps1 (alter → neuer Installer, laufender Hub, Deinstallation; mit -Full auch der Full-Installer)
#   B  alter Installer (z. B. 3.4.1 Full) mit Daten im Standardordner → neuer Installer still darüber: Sicherung -pre-<version>, Daten heil,
#      Komponenten bleiben, neue Version installiert
#   C  Daten liegen im alten Installationsordner, neuer Installer still in einen ANDEREN Ordner: übernimmt nichts
#      (still nie), Original unberührt
#   D  Deinstallation still: Daten bleiben (Komponente „Daten löschen“ ist nicht angehakt)
#   Mit -Manual (sandbox-test.ps1): E Seite „Daten gefunden“ + Übersicht von Hand, F Deinstaller mit „Daten löschen“.
param([string]$Root = 'C:\pd')
$ErrorActionPreference = 'Stop'
$in = Join-Path $Root 'in'; $outDir = Join-Path $Root 'out'
New-Item -ItemType Directory -Force $outDir | Out-Null
$results = Join-Path $outDir 'results.txt'
Start-Transcript -Path (Join-Path $outDir 'log.txt') -Force | Out-Null
$cfg = Get-Content -Raw (Join-Path $in 'config.json') | ConvertFrom-Json
$old = Join-Path $in 'old-setup.exe'; $new = Join-Path $in 'new-setup.exe'; $newFull = Join-Path $in 'new-setup-full.exe'
$bk = Join-Path $env:LOCALAPPDATA 'Paneldeck-Backups'

$pass = 0; $fail = 0
function Check($name, $ok, $detail = '') {
  $line = if ($ok) { "  ok    $name" } else { "  FEHL  $name  $detail" }
  if ($ok) { $script:pass++ } else { $script:fail++ }
  Write-Host $line -ForegroundColor $(if ($ok) { 'Gray' } else { 'Red' })
  Add-Content -Path $results -Value $line -Encoding UTF8
}
function Note($text) { Write-Host $text -ForegroundColor Cyan; Add-Content -Path $results -Value $text -Encoding UTF8 }
function Put($path, $text) { New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null; [IO.File]::WriteAllText($path, $text) }
function Hash($dir) { $h = @{}; Get-ChildItem $dir -Recurse -File | ForEach-Object { $h[$_.FullName.Substring($dir.Length)] = (Get-FileHash $_.FullName).Hash }; $h }
function SameHash($a, $b) { ($a.Keys.Count -eq $b.Keys.Count) -and -not ($a.Keys | Where-Object { $a[$_] -ne $b[$_] }) }
function Setup($exe, [string[]]$arguments) {
  $p = Start-Process $exe -ArgumentList $arguments -PassThru
  if (-not $p.WaitForExit(600000)) { $p.Kill(); return -999 }
  $p.ExitCode
}
function ExeVersion($exe) { if (Test-Path $exe) { $v = (Get-Item $exe).VersionInfo; "$($v.FileMajorPart).$($v.FileMinorPart).$($v.FileBuildPart)" } else { '' } }
function Uninstall($dir) {
  $u = Join-Path $dir 'Uninstall.exe'
  if (-not (Test-Path $u)) { return -998 }
  $p = Start-Process $u -ArgumentList '/S', "_?=$dir" -PassThru
  if (-not $p.WaitForExit(300000)) { $p.Kill(); return -999 }
  $p.ExitCode
}
function DemoData($dir) {
  Put "$dir\settings.json" '{"language":"De"}'
  Put "$dir\state.json" '{"sessions":[]}'
  Put "$dir\themes\sandbox.json" '{"name":"sandbox"}'
  Put "$dir\prompts.json" '[]'
}
Set-Content -Path $results -Value "Paneldeck-Installer in der Sandbox – $(Get-Date -Format s) – alt: $($cfg.old_name), neu: $($cfg.new_name)" -Encoding UTF8

try {
  # ------------------------------------------------------------------ A
  Note '== A: tools\update-test.ps1'
  $utArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $Root 'tools\update-test.ps1'), '-Old', $old, '-New', $new, '-TempRoot', 'C:\pdtmp')
  if ($cfg.full) { $utArgs += @('-Full', $newFull, '-Sd') }
  $utArgs += @('-Exe', (Join-Path $in 'paneldeck.exe'))
  if (Test-Path (Join-Path $in 'paneldeck-ls.exe')) { $utArgs += @('-Ls', (Join-Path $in 'paneldeck-ls.exe')) }
  New-Item -ItemType Directory -Force 'C:\pdtmp' | Out-Null
  # stderr des Kindes (z. B. eine nicht abbrechende Fehlermeldung) darf hier nicht zum Abbruch führen – sonst geht
  # die ganze Ausgabe des Update-Tests verloren.
  $eap = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
  try { $ut = & powershell.exe @utArgs 2>&1 | ForEach-Object { "$_" } | Out-String } finally { $ErrorActionPreference = $eap }
  Add-Content -Path (Join-Path $outDir 'update-test.txt') -Value $ut -Encoding UTF8
  $sum = ($ut -split "`r?`n" | Where-Object { $_ -match '^Ergebnis:' } | Select-Object -Last 1)
  Check "A: update-test.ps1 ohne Fehler ($sum)" ($sum -match ', 0 fehlgeschlagen') 'siehe out\update-test.txt'

  # ------------------------------------------------------------------ B
  Note '== B: alter Installer mit Daten, neuer still darüber'
  # Standardordner des Installers: den findet die Seite „Daten gefunden“ in E auch ohne Registry-Einträge.
  $instB = Join-Path $env:LOCALAPPDATA 'Programs\Paneldeck'
  $rc = Setup $old @('/S', "/D=$instB")
  Check 'B: alter Installer Exit 0' ($rc -eq 0) "rc=$rc"
  DemoData "$instB\paneldeck-data"
  $hashB = Hash "$instB\paneldeck-data"
  $hadPack = Test-Path "$instB\langpack"
  $hadLlama = (Test-Path "$instB\llamacpp\cpu") -or (Test-Path "$instB\llamacpp\vulkan")
  $oldVer = ExeVersion "$instB\paneldeck.exe"
  $before = @(Get-ChildItem $bk -Directory -ErrorAction SilentlyContinue | ForEach-Object Name)
  $rc = Setup $new @('/S', "/D=$instB")
  Check 'B: neuer Installer Exit 0' ($rc -eq 0) "rc=$rc"
  $newVer = ExeVersion "$instB\paneldeck.exe"
  if ($cfg.new_version) { Check "B: Version $oldVer -> $($cfg.new_version)" ($newVer -eq $cfg.new_version) "ist $newVer" }
  Check 'B: Daten unverändert' (SameHash $hashB (Hash "$instB\paneldeck-data"))
  $added = @(Get-ChildItem $bk -Directory -ErrorAction SilentlyContinue | Where-Object { $before -notcontains $_.Name })
  $pre = @($added | Where-Object { $_.Name -like '*-pre-*' })
  Check 'B: Sicherung <zeit>-pre-<version> in Paneldeck-Backups' ($pre.Count -ge 1) (($added | ForEach-Object Name) -join ', ')
  if ($pre.Count -ge 1) { Check 'B: Sicherung vollständig' (SameHash $hashB (Hash $pre[0].FullName)) $pre[0].FullName }
  if ($hadPack) { Check 'B: Sprachpaket bleibt' (Test-Path "$instB\langpack") }
  if ($hadLlama) { Check 'B: llama.cpp bleibt' ((Test-Path "$instB\llamacpp\cpu") -or (Test-Path "$instB\llamacpp\vulkan")) }

  # ------------------------------------------------------------------ C
  Note '== C: Daten im alten Installationsordner, neuer Installer still in einen anderen Ordner'
  $instC = 'C:\pdC\Neu'
  $rc = Setup $new @('/S', "/D=$instC")
  Check 'C: Exit 0' ($rc -eq 0) "rc=$rc"
  Check 'C: still nichts übernommen' (-not (Test-Path "$instC\paneldeck-data\settings.json"))
  Check 'C: Original unberührt' (SameHash $hashB (Hash "$instB\paneldeck-data"))

  # ------------------------------------------------------------------ D
  Note '== D: Deinstallation still – Daten bleiben'
  $rc = Uninstall $instC
  Check 'D: Deinstaller (C) Exit 0' ($rc -eq 0) "rc=$rc"
  Check 'D: Programm entfernt' (-not (Test-Path "$instC\paneldeck.exe"))

  if ($cfg.manual) {
    # ---------------------------------------------------------------- E
    Note '== E (von Hand): Seite „Paneldeck-Daten gefunden“ und Übersicht'
    $instE = 'C:\pdE\Neu'
    Write-Host ''
    Write-Host "Gleich startet der neue Installer. Bitte: Zielordner $instE eintragen." -ForegroundColor Yellow
    Write-Host "  Seite 'Paneldeck data found / Paneldeck-Daten gefunden': der Fund $instB\paneldeck-data ist vorausgewählt -> so lassen." -ForegroundColor Yellow
    Write-Host '  Seite "Overview / Übersicht": prüfen (Neuinstallation, Datenordner, Kopie von …, Komponenten neu) -> Installieren.' -ForegroundColor Yellow
    Write-Host '  Am Ende Paneldeck NICHT starten (Haken weg) und Fertig stellen.' -ForegroundColor Yellow
    Read-Host 'Enter = Installer starten' | Out-Null
    $rc = Setup $new @()
    Check 'E: Exit 0' ($rc -eq 0) "rc=$rc"
    Check 'E: Daten kopiert' ((Test-Path "$instE\paneldeck-data\settings.json") -and (Test-Path "$instE\paneldeck-data\themes\sandbox.json"))
    Check 'E: Original unberührt' (SameHash $hashB (Hash "$instB\paneldeck-data"))
    $ok = (Read-Host 'Zeigte die Übersicht „Neuinstallation …“, den Datenordner, die Kopie und die Komponenten richtig? (j/n)') -match '^[jy]'
    Check 'E: Übersicht richtig (Sichtprüfung)' $ok

    # ---------------------------------------------------------------- F
    Note '== F (von Hand): Deinstaller mit „Daten löschen“'
    Write-Host ''
    Write-Host "Gleich startet der Deinstaller von $instB. Bitte auf der Komponenten-Seite 'Delete data / Daten löschen' ANHAKEN und deinstallieren." -ForegroundColor Yellow
    Read-Host 'Enter = Deinstaller starten' | Out-Null
    $before = @(Get-ChildItem $bk -Directory -ErrorAction SilentlyContinue | ForEach-Object Name)
    $p = Start-Process (Join-Path $instB 'Uninstall.exe') -ArgumentList "_?=$instB" -PassThru
    $p.WaitForExit()
    $un = @(Get-ChildItem $bk -Directory -ErrorAction SilentlyContinue | Where-Object { $before -notcontains $_.Name -and $_.Name -like '*-pre-uninstall' })
    Check 'F: Kopie <zeit>-pre-uninstall angelegt' ($un.Count -eq 1) (($un | ForEach-Object Name) -join ', ')
    if ($un.Count -eq 1) { Check 'F: Kopie vollständig' (SameHash $hashB (Hash $un[0].FullName)) }
    Check 'F: Daten gelöscht' (-not (Test-Path "$instB\paneldeck-data"))
  }
  else {
    Note '== Deinstallation (B) still – Daten bleiben'
    $rc = Uninstall $instB
    Check 'B: Deinstaller Exit 0' ($rc -eq 0) "rc=$rc"
    Check 'B: Daten bleiben nach stiller Deinstallation' (SameHash $hashB (Hash "$instB\paneldeck-data"))
  }
}
catch {
  Check "Abbruch: $($_.Exception.Message)" $false
}
$line = "Ergebnis: $pass bestanden, $fail fehlgeschlagen"
Note $line
Stop-Transcript | Out-Null
Write-Host 'Fertig. Ergebnisse liegen auf dem Host im vorbereiteten Ordner unter out\. Die Sandbox kann geschlossen werden.' -ForegroundColor Green
