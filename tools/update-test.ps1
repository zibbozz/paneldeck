# Update-Test des Installers: alte Version installieren, Nutzerdaten/Autostart/Kontextmenü anlegen, neuen Installer darüberspielen.
#   .\tools\update-test.ps1 [-Old <Setup.exe>] [-New <Setup.exe>] [-Ls <paneldeck-ls.exe>] [-Full <Setup-full.exe>]
# -Ls: paneldeck-ls.exe, die der neue Installer enthalten muss (Grundpaket seit 3.5.0; Probe-Installer: die Datei neben -Exe, falls da).
# -Full: zusätzlich der Full-Installer (Sprachpaket + llama.cpp): stilles Update ohne Komponenten bleibt ohne, mit installierten
#   Komponenten werden sie ersetzt (CUDA-Ordner des Nutzers bleibt, kein langpack.new/.old übrig, Marker .content-sha256 da), der
#   Lite-Installer lässt langpack\ danach unberührt, und ein Sprachpaket in Benutzung (gesperrte Datei) bleibt unverändert und heil.
# -Sd (mit -Full, ab 3.10.0): der Full-Installer enthält stable-diffusion.cpp (#483): still ohne Komponente bleibt sdcpp\ weg, mit
#   installierter Komponente wird sie ersetzt (CUDA-Ordner des Nutzers bleibt), der Lite-Installer fasst sdcpp\ nicht an, die
#   Deinstallation entfernt die Builds und lässt die CUDA-Datei des Nutzers.
# Ohne -Old: der neueste andere Installer in dist\; gibt es keinen, wird ein "Vorgänger" aus der aktuellen .exe gebaut (mit angehängten Füllbytes).
# Ohne -New wird aus der gebauten paneldeck.exe ein Probe-Installer gebaut (im Temp-Ordner, nicht nach dist\).
# -Exe: die gebaute .exe (Standard: $env:CARGO_TARGET_DIR\release\paneldeck.exe, sonst target\release\paneldeck.exe).
# -TempRoot: wo der Temp-Ordner entsteht (Standard: %TEMP%), z. B. ein vom Virenscanner ausgenommener Ordner.
# Alles läuft in einem Temp-Ordner mit Schein-Profil (USERPROFILE); die Registry-Einträge des Installers werden am Ende entfernt.
# Bricht ab, wenn auf dem Rechner schon eine echte Installation (Registry-Einträge von Paneldeck) existiert.
param([string]$Old = '', [string]$New = '', [string]$Exe = '', [string]$TempRoot = '', [string]$Ls = '', [string]$Full = '', [switch]$Sd)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$makensis = @('C:\Program Files (x86)\NSIS\makensis.exe', 'C:\Program Files\NSIS\makensis.exe') | Where-Object { Test-Path $_ } | Select-Object -First 1

$pass = 0; $fail = 0
function Check($name, $ok, $detail = '') {
  if ($ok) { $script:pass++; Write-Host "  ok    $name" } else { $script:fail++; Write-Host "  FEHL  $name  $detail" -ForegroundColor Red }
}
$regKeys = @(
  'HKCU:\Software\Paneldeck',
  'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck',
  'HKCU:\Software\Classes\Directory\shell\Paneldeck', 'HKCU:\Software\Classes\Directory\shell\PaneldeckClaude',
  'HKCU:\Software\Classes\Directory\Background\shell\Paneldeck', 'HKCU:\Software\Classes\Directory\Background\shell\PaneldeckClaude')
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$existing = @($regKeys | Where-Object { Test-Path $_ }) + @(if (Get-ItemProperty $runKey -Name Paneldeck -ErrorAction SilentlyContinue) { "$runKey\Paneldeck" })
if ($existing) { Write-Host "Abbruch: Paneldeck ist auf diesem Rechner installiert (Registry): $($existing -join ', ')" -ForegroundColor Yellow; exit 2 }

