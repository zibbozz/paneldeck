# Logik-Test der Installer-Teile von #472 (Datensuche, Übernahme, Sicherung vor dem Update mit /BACKUPDONE, Kopie vor
# „Daten löschen“) – OHNE den echten Installer: baut aus installer\backup-data.nsh und installer\data-logic.nsh einen
# Mini-Installer (still, ohne Seiten, ohne Registry-Zugriffe: -DPD_TEST_NO_SYSTEM, eigene BACKUP_ROOT) und spielt Szenarien
# in einem Temp-Ordner durch. Liest und schreibt nur unter diesem Ordner; nie die Registry, nie %LOCALAPPDATA%.
#   .\tools\installer-logic-test.ps1 [-WorkRoot <ordner>] [-Keep]
# -WorkRoot: wo der Temp-Ordner entsteht (Standard %TEMP%; wegen Defender gern ein ausgenommener Ordner).
# -Keep: Temp-Ordner danach nicht löschen (zum Nachsehen).
# Die Seiten (Funde, Übersicht) und der Deinstaller selbst brauchen den echten Installer: TESTPLAN.md Abschnitt 123 bzw.
# tools\sandbox\ (Windows Sandbox).
param([string]$WorkRoot = '', [switch]$Keep)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$makensis = @('C:\Program Files (x86)\NSIS\makensis.exe', 'C:\Program Files\NSIS\makensis.exe') | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $makensis) { throw 'makensis nicht gefunden (winget install NSIS.NSIS)' }
if (-not $WorkRoot) { $WorkRoot = $env:TEMP }
$root = Join-Path $WorkRoot ('pd-logic-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $root | Out-Null

$pass = 0; $fail = 0
function Check($name, $ok, $detail = '') {
  if ($ok) { $script:pass++; Write-Host "  ok    $name" } else { $script:fail++; Write-Host "  FEHL  $name  $detail" -ForegroundColor Red }
}
function Put($path, $text) { New-Item -ItemType Directory -Force (Split-Path $path) | Out-Null; [IO.File]::WriteAllText($path, $text) }
function Hash($dir) { $h = @{}; Get-ChildItem $dir -Recurse -File | ForEach-Object { $h[$_.FullName.Substring($dir.Length)] = (Get-FileHash $_.FullName).Hash }; $h }
function SameHash($a, $b) { ($a.Keys.Count -eq $b.Keys.Count) -and -not ($a.Keys | Where-Object { $a[$_] -ne $b[$_] }) }

$bk = Join-Path $root 'Paneldeck-Backups'
$inst = Join-Path $root 'inst'
$target = Join-Path $inst 'paneldeck-data'
$old = Join-Path $root 'old\paneldeck-data'
$envDir = Join-Path $root 'env-data'
$log = Join-Path $root 'run.log'
$mini = Join-Path $root 'mini.exe'

# --- Mini-Installer
$nsi = Join-Path $root 'mini.nsi'
@"
Unicode true
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "TextFunc.nsh"
!include "StrFunc.nsh"
`${StrStr}
Name "pd-logic-test"
OutFile "$mini"
RequestExecutionLevel user
SilentInstall silent
InstallDir "$inst"
LoadLanguageFile "`${NSISDIR}\Contrib\Language files\English.nlf"
LangString STR_BackupFail `${LANG_ENGLISH} "backup failed"
LangString STR_TakeFail `${LANG_ENGLISH} "takeover failed"
LangString STR_TakeBusy `${LANG_ENGLISH} "takeover busy"
LangString STR_TakeRestored `${LANG_ENGLISH} "takeover restored"
LangString STR_TakeLeftover `${LANG_ENGLISH} "takeover leftover"
LangString STR_TakeRollback `${LANG_ENGLISH} "takeover rollback"
LangString STR_TakeKept `${LANG_ENGLISH} "takeover kept"
!addincludedir "$repo\installer"
!include "backup-data.nsh"
!include "data-logic.nsh"
Var Log
Section
  FileOpen `$Log "$log" w
  Call PdSearch
  FileWrite `$Log "count=`$PdFindCount`$\r`$\n"
  FileWrite `$Log "targetdata=`$PdTargetData`$\r`$\n"
  StrCpy `$0 0
  `${DoWhile} `$0 < `$PdFindCount
    ReadINIStr `$1 `$PdFindIni "f`$0" "path"
    ReadINIStr `$2 `$PdFindIni "f`$0" "ver"
    ReadINIStr `$3 `$PdFindIni "f`$0" "time"
    ReadINIStr `$4 `$PdFindIni "f`$0" "size"
    FileWrite `$Log "find=`$1|`$2|`$3|`$4`$\r`$\n"
    IntOp `$0 `$0 + 1
  `${Loop}
  Call PdNewest
  FileWrite `$Log "newest=`$0`$\r`$\n"
  Call PdDataBusy
  FileWrite `$Log "busy=`$PdBusy`$\r`$\n"
  ; wie im echten Setup: die Wahl der Seite steht vor SecMain fest
  ReadEnvStr `$PdTakeSrc PD_TEST_TAKE
  Call BackupDataDir
  FileWrite `$Log "backup=`$PdBkDest|`$PdBkFail`$\r`$\n"
  Call PdApplyTakeover
  StrCpy `$PdBkSuffix "-pre-uninstall"
  StrCpy `$PdBkDest ""
  ReadEnvStr `$0 PD_TEST_UNINSTALL
  `${If} `$0 == "1"
    Call PdCopyData
    FileWrite `$Log "uninstall=`$PdBkDest|`$PdBkFail`$\r`$\n"
  `${EndIf}
  FileWrite `$Log "end`$\r`$\n"
  FileClose `$Log
SectionEnd
"@ | Set-Content -Encoding UTF8 $nsi
& $makensis -V1 "-DVERSION=9.9.9" "-DBACKUP_ROOT=$bk" "-DPD_TEST_NO_SYSTEM" "-DPD_TEST_SILENT_TAKEOVER" "-DPD_TEST_HOOKS" $nsi | Out-Host
if (-not (Test-Path $mini)) { throw 'Mini-Installer nicht gebaut' }

# -fail: Testhaken PD_TEST_FAIL, z. B. ',swap,rollback,' (Umbenennungen in PdApplyTakeover scheitern lassen)
function Run([string[]]$extra = @(), [string]$take = '', [string]$envData = '', [switch]$uninstall, [string]$fail = '') {
  Remove-Item $log -ErrorAction SilentlyContinue
  $saved = @{ PANELDECK_DATA = $env:PANELDECK_DATA; PD_TEST_TAKE = $env:PD_TEST_TAKE; PD_TEST_UNINSTALL = $env:PD_TEST_UNINSTALL; PD_TEST_FAIL = $env:PD_TEST_FAIL }
  try {
    $env:PANELDECK_DATA = $envData; $env:PD_TEST_TAKE = $take; $env:PD_TEST_UNINSTALL = $(if ($uninstall) { '1' } else { '' }); $env:PD_TEST_FAIL = $fail
    # Arbeitsordner = Temp-Ordner: relative Zeilen der Brotkrume würden dort gefunden (und müssen verworfen werden)
    $p = Start-Process $mini -ArgumentList (@('/S') + $extra + @("/D=$inst")) -WorkingDirectory $root -PassThru
    if (-not $p.WaitForExit(60000)) { $p.Kill(); return @{ code = -999; lines = @() } }
    $lines = if (Test-Path $log) { Get-Content $log } else { @() }
    return @{ code = $p.ExitCode; lines = $lines }
  } finally {
    foreach ($k in $saved.Keys) { if ($saved[$k]) { Set-Item "env:$k" $saved[$k] } else { Remove-Item "env:$k" -ErrorAction SilentlyContinue } }
  }
}
function Val($r, $key) { ($r.lines | Where-Object { $_ -like "$key=*" } | Select-Object -First 1) -replace "^$key=", '' }
function Finds($r) { @($r.lines | Where-Object { $_ -like 'find=*' } | ForEach-Object { $_ -replace '^find=', '' }) }
function ResetTarget() {
  Get-ChildItem $inst -Directory -Filter 'paneldeck-data*' -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force
  Put "$target\state.json" '{"t":"old"}'
  Put "$target\profiles\p\settings.json" '{"t":"prof"}'
  Put "$target\backups\auto.db" 'target-backup'
}
function Raw($p) { if (Test-Path $p) { Get-Content $p -Raw } else { '' } }
function NoTemp() { -not (Test-Path "$inst\paneldeck-data.takeover") -and -not (Test-Path "$inst\paneldeck-data.replaced") }
function PreUpdate() { @(Get-ChildItem $bk -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -like '*-pre-9.9.9*' }) }

try {
  # --- Ausgangslage: alte Installation mit Daten, ein zweiter Ordner über PANELDECK_DATA, Brotkrume mit Störfällen
  Put "$old\settings.json" '{"language":"De"}'
  Put "$old\state.json" '{"sessions":[]}'
  Put "$old\paneldeck.db" 'db'
  Put "$old\paneldeck.db-wal" 'wal'
  Put "$old\paneldeck.db-shm" 'shm'
  Put "$old\instance.lock" ''
  Put "$old\ipc.json" '{}'
  Put "$old\x.tmp" 'half'
  Put "$old\themes\mine.json" '{}'
  Put "$old\profiles\p\settings.json" '{}'
  Put "$old\backups\auto.db" 'db'
  Copy-Item "$env:SystemRoot\System32\whoami.exe" (Join-Path $root 'old\paneldeck.exe')
  $fv = (Get-Item (Join-Path $root 'old\paneldeck.exe')).VersionInfo
  $exeVer = "$($fv.FileMajorPart).$($fv.FileMinorPart).$($fv.FileBuildPart)"
  Put "$envDir\state.json" '{"from":"env"}'
  Put "$target.bak\settings.json" '{}'
  New-Item -ItemType Directory -Force $bk | Out-Null
  $crumb = "# Paneldeck data folders`r`n" +
    "$target`t3.5.2`t2026-12-03T10:00:00`r`n" +
    "$old`t3.4.1`t2026-12-01T10:00:00`r`n" +
    "$old\profiles\p`t3.4.1`t`r`n" +
    "$(Join-Path $root 'missing')`t3.4.1`t`r`n" +
    "$old\`t3.4.1`t`r`n" +
    "$($old -replace '\\', '/')`t3.4.1`t`r`n" +
    "$root\old\..\old\paneldeck-data`t3.4.1`t`r`n" +
    "old\paneldeck-data`t3.4.1`t`r`n" +
    "$target.bak`t3.4.1`t`r`n"
  [IO.File]::WriteAllText((Join-Path $bk 'data-folders.txt'), $crumb, [Text.Encoding]::Unicode)
  $oldHash = Hash $old

  Write-Host '== A: frisches Ziel, Suche, Übernahme (kopieren), Kopie vor „Daten löschen“'
  $r = Run -take $old -envData $envDir -uninstall
  Check 'A: läuft durch (Code 0)' ($r.code -eq 0 -and $r.lines -contains 'end') "code=$($r.code)"
  $f = Finds $r
  Check 'A: zwei Funde (Ziel, Profil, fehlender Ordner, Doppelte, „/“, „..“, relativ, Geschwister des Ziels fallen weg)' ($f.Count -eq 2) ($f -join ' / ')
  Check 'A: Fund 1 = alte Installation mit Version der paneldeck.exe daneben' ($f[0] -like "$old|$exeVer|*") $f[0]
  Check 'A: Fund 2 = PANELDECK_DATA, ohne Version' ($f.Count -ge 2 -and $f[1] -like "$envDir|–|*") $f[1]
  Check 'A: Funde mit Zeit und Größe' (($f | Where-Object { $_ -match '\|\d{4}-\d{1,2}-\d{1,2} \d{1,2}:\d{1,2}\|\d+ KB$' }).Count -eq 2) ($f -join ' / ')
  Check 'A: Ziel frisch' ((Val $r 'targetdata') -eq '')
  Check 'A: keine laufende Instanz' ((Val $r 'busy') -eq '')
  Check 'A: keine Sicherung nötig (noch keine Daten)' ((Val $r 'backup') -eq '|' -and (PreUpdate).Count -eq 0) (Val $r 'backup')
  Check 'A: Daten kopiert' ((Get-Content "$target\settings.json" -Raw) -like '*De*' -and (Test-Path "$target\paneldeck.db-wal") -and (Test-Path "$target\themes\mine.json"))
  $skipped = @('instance.lock', 'ipc.json', 'x.tmp', 'paneldeck.db-shm', 'profiles', 'backups') | Where-Object { Test-Path (Join-Path $target $_) }
  Check 'A: Sperre, IPC, Zwischendateien, -shm, Profile, backups nicht kopiert' (-not $skipped) ($skipped -join ', ')
  Check 'A: Original unverändert' (SameHash $oldHash (Hash $old))
  Check 'A: kein Zwischenordner übrig' (-not (Test-Path "$inst\paneldeck-data.takeover") -and -not (Test-Path "$inst\paneldeck-data.replaced"))
  $un = (Val $r 'uninstall') -split '\|'
  Check 'A: Kopie vor „Daten löschen“ (-pre-uninstall) vollständig' ($un[1] -eq '' -and $un[0] -like '*-pre-uninstall' -and (Test-Path "$($un[0])\settings.json") -and (Test-Path "$($un[0])\themes\mine.json")) (Val $r 'uninstall')

  Write-Host '== B: /BACKUPDONE zeigt auf eine Sicherung eines ANDEREN Datenordners → Installer sichert selbst'
  $foreign = Join-Path $bk 'paneldeck-data-00000000\2026-12-03_100000-pre-9.9.9'
  Put "$foreign\paneldeck-backup.json" '{}'
  Put (Join-Path (Split-Path $foreign) 'source.txt') "D:\other\paneldeck-data`n"
  $r = Run -extra @("/BACKUPDONE=`"$foreign`"")
  $b = (Val $r 'backup') -split '\|'
  Check 'B: eigene Sicherung -pre-9.9.9 angelegt' ($r.code -eq 0 -and $b[1] -eq '' -and $b[0] -like "$bk\*-pre-9.9.9*" -and (Test-Path "$($b[0])\settings.json")) (Val $r 'backup')

  Write-Host '== C: /BACKUPDONE gültig (Beschreibung da, source.txt = Ziel) → keine zweite Kopie'
  $mine = Join-Path $bk 'paneldeck-data-11111111\2026-12-03_110000-pre-9.9.9'
  Put "$mine\paneldeck-backup.json" '{}'
  Put (Join-Path (Split-Path $mine) 'source.txt') "$target`n"
  $before = @(Get-ChildItem $bk -Directory).Count
  $r = Run -extra @("/BACKUPDONE=`"$mine`"")
  Check 'C: nichts kopiert' ($r.code -eq 0 -and (Val $r 'backup') -eq '|' -and @(Get-ChildItem $bk -Directory).Count -eq $before) (Val $r 'backup')
  Write-Host '== C2: /BACKUPDONE ohne Beschreibung (paneldeck-backup.json fehlt) → Installer sichert selbst'
  Remove-Item "$mine\paneldeck-backup.json"
  $r = Run -extra @("/BACKUPDONE=`"$mine`"")
  Check 'C2: eigene Sicherung' ((Val $r 'backup') -like "$bk\*-pre-9.9.9*|") (Val $r 'backup')

  Write-Host '== D: Ziel hat Daten, Übernahme ersetzt es (vorher gesichert)'
  $n0 = (PreUpdate).Count
  $r = Run -take $envDir -envData $envDir
  Check 'D: Ziel hat Daten erkannt' ((Val $r 'targetdata') -eq '1')
  Check 'D: neuester Fund = PANELDECK_DATA (zuletzt geändert)' ((Val $r 'newest') -eq '1') (Val $r 'newest')
  Check 'D: vorher gesichert' ((PreUpdate).Count -eq $n0 + 1)
  Check 'D: Ziel ersetzt' ((Get-Content "$target\state.json" -Raw) -like '*env*' -and -not (Test-Path "$target\settings.json"))
  Check 'D: kein Zwischenordner übrig' (-not (Test-Path "$inst\paneldeck-data.takeover") -and -not (Test-Path "$inst\paneldeck-data.replaced"))

  Write-Host '== E: Sicherung scheitert (gesperrte Datei) → Exit-Code 2, nichts geändert'
  $n0 = (PreUpdate).Count
  $lock = [IO.File]::Open("$target\state.json", 'Open', 'ReadWrite', 'None')
  try { $r = Run -take $old } finally { $lock.Close() }
  Check 'E: Exit-Code 2' ($r.code -eq 2) "code=$($r.code)"
  Check 'E: halbe Sicherung wieder entfernt' ((PreUpdate).Count -eq $n0) "vorher $n0, nachher $((PreUpdate).Count)"
  Check 'E: keine Übernahme danach' ((Get-Content "$target\state.json" -Raw) -like '*env*' -and -not (Test-Path "$target\settings.json"))
  Check 'E: Ende nicht erreicht (Setup abgebrochen)' (-not ($r.lines -contains 'end'))
  Write-Host '== F: Übernahme ersetzt ein Ziel mit Profilen und Sicherungen → profiles\ und backups\ des Ziels bleiben'
  ResetTarget
  $r = Run -take $old
  Check 'F: übernommen' ($r.code -eq 0 -and (Raw "$target\settings.json") -like '*De*')
  Check 'F: profiles\ des bisherigen Ziels mitgenommen' ((Raw "$target\profiles\p\settings.json") -like '*prof*') (Raw "$target\profiles\p\settings.json")
  Check 'F: backups\ des bisherigen Ziels mitgenommen' ((Raw "$target\backups\auto.db") -like '*target-backup*') (Raw "$target\backups\auto.db")
  Check 'F: kein Zwischenordner übrig' (NoTemp)

  Write-Host '== G: Quelle fehlt bzw. hat keine Paneldeck-Daten → Ziel unverändert'
  ResetTarget
  $before = Hash $target
  $r = Run -take (Join-Path $root 'gone')
  Check 'G: fehlende Quelle: Ziel unverändert' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (NoTemp))
  Put "$root\nodata\themes\x.json" '{}'
  $r = Run -take "$root\nodata"
  Check 'G: Quelle ohne Erkennungsdatei: Ziel unverändert' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (NoTemp))

  Write-Host '== H: Tausch scheitert → bisheriger Datenordner kommt zurück'
  ResetTarget
  $before = Hash $target
  $r = Run -take $old -fail ',swap,'
  Check 'H: Ziel unverändert, keine Reste' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (NoTemp))

  Write-Host '== I: Tausch UND Zurückholen scheitern → .replaced bleibt, nichts gelöscht'
  ResetTarget
  $r = Run -take $old -fail ',swap,rollback,'
  Check 'I: läuft durch' ($r.code -eq 0 -and $r.lines -contains 'end') "code=$($r.code)"
  Check 'I: bisheriger Datenordner liegt vollständig in .replaced' ((SameHash $before (Hash "$inst\paneldeck-data.replaced")) -and -not (Test-Path $target))

  Write-Host '== J: nächster Lauf holt .replaced zurück und übernimmt nichts'
  $r = Run -take $old
  Check 'J: Ziel zurückgeholt, nichts übernommen' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (NoTemp))

  Write-Host '== K: altes .replaced neben dem Ziel → nichts übernehmen, nichts löschen'
  ResetTarget
  Put "$inst\paneldeck-data.replaced\state.json" 'leftover'
  $r = Run -take $old
  Check 'K: Ziel und .replaced unverändert' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (Raw "$inst\paneldeck-data.replaced\state.json") -eq 'leftover')
  Remove-Item -Recurse -Force "$inst\paneldeck-data.replaced"

  Write-Host '== L: profiles\ lässt sich nicht verschieben → übernommen, .replaced bleibt mit profiles\'
  ResetTarget
  $r = Run -take $old -fail ',carry,'
  Check 'L: übernommen' ($r.code -eq 0 -and (Raw "$target\settings.json") -like '*De*')
  Check 'L: .replaced behalten (mit profiles\ und backups\)' ((Raw "$inst\paneldeck-data.replaced\profiles\p\settings.json") -like '*prof*' -and (Test-Path "$inst\paneldeck-data.replaced\backups\auto.db"))
  Remove-Item -Recurse -Force "$inst\paneldeck-data.replaced"

  Write-Host '== M: Paneldeck läuft auf dem Ziel (instance.lock gesperrt, auch im Profil) → nichts übernommen'
  ResetTarget
  Put "$target\instance.lock" ''
  $before = Hash $target
  $fs = [IO.File]::Open("$target\instance.lock", 'Open', 'ReadWrite', 'ReadWrite')
  try { $fs.Lock(0, 1); $r = Run -take $old } finally { $fs.Close() }
  Check 'M: gesperrt erkannt' ((Val $r 'busy') -eq "$target\instance.lock") (Val $r 'busy')
  Check 'M: Ziel unverändert' ($r.code -eq 0 -and (SameHash $before (Hash $target)) -and (NoTemp))
  Put "$target\profiles\p\instance.lock" ''
  $fs = [IO.File]::Open("$target\profiles\p\instance.lock", 'Open', 'ReadWrite', 'ReadWrite')
  try { $fs.Lock(0, 1); $r = Run } finally { $fs.Close() }
  Check 'M: gesperrtes Profil erkannt' ((Val $r 'busy') -eq "$target\profiles\p\instance.lock") (Val $r 'busy')
  $r = Run
  Check 'M: ohne Sperre frei (liegengebliebene instance.lock)' ((Val $r 'busy') -eq '') (Val $r 'busy')

  Write-Host '== N: gültiges /BACKUPDONE, aber mit Übernahme → Installer sichert selbst'
  ResetTarget
  Put "$mine\paneldeck-backup.json" '{}'
  $n0 = (PreUpdate).Count
  $r = Run -extra @("/BACKUPDONE=`"$mine`"") -take $old
  Check 'N: eigene Sicherung trotz /BACKUPDONE' ((Val $r 'backup') -like "$bk\*-pre-9.9.9*|" -and (PreUpdate).Count -eq $n0 + 1 -and (Test-Path "$((Val $r 'backup') -replace '\|$','')\profiles\p\settings.json")) (Val $r 'backup')
}
finally {
  if (-not $Keep) { Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue } else { Write-Host "Ordner: $root" }
}
Write-Host ''
Write-Host "Ergebnis: $pass bestanden, $fail fehlgeschlagen"
if ($fail) { exit 1 }