if (-not $Exe) { $Exe = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR 'release\paneldeck.exe' } else { "$root\target\release\paneldeck.exe" } }
if (-not $TempRoot) { $TempRoot = $env:TEMP }
$tmp = Join-Path $TempRoot ('hub-update-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
$prof = Join-Path $tmp 'profile'; $inst = Join-Path $tmp 'inst'; $data = Join-Path $inst 'paneldeck-data'
# Autostart-Werte von Instanzen mit Profil (`Paneldeck (<profil>)`) – eindeutige Testnamen, kollidieren nie mit echten.
$tid = Split-Path -Leaf $tmp
$p1Name = "Paneldeck (updtest-$tid)"; $foreignName = "Paneldeck (updtest-$tid-fremd)"
New-Item -ItemType Directory -Force $prof, (Join-Path $prof 'Desktop'), (Join-Path $prof 'AppData\Roaming\Microsoft\Windows\Start Menu\Programs') | Out-Null
$realDesktopLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'Paneldeck.lnk'
$realStart = Join-Path ([Environment]::GetFolderPath('Programs')) 'Paneldeck'
$beforeDesktop = Test-Path $realDesktopLnk; $beforeStart = Test-Path $realStart
$oldProfile = $env:USERPROFILE
# Schein-Umgebung fuer Installer, Hubs und Deinstaller (tools\test-env.ps1): Profil $prof (= $tmp\profile), kein echtes
# claude im PATH, keine CLAUDECODE/CLAUDE_*/ANTHROPIC_*-Variablen; bricht ab, wenn doch ein claude gefunden wird.
. "$PSScriptRoot\test-env.ps1"

function Install($setup, [string]$label) {
  $iso = Enter-IsolatedTestEnv $tmp
  try { $p = Start-Process $setup -ArgumentList '/S', "/D=$inst" -PassThru; if (-not $p.WaitForExit(120000)) { $p.Kill(); return -999 }; return $p.ExitCode }
  finally { Exit-IsolatedTestEnv $iso }
}
function Reg($path, $name = $null) { if ($name) { (Get-ItemProperty $path -Name $name -ErrorAction SilentlyContinue).$name } else { $k = Get-Item $path -ErrorAction SilentlyContinue; if ($k) { $k.GetValue('') } } }
# Nur die Nutzerdaten (nicht instance.lock/ipc.json u. ä., die ein laufender Hub hält).
function Hashes($dir) { $h = @{}; Get-ChildItem $dir -Recurse -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -in 'settings.json','state.json','prompts.json' -or $_.DirectoryName -like '*\themes' } | ForEach-Object { $h[$_.FullName.Substring($dir.Length)] = (Get-FileHash $_.FullName).Hash }; $h }
function SameHashes($a, $b) { ($a.Keys.Count -eq $b.Keys.Count) -and -not ($a.Keys | Where-Object { $a[$_] -ne $b[$_] }) }

try {
  if (-not $New) {
    if (-not $makensis) { throw 'makensis nicht gefunden' }
    $New = Join-Path $tmp 'Paneldeck-Setup-probe.exe'
    # Mitgelieferte ConPTY: neben der .exe (tools\fetch-conpty.ps1 -Dest ...), sonst nach dist\conpty holen.
    $conptyDir = Split-Path $Exe
    if (-not ((Test-Path "$conptyDir\conpty.dll") -and (Test-Path "$conptyDir\OpenConsole.exe"))) {
      $conptyDir = "$root\dist\conpty"
      & powershell -NoProfile -ExecutionPolicy Bypass -File "$PSScriptRoot\fetch-conpty.ps1" -Dest $conptyDir | Out-Host
      if ($LASTEXITCODE) { throw 'ConPTY (tools\fetch-conpty.ps1) fehlt' }
    }
    $probeLs = Join-Path (Split-Path $Exe) 'paneldeck-ls.exe'
    if (-not $Ls -and (Test-Path $probeLs)) { $Ls = $probeLs }
    $lsDef = @(); if ($Ls) { $lsDef = @("-DLS_EXE=$Ls") }
    & $makensis -V1 "-DVERSION=probe" "-DEXE=$Exe" "-DOUTFILE=$New" "-DCONPTY_DIR=$conptyDir" @lsDef "$root\installer\paneldeck.nsi" | Out-Null
    if (-not (Test-Path $New)) { throw 'Probe-Installer nicht gebaut' }
  }
  if (-not $Old) {
    $cand = Get-ChildItem (Join-Path $root 'dist\Paneldeck-Setup-*.exe') -ErrorAction SilentlyContinue | Where-Object { $_.Name -notlike '*-full.exe' -and (Get-FileHash $_.FullName).Hash -ne (Get-FileHash $New).Hash } | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($cand) { $Old = $cand.FullName }
    else {
      if (-not $makensis) { throw 'makensis nicht gefunden (für den Vorgänger-Installer)' }
      $oldExe = Join-Path $tmp 'paneldeck-old.exe'
      Copy-Item $Exe $oldExe
      $fs = [IO.File]::Open($oldExe, 'Append'); $fs.Write([byte[]](1..64), 0, 64); $fs.Close()   # Overlay: Programm läuft unverändert, Hash anders
      $Old = Join-Path $tmp 'Paneldeck-Setup-old.exe'
      & $makensis -V1 "-DVERSION=0.0.0-old" "-DEXE=$oldExe" "-DOUTFILE=$Old" "$root\installer\paneldeck.nsi" | Out-Null
    }
  }
  if (-not (Test-Path $Old)) { throw "Alter Installer fehlt: $Old" }
  $newExeHash = (Get-FileHash $Exe).Hash
  Write-Host "== Alt installieren ($(Split-Path -Leaf $Old))"
  $rc = Install $Old 'alt'
  Check 'Installer (alt) Exit 0' ($rc -eq 0) "rc=$rc"
  Check 'paneldeck.exe vorhanden' (Test-Path "$inst\paneldeck.exe")
  $oldExeHash = (Get-FileHash "$inst\paneldeck.exe").Hash
  $oldVersion = Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck' 'DisplayVersion'
  # Seit 3.11.0 (#525) eine Gruppe mit PaneldeckCommand und Untereinträgen, davor flache Einträge.
  Check 'Kontextmenü (alt) angelegt' ([bool]((Reg 'HKCU:\Software\Classes\Directory\shell\Paneldeck' 'PaneldeckCommand') -or (Reg 'HKCU:\Software\Classes\Directory\shell\Paneldeck')))
  Check 'Desktop-Verknüpfung im Schein-Profil' (Test-Path (Join-Path $prof 'Desktop\Paneldeck.lnk'))
  Check 'Autostart standardmäßig aus' (-not (Reg $runKey 'Paneldeck'))

  Write-Host '== Nutzerdaten und Autostart anlegen'
  New-Item -ItemType Directory -Force "$data\themes" | Out-Null
  $u8 = New-Object Text.UTF8Encoding($false)
  [IO.File]::WriteAllText("$data\settings.json", '{"language":"En","mcp_level":"control","font_size":17.5,"marker":"vor-dem-update"}', $u8)
  [IO.File]::WriteAllText("$data\state.json", '{"projects":[{"id":1,"name":"Mein Projekt"}],"note":"Sitzungen müssen bleiben"}', $u8)
  [IO.File]::WriteAllText("$data\prompts.json", '[{"title":"Test","text":"hallo"}]', $u8)
  [IO.File]::WriteAllText("$data\themes\mein-theme.json", '{"name":"Mein Theme"}', $u8)
  $runVal = '"' + $inst + '\paneldeck.exe" --tray'
  New-ItemProperty -Path $runKey -Name Paneldeck -Value $runVal -PropertyType String -Force | Out-Null
  $dataBefore = Hashes $data

  # Stilles Update (wie das Selbst-Update: /S /D=…) behält die bisherige Auswahl: eine gelöschte Desktop-Verknüpfung kommt nicht zurück.
  Remove-Item (Join-Path $prof 'Desktop\Paneldeck.lnk') -Force

  Write-Host '== Update bei ruhendem Hub'
  $rc = Install $New 'neu'
  Check 'Installer (neu) Exit 0' ($rc -eq 0) "rc=$rc"
  Check 'stilles Update: gelöschte Desktop-Verknüpfung bleibt weg' (-not (Test-Path (Join-Path $prof 'Desktop\Paneldeck.lnk')))
  Check 'paneldeck.exe ist jetzt die neue' ((Get-FileHash "$inst\paneldeck.exe").Hash -eq $newExeHash)
  Check 'paneldeck.exe unterscheidet sich von der alten' ($newExeHash -ne $oldExeHash)
  Check 'Version in der Programmliste aktualisiert' ((Reg 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck' 'DisplayVersion') -ne $oldVersion)
  Check 'Einstellungen/Sitzungen/Prompts/Themes unverändert' (SameHashes $dataBefore (Hashes $data))
  Check 'Autostart bleibt erhalten' ((Reg $runKey 'Paneldeck') -eq $runVal)
  Check 'Kontextmenü bleibt (Ordner)' ((Reg 'HKCU:\Software\Classes\Directory\shell\Paneldeck\shell\01terminal\command') -like "*$inst\paneldeck.exe*--open*")
  Check 'Kontextmenü bleibt (Hintergrund, mit Claude)' ((Reg 'HKCU:\Software\Classes\Directory\Background\shell\Paneldeck\shell\02claude\command') -like '*--claude*')
  Check 'Deinstaller vorhanden' (Test-Path "$inst\Uninstall.exe")
  Check 'Lizenzen installiert (LICENSE, THIRD_PARTY_LICENSES.txt, licenses)' ((Test-Path "$inst\LICENSE") -and (Test-Path "$inst\THIRD_PARTY_LICENSES.txt") -and (Test-Path "$inst\licenses\LICENSE-Cascadia.txt"))
  Check 'Mitgelieferte ConPTY installiert (conpty.dll, OpenConsole.exe, Lizenz, NOTICE)' ((Test-Path "$inst\conpty.dll") -and (Test-Path "$inst\OpenConsole.exe") -and (Test-Path "$inst\licenses\LICENSE-ConPTY.txt") -and (Test-Path "$inst\licenses\NOTICE-ConPTY.md"))
  if ($Ls) {
    Check 'paneldeck-ls.exe neben paneldeck.exe installiert (Grundpaket)' ((Test-Path "$inst\paneldeck-ls.exe") -and ((Get-FileHash "$inst\paneldeck-ls.exe").Hash -eq (Get-FileHash $Ls).Hash))
  }

  Write-Host '== Update bei LAUFENDEM Hub (Datei gesperrt)'
  [void](Install $Old 'alt')   # zurück auf alt, Daten bleiben
  Check 'zurück auf alte exe' ((Get-FileHash "$inst\paneldeck.exe").Hash -eq $oldExeHash)
  $iso = Enter-IsolatedTestEnv $tmp
  try { $hub = Start-Process "$inst\paneldeck.exe" -ArgumentList '--tray' -PassThru } finally { Exit-IsolatedTestEnv $iso }
  $t0 = Get-Date; while (-not (Test-Path "$data\ipc.json") -and ((Get-Date) - $t0).TotalSeconds -lt 20) { Start-Sleep -Milliseconds 300 }
  Check 'Hub läuft (ipc.json da)' ((Test-Path "$data\ipc.json") -and -not $hub.HasExited)
  $dataRunning = Hashes $data
  $rc = Install $New 'neu (laufend)'
  Write-Host "      Installer-Exit: $rc"
  Check 'Installer endet (kein Hängen)' ($rc -ne -999) "rc=$rc"
  Check 'neue exe liegt am Platz (trotz laufendem Hub)' ((Get-FileHash "$inst\paneldeck.exe").Hash -eq $newExeHash)
  Check 'Hub läuft weiter (Sitzungen nicht abgebrochen)' (-not $hub.HasExited)
  Check 'Nutzerdaten unverändert' (SameHashes $dataRunning (Hashes $data))
  Check 'Autostart bleibt erhalten' ((Reg $runKey 'Paneldeck') -eq $runVal)
  Check 'alte exe als paneldeck.exe.old zurückgeblieben (sie lief ja noch)' (Test-Path "$inst\paneldeck.exe.old")
  Write-Host '== Neuer Hub räumt die .old-Datei nach dem ersten Frame auf'
  # Ist der Hub schon weg, hat das „Hub läuft weiter“ oben bereits als Fehler gemeldet.
  Stop-Process -Id $hub.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
  $iso = Enter-IsolatedTestEnv $tmp
  try { $hub2 = Start-Process "$inst\paneldeck.exe" -ArgumentList '--tray' -PassThru } finally { Exit-IsolatedTestEnv $iso }
  $t0 = Get-Date; while ((Test-Path "$inst\paneldeck.exe.old") -and ((Get-Date) - $t0).TotalSeconds -lt 15) { Start-Sleep -Milliseconds 300 }
  Check 'paneldeck.exe.old ist nach dem Start weg' (-not (Test-Path "$inst\paneldeck.exe.old"))

  if ($Full) {
    if (-not (Test-Path $Full)) { throw "Full-Installer fehlt: $Full" }
    Stop-Process -Id $hub2.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
    Write-Host "== Full-Installer still über eine Installation ohne Komponenten ($(Split-Path -Leaf $Full))"
    Remove-Item "$inst\langpack", "$inst\llamacpp", "$inst\sdcpp" -Recurse -Force -ErrorAction SilentlyContinue
    $rc = Install $Full 'full'
    Check 'Full (still, ohne Komponenten) Exit 0' ($rc -eq 0) "rc=$rc"
    Check 'Full still: kein Sprachpaket nachinstalliert (war nicht da)' (-not (Test-Path "$inst\langpack"))
    Check 'Full still: kein llama.cpp nachinstalliert (war nicht da)' (-not (Test-Path "$inst\llamacpp\cpu"))
    if ($Sd) { Check 'Full still: kein stable-diffusion.cpp nachinstalliert (war nicht da)' (-not (Test-Path "$inst\sdcpp\cpu")) }

    Write-Host '== Full-Installer still mit installierten Komponenten: ersetzt sie, CUDA-Ordner bleibt'
    New-Item -ItemType Directory -Force "$inst\langpack\tools\alt-werkzeug", "$inst\llamacpp\cpu", "$inst\llamacpp\cuda12" | Out-Null
    [IO.File]::WriteAllText("$inst\langpack\tools\alt-werkzeug\tool.json", '{"format":1,"name":"alt-werkzeug","kind":"server","command":"x.exe"}', $u8)
    [IO.File]::WriteAllText("$inst\llamacpp\cpu\llama-server.exe", 'kein echtes Programm', $u8)
    [IO.File]::WriteAllText("$inst\llamacpp\cuda12\nutzer-cuda.dll", 'vom Nutzer ausgepackt', $u8)
    $fakeLlama = (Get-FileHash "$inst\llamacpp\cpu\llama-server.exe").Hash
    if ($Sd) {
      New-Item -ItemType Directory -Force "$inst\sdcpp\cpu", "$inst\sdcpp\cuda12" | Out-Null
      [IO.File]::WriteAllText("$inst\sdcpp\cpu\sd-server.exe", 'kein echtes Programm', $u8)
      [IO.File]::WriteAllText("$inst\sdcpp\cuda12\nutzer-cuda.dll", 'vom Nutzer ausgepackt', $u8)
      $fakeSd = (Get-FileHash "$inst\sdcpp\cpu\sd-server.exe").Hash
    }
    $rc = Install $Full 'full'
    Check 'Full (still, mit Komponenten) Exit 0' ($rc -eq 0) "rc=$rc"
    Check 'Sprachpaket ersetzt (pack.json da, altes Werkzeug weg)' ((Test-Path "$inst\langpack\pack.json") -and (Test-Path "$inst\langpack\tools") -and -not (Test-Path "$inst\langpack\tools\alt-werkzeug"))
    $marker = if (Test-Path "$inst\langpack\.content-sha256") { (Get-Content -Raw "$inst\langpack\.content-sha256").Trim() } else { '' }
    Check 'Marker langpack\.content-sha256 mitinstalliert (kein Neuladen beim ersten Update)' ($marker -match '^[0-9a-f]{64}$') $marker
    Check 'kein paneldeck-ls im Sprachpaket' (-not (Test-Path "$inst\langpack\tools\paneldeck-ls"))
    Check 'kein langpack.new / langpack.old übrig' (-not (Test-Path "$inst\langpack.new") -and -not (Test-Path "$inst\langpack.old"))
    Check 'llama.cpp ersetzt (llama-server.exe echt)' ((Test-Path "$inst\llamacpp\cpu\llama-server.exe") -and ((Get-FileHash "$inst\llamacpp\cpu\llama-server.exe").Hash -ne $fakeLlama) -and (Test-Path "$inst\llamacpp\llamacpp.json"))
    Check 'CUDA-Ordner des Nutzers bleibt (cuda12\nutzer-cuda.dll)' (Test-Path "$inst\llamacpp\cuda12\nutzer-cuda.dll")
    if ($Sd) {
      Check 'stable-diffusion.cpp ersetzt (sd-server.exe echt, sd-cli und sdcpp.json da)' ((Test-Path "$inst\sdcpp\cpu\sd-server.exe") -and ((Get-FileHash "$inst\sdcpp\cpu\sd-server.exe").Hash -ne $fakeSd) -and (Test-Path "$inst\sdcpp\cpu\sd-cli.exe") -and (Test-Path "$inst\sdcpp\vulkan\sd-server.exe") -and (Test-Path "$inst\sdcpp\sdcpp.json"))
      Check 'stable-diffusion.cpp: CUDA-Ordner des Nutzers bleibt, kein cpu.new/.old übrig' ((Test-Path "$inst\sdcpp\cuda12\nutzer-cuda.dll") -and -not (Test-Path "$inst\sdcpp\cpu.new") -and -not (Test-Path "$inst\sdcpp\cpu.old"))
      $sdHash = (Get-FileHash "$inst\sdcpp\cpu\sd-server.exe").Hash
    }
    if ($Ls) { Check 'paneldeck-ls.exe (Full) neben paneldeck.exe' ((Get-FileHash "$inst\paneldeck-ls.exe").Hash -eq (Get-FileHash $Ls).Hash) }

    Write-Host '== Lite-Installer still danach: langpack\ bleibt unberührt, llama.cpp bleibt'
    [IO.File]::WriteAllText("$inst\langpack\marker-lite.txt", 'bleibt', $u8)
    $packHash = (Get-FileHash "$inst\langpack\pack.json").Hash
    $rc = Install $New 'neu (lite nach full)'
    Check 'Lite (still) Exit 0' ($rc -eq 0) "rc=$rc"
    Check 'Lite fasst langpack\ nicht an (Marker und pack.json unverändert)' ((Test-Path "$inst\langpack\marker-lite.txt") -and ((Get-FileHash "$inst\langpack\pack.json").Hash -eq $packHash))
    Check 'llama.cpp bleibt installiert' (Test-Path "$inst\llamacpp\cpu\llama-server.exe")
    Check 'CUDA-Ordner bleibt (Lite)' (Test-Path "$inst\llamacpp\cuda12\nutzer-cuda.dll")
    if ($Sd) { Check 'Lite fasst sdcpp\ nicht an (sd-server.exe unverändert)' ((Test-Path "$inst\sdcpp\cpu\sd-server.exe") -and ((Get-FileHash "$inst\sdcpp\cpu\sd-server.exe").Hash -eq $sdHash)) }

    Write-Host '== Full-Installer still, Sprachpaket in Benutzung (gesperrte Datei): altes Paket bleibt heil'
    [IO.File]::WriteAllText("$inst\langpack\marker-busy.txt", 'altes Paket', $u8)
    $lock = [IO.File]::Open("$inst\langpack\pack.json", 'Open', 'Read', 'None')
    try {
      $rc = Install $Full 'full (Paket gesperrt)'
      Write-Host "      Installer-Exit: $rc"
      Check 'Full (Paket gesperrt) endet ohne Hängen' ($rc -ne -999) "rc=$rc"
      Check 'gesperrtes Paket: bisheriges Paket unverändert (Marker da, pack.json gleich)' ((Test-Path "$inst\langpack\marker-busy.txt") -and (Test-Path "$inst\langpack\tools"))
      Check 'gesperrtes Paket: kein langpack.new übrig' (-not (Test-Path "$inst\langpack.new"))
      Check 'gesperrtes Paket: Programm trotzdem aktualisiert (paneldeck.exe neu)' ((Get-FileHash "$inst\paneldeck.exe").Hash -eq $newExeHash)
    } finally { $lock.Close() }
    Check 'nach dem Entsperren: pack.json lesbar und gleich' ((Get-FileHash "$inst\langpack\pack.json").Hash -eq $packHash)
  }

  Write-Host '== Deinstallation: Instanz-Autostart und eigene MCP-Einträge entfernen, fremde behalten'
  Stop-Process -Id $hub2.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Milliseconds 800
  Remove-Item $data -Recurse -Force -ErrorAction SilentlyContinue   # sonst fragt der Deinstaller nach den Daten
  $p1Val = '"' + $inst + '\paneldeck.exe" --profile p1 --tray'
  $foreignVal = '"' + $tmp + '\other\paneldeck.exe" --profile p1 --tray'
  New-ItemProperty -Path $runKey -Name $p1Name -Value $p1Val -PropertyType String -Force | Out-Null
  New-ItemProperty -Path $runKey -Name $foreignName -Value $foreignVal -PropertyType String -Force | Out-Null
  $claudeJson = Join-Path $prof '.claude.json'
  $cj = @{ numStartups = 1; mcpServers = @{ 'paneldeck' = @{ command = "$inst\paneldeck.exe"; args = @('mcp') }; 'paneldeck-p1' = @{ command = "$inst\paneldeck.exe"; args = @('mcp', '--profile', 'p1') }; 'paneldeck-other' = @{ command = "$tmp\other\paneldeck.exe"; args = @('mcp') } } }
  [IO.File]::WriteAllText($claudeJson, ($cj | ConvertTo-Json -Depth 6), $u8)
  # Ohne echtes `claude` im PATH und ohne CLAUDE_CONFIG_DIR: sonst könnte `claude mcp remove` die echte Konfiguration ändern.
  # Der Deinstaller nimmt dann den Ersatzweg (Einträge direkt aus der Schein-.claude.json entfernen).
  $iso = Enter-IsolatedTestEnv $tmp -NoConfigDir
  $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
  try { $u = Start-Process "$inst\Uninstall.exe" -ArgumentList '/S', "_?=$inst" -PassThru; $uok = $u.WaitForExit(120000); if (-not $uok) { $u.Kill() } }
  finally { Exit-IsolatedTestEnv $iso }
  Check 'Deinstaller endet' $uok
  Check 'Instanz-Autostart dieser exe entfernt' (-not (Reg $runKey $p1Name))
  Check 'Instanz-Autostart einer fremden exe bleibt' ((Reg $runKey $foreignName) -eq $foreignVal)
  Check 'Standard-Autostart entfernt' (-not (Reg $runKey 'Paneldeck'))
  Check 'Kontextmenü entfernt' (-not (@($regKeys | Where-Object { $_ -like '*Classes*' -and (Test-Path $_) }).Count))
  Check 'Mitgelieferte ConPTY entfernt' (-not (Test-Path "$inst\conpty.dll") -and -not (Test-Path "$inst\OpenConsole.exe") -and -not (Test-Path "$inst\licenses\LICENSE-ConPTY.txt"))
  if ($Ls) { Check 'paneldeck-ls.exe entfernt' (-not (Test-Path "$inst\paneldeck-ls.exe")) }
  if ($Full) {
    Check 'Sprachpaket entfernt' (-not (Test-Path "$inst\langpack"))
    Check 'llama.cpp-Builds entfernt, CUDA-Datei des Nutzers bleibt' (-not (Test-Path "$inst\llamacpp\cpu") -and -not (Test-Path "$inst\llamacpp\vulkan") -and (Test-Path "$inst\llamacpp\cuda12\nutzer-cuda.dll"))
    if ($Sd) { Check 'stable-diffusion.cpp-Builds entfernt, CUDA-Datei des Nutzers bleibt' (-not (Test-Path "$inst\sdcpp\cpu") -and -not (Test-Path "$inst\sdcpp\vulkan") -and -not (Test-Path "$inst\sdcpp\sdcpp.json") -and (Test-Path "$inst\sdcpp\cuda12\nutzer-cuda.dll")) }
  }
  $cjAfter = (Get-Content -Raw $claudeJson) | ConvertFrom-Json
  $names = @($cjAfter.mcpServers.PSObject.Properties.Name)
  Check 'MCP: paneldeck und paneldeck-p1 (diese exe) entfernt' (-not ($names -contains 'paneldeck') -and -not ($names -contains 'paneldeck-p1')) ($names -join ',')
  Check 'MCP: fremder Eintrag paneldeck-other bleibt' ($names -contains 'paneldeck-other') ($names -join ',')
}
finally {
  $env:USERPROFILE = $oldProfile
  Get-Process paneldeck -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$tmp*" } | Stop-Process -Force
  Start-Sleep -Milliseconds 700
  foreach ($k in $regKeys) { Remove-Item $k -Recurse -Force -ErrorAction SilentlyContinue }
  Remove-ItemProperty -Path $runKey -Name Paneldeck -ErrorAction SilentlyContinue
  foreach ($n in $p1Name, $foreignName) { Remove-ItemProperty -Path $runKey -Name $n -ErrorAction SilentlyContinue }
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
  Check 'Aufgeräumt: kein Registry-Rest' (-not (@($regKeys | Where-Object { Test-Path $_ }).Count) -and -not (Get-ItemProperty $runKey -Name Paneldeck, $p1Name, $foreignName -ErrorAction SilentlyContinue))
  Check 'Echter Desktop/Startmenü unberührt' (((Test-Path $realDesktopLnk) -eq $beforeDesktop) -and ((Test-Path $realStart) -eq $beforeStart))
  Check 'Temp-Ordner entfernt' (-not (Test-Path $tmp))
}
Write-Host "`nErgebnis: $pass bestanden, $fail fehlgeschlagen"
if ($fail) { exit 1 }
