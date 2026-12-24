<#
.SYNOPSIS
  Ende-zu-Ende-Test der Agenten-Schnittstelle (MCP) gegen eine echte, laufende Paneldeck-Instanz.

.DESCRIPTION
  Kopiert die .exe in einen frischen Temp-Ordner (eigener Datenordner, deine Einstellungen bleiben unberührt),
  startet sie minimiert und spricht per JSON-RPC mit `paneldeck.exe mcp` – so wie es ein Agent tut.
  Geprüft werden Protokoll, die drei Stufen (Aus/Lesen/Steuern), Lese- und Steuer-Werkzeuge, run_command in
  allen vorhandenen Shells, simulierte Claude-Hooks (queue_prompt/wait_for_status) und die Sicherheitsregeln.
  Dazu die Aufgaben-Werkzeuge je Modus: einfache Todo-Liste (Expertenmodus aus) und Projekte/Tickets (Expertenmodus an).
  Für den Ticket-Teil wird die Datenbank des Test-Datenordners per Python (sqlite3) mit einem kleinen Projekt "PAN"
  (Typ Task mit Workflow, Pflichtfeld "Area", Übergangsregel "Result", Dropdown "Priority") und dem Expertenmodus präpariert.
  Mit -Visible zusätzlich: Screenshot-Werkzeug (braucht ein sichtbares Fenster).
  Es werden weder Maus noch Tastatur benutzt.
  Isolation (tools\test-env.ps1): Hubs, Bruecken und Terminals laufen mit Schein-Profil (USERPROFILE, HOME, APPDATA,
  LOCALAPPDATA, CLAUDE_CONFIG_DIR unter dem Arbeitsordner), ohne CLAUDECODE/CLAUDE_*/ANTHROPIC_* und mit einem PATH, in
  dem nur ein Ersatz-claude (fakebin\claude.cmd) liegt; das echte Claude Code wird nie gestartet. Am Ende prueft der Test,
  dass das echte ~/.claude unberuehrt blieb.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File tools\smoke-mcp.ps1
  powershell -ExecutionPolicy Bypass -File tools\smoke-mcp.ps1 -Exe dist\paneldeck-0.20.0.exe -Visible
#>
param(
  [string]$Exe = "$PSScriptRoot\..\target\release\paneldeck.exe",
  [switch]$Visible,
  [switch]$KeepFiles,
  # Ordner fuer die Kopie der .exe und die Test-Datenordner (z. B. ein vom Virenscanner ausgenommener Ordner)
  [string]$WorkRoot = $env:TEMP,
  # Schutzpruefung streng: jede Aenderung von ~/.claude.json bzw. ~/.claude/settings.json ist ein Fehler (sonst nur,
  # wenn sie den Testordner nennt - ein gleichzeitig laufendes, echtes Claude Code schreibt ~/.claude.json laufend)
  [switch]$StrictClaudeConfig,
  # Konsolen-Host (#183): conpty.dll + OpenConsole.exe neben -Exe werden mitkopiert (tools\fetch-conpty.ps1 -Dest <ordner der exe>).
  #   auto    = Standardeinstellung; mitgelieferte ConPTY, wenn die Dateien da sind
  #   bundled = wie auto, aber die Dateien muessen da sein und genutzt werden
  #   system  = Einstellung "Mitgelieferten Konsolen-Host verwenden" aus (Dateien liegen trotzdem daneben)
  [ValidateSet('auto', 'bundled', 'system')][string]$ConPty = 'auto',
  # Ordner mit conpty.dll + OpenConsole.exe (Standard: der Ordner von -Exe); release.sh gibt dist\conpty an
  [string]$ConPtyDir = '',
  # OSC-52-Pruefung (#181) auslassen: sie setzt kurz die echte Windows-Zwischenablage (Text wird gesichert und
  # wiederhergestellt, eine Zwischenablage mit anderen als reinen Textformaten bleibt ohnehin unberuehrt)
  [switch]$NoClipboard,
  # zsh/fish-Integration (#57) in eigenen WSL-Test-Distributionen (nie der eigenen): Name einer Distribution mit Login-Shell
  # zsh bzw. fish. Ohne Angabe werden diese Pruefungen uebersprungen.
  [string]$WslZsh = $env:PANELDECK_TEST_WSL_ZSH,
  [string]$WslFish = $env:PANELDECK_TEST_WSL_FISH,
  # Tutorial (#143): Test-Build mit der Test-Schnittstelle des Tutorials, gebaut mit
  #   cargo build --release --features tutorial-test --target-dir E:\paneldeck-test\target-tutorial-test
  # Ohne Angabe wird der Tutorial-Teil uebersprungen. Die Ziele (Rechtecke) werden nur mit -Visible geprueft
  # (ein minimiertes Fenster hat keine Flaeche).
  [string]$TutorialExe = '',
  # llama.cpp (#404): Ersatz-llama-server (examples\fake_llama_server.rs, `cargo build --release --examples`). Ohne Angabe
  # wird er neben -Exe bzw. unter $env:CARGO_TARGET_DIR\release\examples und target\release\examples gesucht; fehlt er,
  # werden die llamacpp-Pruefungen uebersprungen. Es laeuft nie ein echtes llama.cpp und kein Modell.
  [string]$FakeLlama = ''
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $WorkRoot | Out-Null
$work = Join-Path $WorkRoot ("hubsmoke-" + [guid]::NewGuid().ToString('N').Substring(0, 8))
$dir = New-Item -ItemType Directory -Force "$work\hub"; $proj = New-Item -ItemType Directory -Force "$work\proj"
Copy-Item $Exe "$dir\paneldeck.exe"
$exeDir = if ($ConPtyDir) { $ConPtyDir } else { Split-Path $Exe }
if (-not $FakeLlama) {
  foreach ($c in @("$(Split-Path $Exe)\examples\fake_llama_server.exe", $(if ($env:CARGO_TARGET_DIR) { "$env:CARGO_TARGET_DIR\release\examples\fake_llama_server.exe" }), "$PSScriptRoot\..\target\release\examples\fake_llama_server.exe")) {
    if ($c -and (Test-Path $c)) { $FakeLlama = (Resolve-Path $c).Path; break }
  }
}
$hasConPty = (Test-Path "$exeDir\conpty.dll") -and (Test-Path "$exeDir\OpenConsole.exe")
if ($hasConPty) { Copy-Item "$exeDir\conpty.dll", "$exeDir\OpenConsole.exe" $dir }
if ($ConPty -eq 'bundled' -and -not $hasConPty) { Write-Host "-ConPty bundled: conpty.dll/OpenConsole.exe fehlen in $exeDir (tools\fetch-conpty.ps1 -Dest $exeDir)" -ForegroundColor Red; exit 1 }
$useBundled = $hasConPty -and $ConPty -ne 'system'
Write-Host ("Konsolen-Host: " + $(if ($useBundled) { 'mitgeliefert (OpenConsole)' } elseif ($ConPty -eq 'system') { 'Windows (Einstellung aus)' } else { 'Windows (keine mitgelieferten Dateien)' })) -ForegroundColor DarkGray
# Arbeitsordner des naechsten Hub-Starts (Set-Level), sonst der des Skripts.
$script:hubCwd = $null
# Farbabfragen (OSC 10/11) kommen nur mit der mitgelieferten ConPTY beim Programm an (#183).
$script:bundledConpty = $useBundled
# Datenordner der Test-Instanz (portabel neben der Kopie). Ein gesetztes PANELDECK_DATA bzw. PANELDECK_HUB_DATA
# eines umgebenden Paneldeck-Terminals wuerde Hub und Bruecke sonst auf andere Ordner lenken.
$data = "$dir\paneldeck-data"
# Themes (#309): ein gueltiges eigenes Theme mit Oberflaechenfarben und eine ungueltige Datei (fuer theme_list/theme_get).
New-Item -ItemType Directory -Force "$data\themes" | Out-Null
$ansi = '"ansi":["#000000","#cc3333","#33aa33","#ccaa33","#3366cc","#aa33aa","#33aaaa","#cccccc","#555555","#ff5555","#55ff55","#ffff55","#5599ff","#ff55ff","#55ffff","#ffffff"]'
[IO.File]::WriteAllText("$data\themes\smoke.json", '{"name":"Smoke Theme","dark":true,"fg":"#e0e0e0","bg":"#202020",' + $ansi + ',"ui":{"accent":"#0080ff","border":"@text/20","future_token":"#123456"},"future_field":1}', (New-Object Text.UTF8Encoding $false))
# Hintergrund (#387): ein Theme mit Verlauf und eines mit ungueltigem Bildpfad (faellt auf die Grundfarbe zurueck).
[IO.File]::WriteAllText("$data\themes\smoke-bg.json", '{"name":"Smoke Background","dark":true,"fg":"#e0e0e0","bg":"#202020",' + $ansi + ',"background":{"kind":"gradient","gradient":{"type":"linear","angle":90,"stops":[{"pos":0,"color":"#000000"},{"pos":100,"color":"@accent/40"}]},"brightness":-20,"areas":{"terminals":{"on":true,"opacity":70}},"future_bg":1}}', (New-Object Text.UTF8Encoding $false))
[IO.File]::WriteAllText("$data\themes\smoke-bad-bg.json", '{"name":"Smoke Bad Background","fg":"#e0e0e0","bg":"#202020",' + $ansi + ',"background":{"kind":"image","image":"..\\..\\secret.png","mode":"zoom"}}', (New-Object Text.UTF8Encoding $false))
[IO.File]::WriteAllText("$data\themes\broken.json", '{"name":"Broken","fg":"white","bg":"#000000",' + $ansi + '}', (New-Object Text.UTF8Encoding $false))
# Alle PANELDECK_*-Variablen eines umgebenden Paneldeck-Terminals entfernen: PANELDECK_SESSION/PORT/TOKEN (vom Hub in
# jedes Terminal gesetzt) liessen die Bruecke sonst als "Sitzung 1" der Test-Instanz gelten, und die Pruefungen
# "von aussen" schluegen fehl, wenn das Skript selbst in einem Paneldeck-Terminal laeuft.
Get-ChildItem Env: | Where-Object { $_.Name -like 'PANELDECK_*' } | ForEach-Object { Remove-Item -LiteralPath "Env:$($_.Name)" -ErrorAction SilentlyContinue }
# Isolation (fail closed): nie das echte Claude Code und nie das echte ~/.claude. Ab hier gelten fuer dieses Skript und damit
# fuer jeden Hub, jede Bruecke und jedes Terminal ein Schein-Profil unter $work\profile, ein PATH ohne echtes claude und ein
# Ersatz-claude in $work\fakebin (Aufrufe -> fakebin\calls.txt, Eingaben -> fakebin\input.txt). Siehe tools\test-env.ps1.
. "$PSScriptRoot\test-env.ps1"
$realHome = $env:USERPROFILE
$realSnap = Get-RealClaudeSnapshot $realHome
$tag = Split-Path -Leaf $work
$fakebin = New-FakeClaudeBin "$work\fakebin"
$calls = "$fakebin\calls.txt"; $inputs = "$fakebin\input.txt"
$script:iso = Enter-IsolatedTestEnv $work $fakebin
# OSC 52 (#181): Nur die fokussierte Sitzung im Fenster im Vordergrund darf kopieren. Der Test-Hub laeuft minimiert und ohne
# Fokus, deshalb hebt diese Variable (nur in der Umgebung der Test-Hubs) die Fokus-Regel auf; siehe src\app\osc52.rs.
$env:PANELDECK_TEST_OSC52_ANY_FOCUS = '1'
Write-Host "Isolation: USERPROFILE=$env:USERPROFILE, claude -> $((Get-Command claude -CommandType Application).Source)" -ForegroundColor DarkGray
# Die Terminals des Hubs bekommen ihre Umgebung von portable-pty frisch aus der Registry (echter PATH mit ~/.local/bin).
# Deshalb laeuft jede Sitzung ueber das Profil 1 "Smoke-Isolation" (Standardprofil jedes Projekts, auch jeder
# wiederhergestellten Sitzung), dessen Variablen PATH/Profil wieder auf die Schein-Umgebung setzen. Vor jedem Hub-Start.
$ptyEnv = Get-PtyIsolationEnv $script:iso
function Set-IsolationProfile {
  $u8 = New-Object Text.UTF8Encoding $false
  $f = "$data\settings.json"
  $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
  $p = [pscustomobject]@{ id = 1; name = 'Smoke-Isolation'; env = $ptyEnv }
  $all = @($p) + @($script:extraProfiles)
  if ($j.PSObject.Properties.Name -contains 'profiles') { $j.profiles = $all } else { $j | Add-Member profiles $all }
  [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), $u8)
  $sf = "$data\state.json"
  if (Test-Path $sf) {
    $s = [IO.File]::ReadAllText($sf).TrimStart([char]0xFEFF) | ConvertFrom-Json
    if (-not ($s.PSObject.Properties.Name -contains 'projects') -or -not @($s.projects).Count) { $s | Add-Member -Force projects @([pscustomobject]@{ id = 1; name = 'Standard' }) }
    foreach ($o in @($s.projects) + @($s.sessions | Where-Object { $_ })) { $o | Add-Member -Force profile 1 }
    [IO.File]::WriteAllText($sf, ($s | ConvertTo-Json -Depth 30), $u8)
  } else {
    [IO.File]::WriteAllText($sf, '{"projects":[{"id":1,"name":"Standard","profile":1}],"active_project":1,"next_id":1}', $u8)
  }
}
$script:extra = @()
$script:extraProfiles = @()
$script:prestart = $null
$script:pass = 0; $script:fail = 0; $script:hub = $null; $script:bridge = $null; $script:rpc = 0

function Check($name, [bool]$ok, $detail = '') {
  if ($ok) { $script:pass++; Write-Host "  ok    $name" -ForegroundColor Green }
  else { $script:fail++; Write-Host "  FAIL  $name  $detail" -ForegroundColor Red }
  $script:lastOk = $ok
}
# Pruefung, die in diesem Build nicht moeglich ist (z. B. Funktion eines anderen Teils fehlt): weder bestanden noch fehlgeschlagen.
$script:skip = 0
function Skip($name, $why) { $script:skip++; Write-Host "  skip  $name  ($why)" -ForegroundColor Yellow }
# #193: eine Ausgabezeile, die genau die Terminalbreite fuellt (ConPTY laesst den Zeilenvorschub weg, die Zeile gilt als
# umbrochen), kam als leere Ausgabe mit quality exact an. Geprueft: Breite-1, Breite, Breite+1, 2 x Breite (PowerShell, Git Bash).
# #197: Bei vollem Verlauf (Einstellung 1000 Zeilen, siehe Set-Level) verschoben sich alle absoluten Zeilen mit jedem
# Rollen; danach fand run_command das Echo nicht mehr (leere Ausgabe, quality heuristic). Verlauf fuellen, dann pruefen.
function Test-FullHistory([int]$sid, [string]$sh) {
  $fill = if ($sh -eq 'gitbash') { 'seq 1 1500' } else { '1..1500' }
  [void](Tool 'run_command' @{ session = $sid; command = $fill; timeout_secs = 40 })
  foreach ($i in 1..3) {
    $r = Tool 'run_command' @{ session = $sid; command = "echo voll-$i"; timeout_secs = 25 }
    Check "run_command $sh (voller Verlauf, Befehl ${i}: Ausgabe exakt)" ($r.data.finished -and $r.data.output -eq "voll-$i" -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
  }
  Test-WrapWidth $sid $sh 'voller Verlauf: '
}
function Test-WrapWidth([int]$sid, [string]$sh, [string]$prefix = '') {
  $cols = (Tool 'read_terminal' @{ session = $sid; lines = 1 }).data.cols
  if (-not $cols) { Skip "${prefix}run_command $sh (Zeile in Terminalbreite)" 'cols unbekannt'; return }
  foreach ($n in @(($cols - 1), $cols, ($cols + 1), (2 * $cols))) {
    $cmd = if ($sh -eq 'gitbash') { "printf 'w%.0s' `$(seq 1 $n); echo" } else { "'w' * $n" }
    $r = Tool 'run_command' @{ session = $sid; command = $cmd; timeout_secs = 25 }
    $want = 'w' * $n
    Check "${prefix}run_command $sh (Zeile mit $n Zeichen bei $cols Spalten: Ausgabe exakt)" ($r.data.finished -and $r.data.output -eq $want -and $r.data.quality -eq 'exact') "len=$("$($r.data.output)".Length) q=$($r.data.quality) finished=$($r.data.finished)"
  }
}
# #264: Mit der ConPTY von Windows (aelterer conhost) blieb das Terminal nach einer Zeile in genau Terminalbreite, die
# allein in einem Frame von conhost endet, eine Zeile hinter conhost: Die Leerzeile vor dem Git-Bash-Prompt fehlte, und
# ein spaeterer Befehl, den conhost nach Enter absolut neu zeichnet (laenger als eine Zeile), erschien doppelt.
# `sleep 1` trennt die volle Zeile vom Zeilenvorschub (eigener Frame). Nur Sitzungen mit console_host = system; zeichnet
# ein neuerer conhost ohnehin richtig, gelten die Pruefungen genauso.
function Test-ConhostWrap([int]$sid, [string]$prefix = '') {
  $name = "${prefix}#264 Git Bash, Zeile in Terminalbreite (System-ConPTY)"
  $me = @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $sid })
  if ($me.Count -ne 1 -or $me[0].console_host -ne 'system') { Skip $name "console_host = $(if ($me.Count) { $me[0].console_host } else { '?' })"; return }
  $cols = (Tool 'read_terminal' @{ session = $sid; lines = 1 }).data.cols
  if (-not $cols) { Skip $name 'cols unbekannt'; return }
  [void](Tool 'run_command' @{ session = $sid; command = 'clear'; timeout_secs = 15 })
  $r = Tool 'run_command' @{ session = $sid; command = "printf 'x%.0s' `$(seq 1 `$COLUMNS); sleep 1; echo"; timeout_secs = 25 }
  $x = 'x' * $cols
  Check "$name`: Ausgabe exakt" ($r.data.finished -and $r.data.output -eq $x -and $r.data.quality -eq 'exact') "len=$("$($r.data.output)".Length) q=$($r.data.quality) finished=$($r.data.finished)"
  # Lange Pause wie beim Nutzer, dann ein Befehl laenger als eine Zeile.
  Start-Sleep 3
  $r = Tool 'run_command' @{ session = $sid; command = "echo nach-264 # $('z' * $cols)"; timeout_secs = 25 }
  Check "$name`: naechster Befehl exakt" ($r.data.finished -and $r.data.output -eq 'nach-264' -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
  Start-Sleep -Milliseconds 500
  $lines = @("$((Tool 'read_terminal' @{ session = $sid; screen = $true }).data.text)" -split "`r?`n" | ForEach-Object { $_.TrimEnd() })
  $i = [array]::IndexOf($lines, $x)
  $blank = $i -ge 0 -and $i + 2 -lt $lines.Count -and $lines[$i + 1] -eq '' -and $lines[$i + 2] -ne ''
  Check "$name`: Leerzeile vor dem Prompt bleibt" $blank ($lines -join ' | ')
  $echoes = @($lines | Where-Object { $_ -match '^\$ echo nach-264 #' }).Count
  Check "$name`: Echo des naechsten Befehls genau einmal" ($echoes -eq 1) "Echos=${echoes}: $($lines -join ' | ')"
}
# OSC 52 (#181): ein Programm im Terminal kopiert in die Zwischenablage, der Hub legt den Text in die Windows-Zwischenablage.
# Beruehrt die echte Zwischenablage: vorhandener Text wird vorher gesichert und danach wiederhergestellt (nur, wenn
# inzwischen niemand anderes etwas kopiert hat). Enthaelt sie andere als reine Textformate (Bild, Dateien, HTML, RTF ...), wird die
# Pruefung uebersprungen und die Zwischenablage nicht angefasst. -NoClipboard ueberspringt sie immer.
function Test-Osc52([int]$sid, [string]$sh) {
  $name = "OSC 52: Programm in $sh kopiert in die Windows-Zwischenablage"
  if ($NoClipboard) { Skip $name '-NoClipboard'; return }
  Add-Type -AssemblyName System.Windows.Forms
  $C = [System.Windows.Forms.Clipboard]
  try {
    # Nur reine Textformate (leere Zwischenablage = keine Formate) - alles andere ginge beim Wiederherstellen verloren.
    $textOnly = @('Text', 'UnicodeText', 'OEMText', 'Locale', 'System.String')
    $obj = $C::GetDataObject()
    $formats = if ($obj) { @($obj.GetFormats()) } else { @() }
    $other = @($formats | Where-Object { $textOnly -notcontains $_ })
    if ($other.Count -gt 0) {
      Skip $name "Zwischenablage enthaelt andere Formate ($($other -join ', ')) und bleibt unberuehrt"; return
    }
    $had = $C::ContainsText(); $saved = if ($had) { $C::GetText() } else { '' }
  } catch { Skip $name "Zwischenablage nicht lesbar: $($_.Exception.Message)"; return }
  $marker = 'hello-osc52-' + [guid]::NewGuid().ToString('N').Substring(0, 8)
  $cmd = if ($sh -eq 'gitbash') { "printf '\033]52;c;%s\a' `"`$(printf $marker | base64)`"" }
         else { '$b = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(''' + $marker + ''')); [Console]::Write("$([char]27)]52;c;$b$([char]7)")' }
  $r = Tool 'run_command' @{ session = $sid; command = $cmd; timeout_secs = 25 }
  $got = ''
  for ($i = 0; $i -lt 50 -and $got -ne $marker; $i++) { Start-Sleep -Milliseconds 100; try { $got = $C::GetText() } catch { } }
  Check $name ($got -eq $marker) "Zwischenablage: '$got', run_command: $($r.text)"
  try {
    if ($C::GetText() -eq $marker) { if ($had) { $C::SetText($saved) } else { $C::Clear() } }
  } catch { Write-Host "  Hinweis: Zwischenablage nicht wiederhergestellt: $($_.Exception.Message)" -ForegroundColor Yellow }
}
# Tastenkodierung (#183): send_keys kodiert wie die Tastatur. Ein klassisches Konsolenprogramm ([Console]::ReadKey =
# ReadConsoleInput) und ein Programm mit VT-Eingabe (node im Rohmodus wie Claude Code, ohne und mit kitty-Flags).
function Test-Keys([int]$sid) {
  $out = Join-Path $work 'keys-classic.txt'
  Remove-Item -LiteralPath $out -ErrorAction SilentlyContinue
  $cmd = '$r = 1..4 | ForEach-Object { $k = [Console]::ReadKey($true); ''{0}/{1}/{2}'' -f $k.Key, $k.Modifiers, [int]$k.KeyChar }; [IO.File]::WriteAllText(''' + $out + ''', ($r -join '' ''))'
  [void](Tool 'send_text' @{ session = $sid; text = $cmd; submit = $true })
  Start-Sleep -Milliseconds 1500
  foreach ($k in @('ctrl+backspace', 'alt+.', 'ctrl+space', 'shift+enter')) { [void](Tool 'send_keys' @{ session = $sid; keys = @($k) }); Start-Sleep -Milliseconds 300 }
  for ($i = 0; $i -lt 50 -and -not (Test-Path -LiteralPath $out); $i++) { Start-Sleep -Milliseconds 100 }
  $got = if (Test-Path -LiteralPath $out) { [IO.File]::ReadAllText($out) } else { '<nichts>' }
  # Umschalt+Enter kommt bei klassischen Programmen als Alt+Enter an (ESC CR, damit VT-Programme es behalten).
  Check 'send_keys (#183): klassisches Programm bekommt Strg+Rueck, Alt+., Strg+Leertaste (win32-input)' ($got -eq 'Backspace/Control/127 OemPeriod/Alt/46 Spacebar/Control/32 Enter/Alt/13') $got
  if (-not (Get-Command node -ErrorAction SilentlyContinue)) { Skip 'send_keys (#183): Programm mit VT-Eingabe' 'node fehlt'; return }
  $js = Join-Path $work 'keys-vt.js'
  [IO.File]::WriteAllText($js, @'
const fs = require('fs');
const out = process.argv[2], fl = process.argv[3] || '';
process.stdin.setRawMode(true); process.stdin.resume();
const got = [];
process.stdin.on('data', d => { for (const c of d) got.push(c); });
if (fl) process.stdout.write('\x1b[>' + fl + 'u');
process.stdout.write('keys-ready\r\n');
setTimeout(() => { if (fl) process.stdout.write('\x1b[<u'); fs.writeFileSync(out, got.map(c => c.toString(16).padStart(2, '0')).join(' ')); process.exit(0); }, 3500);
'@)
  foreach ($case in @(@('', '1b 0d 1b 2e 08'), @('1', '1b 5b 31 33 3b 32 75 1b 5b 34 36 3b 33 75 1b 5b 31 32 37 3b 35 75'))) {
    $fl = $case[0]; $want = $case[1]
    $out = Join-Path $work "keys-vt$fl.txt"
    Remove-Item -LiteralPath $out -ErrorAction SilentlyContinue
    [void](Tool 'send_text' @{ session = $sid; text = "node '$js' '$out' '$fl'"; submit = $true })
    Start-Sleep -Milliseconds 1500
    foreach ($k in @('shift+enter', 'alt+.', 'ctrl+backspace')) { [void](Tool 'send_keys' @{ session = $sid; keys = @($k) }); Start-Sleep -Milliseconds 300 }
    for ($i = 0; $i -lt 60 -and -not (Test-Path -LiteralPath $out); $i++) { Start-Sleep -Milliseconds 100 }
    $got = if (Test-Path -LiteralPath $out) { [IO.File]::ReadAllText($out) } else { '<nichts>' }
    $what = if ($fl) { 'mit kitty-Flags: CSI 13;2u, CSI 46;3u, CSI 127;5u' } else { 'ohne kitty: ESC CR, ESC ., 0x08' }
    Check "send_keys (#183): VT-Programm (node) $what" ($got -eq $want) $got
    Start-Sleep -Milliseconds 500
  }
}
function Set-Level($level, [switch]$Empty, [switch]$Tray) {
  Stop-Hub
  $f = "$data\settings.json"
  New-Item -ItemType Directory -Force "$data" | Out-Null
  $j = if (Test-Path $f) { [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json } else { [pscustomobject]@{} }
  if ($j.PSObject.Properties.Name -contains 'mcp_level') { $j.mcp_level = $level } else { $j | Add-Member mcp_level $level }
  # Festes Theme, das nicht das erste der Liste ist: Farbabfragen (OSC 11) muessen dessen Werte melden (#183).
  $j | Add-Member -NotePropertyName theme -NotePropertyValue 'Dracula' -Force
  if ($ConPty -eq 'system') { $j | Add-Member -Force bundled_conpty $false }
  # Kleinster Verlauf (1000 Zeilen), damit Test-FullHistory ihn schnell fuellt (#197).
  $j | Add-Member -Force scrollback_lines 1000
  [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
  if ($script:prestart) { & $script:prestart }
  # -Empty: ohne gespeicherte Sitzungen (Set-IsolationProfile legt dann einen state.json nur mit dem Projekt an)
  if ($Empty) { Remove-Item -LiteralPath "$data\state.json" -ErrorAction SilentlyContinue }
  Set-IsolationProfile
  $style = if ($Visible) { 'Normal' } else { 'Minimized' }
  $cwdArg = if ($script:hubCwd) { @{ WorkingDirectory = $script:hubCwd } } else { @{} }
  # Paneldeck startet ohne Terminal (#111); sonst eine Sitzung des Nutzers per --open anlegen (wie ein Start aus dem Explorer).
  if ($Empty) {
    $script:hub = Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle $style @cwdArg
  } elseif ($Tray) {
    # Vorbereiteten state.json behalten; mit --tray bleiben auch wiederhergestellte weitere Fenster verborgen (#110).
    $script:hub = Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle $style -ArgumentList '--tray' @cwdArg
  } else {
    $script:hub = Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle $style -ArgumentList '--open', "`"$proj`"" @cwdArg
  }
  $t0 = Get-Date
  while (-not (Test-Path "$data\ipc.json") -and ((Get-Date) - $t0).TotalSeconds -lt 20) { Start-Sleep -Milliseconds 200 }
  Start-Sleep 2
  Start-Bridge
}
function Stop-Hub {
  if ($script:bridge -and -not $script:bridge.HasExited) { try { $script:bridge.StandardInput.Close(); [void]$script:bridge.WaitForExit(2000) } catch {} ; if (-not $script:bridge.HasExited) { $script:bridge.Kill() } }
  if ($script:hub -and -not $script:hub.HasExited) { $script:hub.Kill(); Start-Sleep -Milliseconds 800 }
  Remove-Item -LiteralPath "$data\ipc.json" -ErrorAction SilentlyContinue
}
function Start-Bridge {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = "$dir\paneldeck.exe"; $psi.Arguments = 'mcp'
  $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
  $script:bridge = [System.Diagnostics.Process]::Start($psi); $script:rpc = 0
}
function Send-Raw([string]$line) {
  $b = (New-Object Text.UTF8Encoding $false).GetBytes($line + "`n")
  $script:bridge.StandardInput.BaseStream.Write($b, 0, $b.Length); $script:bridge.StandardInput.BaseStream.Flush()
}
# Ein nach Zeitablauf noch offenes Lesen wird beim naechsten Aufruf weiterverwendet (ein zweites ReadLineAsync auf
# demselben Strom wirft) – noetig fuer Pruefungen, die auf "keine Antwort" warten (#460).
function Read-Line($ms = 20000) {
  if (-not $script:pendingRead -or -not [object]::ReferenceEquals($script:pendingFor, $script:bridge)) { $script:pendingRead = $script:bridge.StandardOutput.ReadLineAsync(); $script:pendingFor = $script:bridge }
  $t = $script:pendingRead
  if ($t.Wait($ms)) { $script:pendingRead = $null; $t.Result | ConvertFrom-Json } else { $null }
}
function Rpc($method, $params = $null, $ms = 20000) {
  $script:rpc++; $m = @{ jsonrpc = '2.0'; id = $script:rpc; method = $method }; if ($null -ne $params) { $m.params = $params }
  Send-Raw ($m | ConvertTo-Json -Depth 20 -Compress); Read-Line $ms
}
function Tool($name, $arguments = @{}, $ms = 30000) {
  $r = Rpc 'tools/call' @{ name = $name; arguments = $arguments } $ms
  if ($null -ne $r -and $r.PSObject.Properties.Name -contains 'result') {
    $c = $r.result.content | Where-Object type -eq 'text' | Select-Object -First 1
    [pscustomobject]@{ err = [bool]$r.result.isError; text = $c.text; data = $r.result.structuredContent; raw = $r.result }
  } else { [pscustomobject]@{ err = $true; text = 'KEINE ANTWORT'; data = $null; raw = $r } }
}
function Code($r) { if ($r.err) { ($r.text -split ':')[0] } else { '' } }
# Inhalt einer Datei des Ersatz-claude (leer, wenn es sie nicht gibt); wartet bis $ms auf $pattern.
function Wait-FakeFile([string]$f, [string]$pattern, [int]$ms = 15000) {
  $t0 = Get-Date
  do {
    $txt = if (Test-Path -LiteralPath $f) { try { [IO.File]::ReadAllText($f) } catch { '' } } else { '' }
    if ($txt -match $pattern) { return $txt }
    Start-Sleep -Milliseconds 250
  } while (((Get-Date) - $t0).TotalMilliseconds -lt $ms)
  $txt
}
# Jeder gefundene claude-Pfad (eine Zeile je Treffer) muss im Ersatz-Ordner liegen; mindestens einer.
function Only-Fake([string]$out) {
  $l = @(($out -split "`r?`n") | ForEach-Object { $_.Trim() } | Where-Object { $_ })
  $l.Count -ge 1 -and -not ($l | Where-Object { $_ -notmatch 'fakebin[\\/]claude(\.cmd)?$' })
}
$script:psClaudeFake = $false

try {
  Write-Host "== Protokoll" -ForegroundColor Cyan
  Set-Level 'Off'
  $i = Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } }
  Check 'initialize: Version und Name' ($i.result.protocolVersion -eq '2025-06-18' -and $i.result.serverInfo.name -eq 'paneldeck')
  # #453: kurze Anweisungen (Claude Code kuerzt alles ueber 2 KB), die harten Regeln stehen vor den ersten Schritten
  $ins = [string]$i.result.instructions
  Check 'initialize: Anweisungen unter 2 KB, harte Regeln vor den ersten Schritten (#453)' ($ins.Length -gt 200 -and $ins.Length -le 2048 -and $ins.IndexOf('Hard rules') -ge 0 -and $ins.IndexOf('Hard rules') -lt $ins.IndexOf('First steps') -and $ins -match 'own session') "Laenge $($ins.Length)"
  Send-Raw '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  Check 'ping' ((Rpc 'ping').result -ne $null)
  Check 'unbekannte Methode -> -32601' ((Rpc 'gibt/es/nicht').error.code -eq -32601)
  Send-Raw '{kaputt'; Check 'Parse-Fehler -> -32700' ((Read-Line).error.code -eq -32700)
  $l = Rpc 'tools/list'; Check 'tools/list (Aus): volle Liste' ($l.result.tools.Count -ge 14)
  $off = Tool 'list_sessions'
  Check 'Stufe Aus: Aufruf verweigert' ((Code $off) -eq 'mcp_disabled')
  # #456: auch Fehler tragen request_id/server_time/duration_ms (in _meta, structuredContent und als letzte Textzeile)
  Check 'Fehlerantwort: request_id, server_time, duration_ms (#456)' ($off.raw._meta.request_id -match '^[0-9a-f]{6}-\d+$' -and $off.raw._meta.server_time -match '^\d{4}-\d\d-\d\dT' -and $off.raw._meta.duration_ms -ge 0 -and $off.data.request_id -eq $off.raw._meta.request_id -and $off.text -match "(?m)^request_id: $($off.raw._meta.request_id)$") $off.text
  # #460: Grund, Hinweis, retryable und Start-Kennung des Hubs auch bei Stufe Aus
  Check 'Stufe Aus: reason interface_off, hint, retryable false (#460)' ($off.data.error.reason -eq 'interface_off' -and $off.data.error.hint -and $off.data.error.retryable -eq $false -and $off.text -match '(?m)^reason: interface_off$' -and $off.text -match '(?m)^retryable: false$' -and $off.text.StartsWith('mcp_disabled: ')) $off.text
  Check 'Fehlerantwort: boot_id (8 Hex) und boot_time in _meta, structuredContent und Text (#460)' ($off.raw._meta.boot_id -match '^[0-9a-f]{8}$' -and $off.raw._meta.boot_time -match '^\d{4}-\d\d-\d\dT' -and $off.data.boot_id -eq $off.raw._meta.boot_id -and $off.text -match "(?m)^boot_id: $($off.raw._meta.boot_id)$") $off.text
  $script:boot0 = $off.raw._meta.boot_id
  Check 'Stufe Aus: auch get_server_info und get_capabilities -> mcp_disabled (#460)' ((Code (Tool 'get_server_info')) -eq 'mcp_disabled' -and (Code (Tool 'get_capabilities')) -eq 'mcp_disabled')
  # #460, Detail 15: unbekanntes Werkzeug / arguments kein Objekt sind Werkzeugfehler – bei Aus bleibt es mcp_disabled
  $unk = Tool 'gibt_es_nicht_460'
  Check 'Stufe Aus: unbekanntes Werkzeug -> mcp_disabled statt -32602 (#460)' ((Code $unk) -eq 'mcp_disabled' -and $unk.raw._meta.request_id) $unk.text
  $na = Rpc 'tools/call' @{ name = 'list_sessions'; arguments = 5 }
  Check 'Stufe Aus: arguments kein Objekt -> mcp_disabled statt -32602 (#460)' ($na.result.isError -and $na.result.structuredContent.error.code -eq 'mcp_disabled') ($na | ConvertTo-Json -Compress -Depth 6)

  Write-Host "== Stufe: Nur lesen" -ForegroundColor Cyan
  Set-Level 'Read' -Empty
  $ls0 = Tool 'list_sessions'; Check 'Start ohne Terminal (#111): keine Sitzung' (-not $ls0.err -and @($ls0.data.sessions).Count -eq 0) $ls0.text
  Set-Level 'Read'
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  $l = Rpc 'tools/list'; $names = @($l.result.tools | ForEach-Object name)
  Check 'tools/list nur Lese-Werkzeuge' ($names -contains 'list_sessions' -and $names -contains 'read_terminal' -and $names -notcontains 'send_text')
  $ls = Tool 'list_sessions'; Check 'list_sessions' (-not $ls.err -and $ls.data.sessions.Count -ge 1)
  $ls2 = Tool 'list_sessions'
  Check 'Antwort: request_id (je Aufruf neu), server_time, duration_ms in _meta und im Ergebnis (#456)' ($ls.raw._meta.request_id -and $ls2.raw._meta.request_id -and $ls.raw._meta.request_id -ne $ls2.raw._meta.request_id -and $ls.data.request_id -eq $ls.raw._meta.request_id -and $ls.data.server_time -and $null -ne $ls.data.duration_ms)
  Check 'mcp-log.jsonl: Eintrag mit derselben request_id (#456)' ((Get-Content -LiteralPath (Join-Path $data 'mcp-log.jsonl') -Raw -ErrorAction SilentlyContinue) -match [regex]::Escape('"request_id":"' + $ls.raw._meta.request_id + '"')) "request_id=$($ls.raw._meta.request_id)"
  # #460: Selbstbeschreibung, strukturierte Fehler, Start-Kennung
  # Set-Level startet den Hub neu: gegenüber Stufe Aus eine neue boot_id, innerhalb dieses Laufs dieselbe.
  Check 'boot_id bleibt gleich, solange der Hub laeuft (#460)' ($ls.raw._meta.boot_id -match '^[0-9a-f]{8}$' -and $ls2.raw._meta.boot_id -eq $ls.raw._meta.boot_id -and $ls2.data.boot_id -eq $ls.raw._meta.boot_id) "$($ls.raw._meta.boot_id) / $($ls2.raw._meta.boot_id)"
  Check 'boot_id nach Neustart des Hubs neu (#460)' ($ls.raw._meta.boot_id -ne $script:boot0) "$($ls.raw._meta.boot_id) / $($script:boot0)"
  $si = Tool 'get_server_info'
  Check 'get_server_info: Version, Protokolle, boot_id wie in _meta (#460)' (-not $si.err -and $si.data.name -eq 'paneldeck' -and $si.data.version -match '^\d+\.\d+\.\d+' -and @($si.data.protocol_versions).Count -ge 1 -and $si.data.boot_id -eq $si.raw._meta.boot_id -and $si.data.level -eq 'read') $si.text
  $cap = Tool 'get_capabilities'
  Check 'get_capabilities: Stufe, Modus, Schalter, Grenzen, Funktionen (#460)' (-not $cap.err -and $cap.data.level -eq 'read' -and $cap.data.mode -in @('simple', 'expert') -and $cap.data.switches.close_any_session -is [bool] -and $cap.data.limits.max_concurrent_calls -eq 8 -and $cap.data.features.claude_mode -is [bool] -and $null -ne $cap.data.access) $cap.text
  Check 'get_capabilities: keine Pfade, Ports oder Token (#460)' ($cap.text -notmatch '[A-Za-z]:\\\\' -and $cap.text -notmatch '(?i)"(port|token|path|dir)"') $cap.text
  $gi = Tool 'get_instructions'
  Check 'get_instructions: Regeln und Themenliste (#460)' (-not $gi.err -and $gi.data.rules -match 'own session' -and @($gi.data.topics).Count -ge 10 -and (@($gi.data.topics | ForEach-Object name) -contains 'errors')) $gi.text
  $ge = Tool 'get_instructions' @{ topic = 'errors' }
  Check 'get_instructions errors: Tabelle mit Gruenden (#460)' (-not $ge.err -and $ge.data.text -match 'interface_off' -and $ge.data.text -match 'unknown_tool') $ge.text
  $gu = Tool 'get_instructions' @{ topic = 'gibt_es_nicht' }
  Check 'get_instructions: unbekanntes Thema -> not_found/unknown_topic (#460)' ((Code $gu) -eq 'not_found' -and $gu.data.error.reason -eq 'unknown_topic') $gu.text
  $hp = Tool 'help' @{ tool = 'run_command' }
  Check 'help run_command: Schema, Stufe, bei Nur lesen nicht nutzbar (Grund level) (#460)' (-not $hp.err -and $hp.data.level -eq 'control' -and $hp.data.available_now -eq $false -and $hp.data.reason -eq 'level' -and $hp.data.input_schema.properties.command) $hp.text
  Check 'help: tool und topic zugleich -> bad_args (#460)' ((Code (Tool 'help' @{ tool = 'whoami'; topic = 'rules' })) -eq 'bad_args')
  $ft = Tool 'find_tool' @{ query = 'ticket comment'; include_schema = $true; limit = 5 }
  Check 'find_tool: Treffer mit Stufe, available_now und Schema (#460)' (-not $ft.err -and @($ft.data.tools).Count -ge 1 -and @($ft.data.tools).Count -le 5 -and $null -ne $ft.data.tools[0].available_now -and $ft.data.tools[0].input_schema) $ft.text
  $fl = Tool 'find_tool' @{ query = 'read_terminal' }
  Check 'find_tool: genauer Name zuerst, jetzt nutzbar (#460)' ($fl.data.tools[0].name -eq 'read_terminal' -and $fl.data.tools[0].available_now -eq $true) $fl.text
  $unk = Tool 'gibt_es_nicht_460'
  Check 'unbekanntes Werkzeug: not_found/unknown_tool als Werkzeugfehler mit request_id (#460)' ((Code $unk) -eq 'not_found' -and $unk.data.error.reason -eq 'unknown_tool' -and $unk.data.error.hint -match 'find_tool' -and $unk.raw._meta.request_id) $unk.text
  $na = Rpc 'tools/call' @{ name = 'list_sessions'; arguments = 5 }
  Check 'arguments kein Objekt: bad_args/arguments_not_object (#460)' ($na.result.isError -and $na.result.structuredContent.error.code -eq 'bad_args' -and $na.result.structuredContent.error.reason -eq 'arguments_not_object' -and $na.result._meta.request_id) ($na | ConvertTo-Json -Compress -Depth 6)
  $fb = Tool 'send_text' @{ session = $ls.data.sessions[0].id; text = 'x' }
  Check 'Stufe zu niedrig: forbidden/level, nicht wiederholbar (#460)' ((Code $fb) -eq 'forbidden' -and $fb.data.error.reason -eq 'level' -and $fb.data.error.retryable -eq $false) $fb.text
  # #460 Teil 4: Ueberblick, Vorlagen; cancel_queued braucht Steuern
  $ov = Tool 'overview'
  Check 'overview: Server (Version, Stufe, boot_id, Profil full), Sitzungen kurz, truncated (#460)' (-not $ov.err -and $ov.data.server.level -eq 'read' -and $ov.data.server.boot_id -eq $ov.raw._meta.boot_id -and $ov.data.server.tools_profile -eq 'full' -and @($ov.data.sessions).Count -eq $ov.data.sessions_total -and $ov.data.truncated -eq $false -and ($ov.data.sessions[0].PSObject.Properties.Name -contains 'needs_you') -and ($ov.data.sessions[0].PSObject.Properties.Name -contains 'handle')) $ov.text
  Check 'overview: hoechstens etwa 8 KB (#460)' ($ov.text.Length -le 9000) "$($ov.text.Length)"
  $lt = Tool 'list_templates'
  Check 'list_templates: Vorlagen, Gruppen, Shells (mit Standard), Profile (#460)' (-not $lt.err -and $null -ne $lt.data.templates -and $null -ne $lt.data.groups -and @($lt.data.shells).Count -ge 1 -and @($lt.data.shells | Where-Object { $_.default }).Count -le 1 -and $null -ne $lt.data.profiles) $lt.text
  $cq = Tool 'cancel_queued' @{ session = $ls.data.sessions[0].id; queue_id = 1 }
  Check 'cancel_queued bei Nur lesen: forbidden/level (#460)' ((Code $cq) -eq 'forbidden' -and $cq.data.error.reason -eq 'level') $cq.text
  $sid = $ls.data.sessions[0].id
  Check 'list_sessions: Feld window (0 = Hauptfenster)' ($ls.data.sessions[0].PSObject.Properties.Name -contains 'window' -and $ls.data.sessions[0].window -eq 0)
  Check 'list_sessions: Terminal hat kind = terminal' ($ls.data.sessions[0].kind -eq 'terminal') ($ls.data.sessions[0] | ConvertTo-Json -Compress)
  $rt = Tool 'read_terminal' @{ session = $sid; lines = 5 }; Check 'read_terminal' (-not $rt.err -and $null -ne $rt.data.text)
  # #460 Teil 3: Sitzungsdetails, Cursor, wait_for_output
  $s0 = $ls.data.sessions[0]
  Check 'list_sessions: started_at, status_source, status_since, needs_you (#460)' ($s0.started_at -match '^\d{4}-\d\d-\d\dT' -and $s0.status_source -in @('hooks', 'screen', 'fallback', 'chat', 'process', 'none') -and $s0.PSObject.Properties.Name -contains 'status_since' -and $s0.needs_you -is [bool]) ($s0 | ConvertTo-Json -Compress)
  $gs = Tool 'get_session' @{ session = $sid }
  Check 'get_session: shell, cwd_source, owner/queue vorbehalten, keine Befehlszeile (#460)' (-not $gs.err -and $gs.data.id -eq $sid -and $gs.data.shell.pid -gt 0 -and $gs.data.cwd_source -in @('shell_integration', 'claude_hooks', 'start') -and $gs.data.PSObject.Properties.Name -contains 'owner' -and $null -eq $gs.data.owner -and $null -eq $gs.data.queue -and $null -eq $gs.data.approval -and $gs.text -notmatch '(?i)command_line|cmdline') $gs.text
  Check 'get_session: unbekannte Sitzung -> not_found (#460)' ((Code (Tool 'get_session' @{ session = 999999 })) -eq 'not_found')
  Check 'read_terminal: next_cursor (#460)' ($rt.data.next_cursor -match '^pd1\.[0-9a-f]{8}\.t\.') $rt.text
  $rc = Tool 'read_terminal' @{ session = $sid; cursor = $rt.data.next_cursor }
  Check 'read_terminal mit cursor: nur Neues, neuer next_cursor, keine Luecke (#460)' (-not $rc.err -and $rc.data.next_cursor -and $rc.data.gap -eq $false -and $rc.data.restarted -eq $false) $rc.text
  $bc = Tool 'read_terminal' @{ session = $sid; cursor = 'pd1.zz' }
  Check 'read_terminal: kaputter Cursor -> bad_args/bad_cursor (#460)' ((Code $bc) -eq 'bad_args' -and $bc.data.error.reason -eq 'bad_cursor') $bc.text
  $parts = "$($rt.data.next_cursor)".Split('.'); $parts[1] = if ($parts[1] -eq '00000000') { '11111111' } else { '00000000' }
  $sc = Tool 'read_terminal' @{ session = $sid; cursor = ($parts -join '.') }
  Check 'read_terminal: Cursor eines frueheren Starts -> bad_args/stale_cursor (#460)' ((Code $sc) -eq 'bad_args' -and $sc.data.error.reason -eq 'stale_cursor') $sc.text
  $ac = Tool 'read_terminal' @{ session = $sid; strip_ansi = $false; lines = 5 }
  Check 'read_terminal strip_ansi=false: keine Cursorbewegungen (#460)' (-not $ac.err -and "$($ac.data.text)" -notmatch "\x1b\[[0-9;]*[ABCDHJK]") $ac.text
  $bp = Tool 'wait_for_output' @{ session = $sid; pattern = '('; regex = $true; timeout_secs = 2 }
  Check 'wait_for_output: ungueltige Regex -> bad_args/bad_pattern (#460)' ((Code $bp) -eq 'bad_args' -and $bp.data.error.reason -eq 'bad_pattern') $bp.text
  $wq = Tool 'wait_for_output' @{ session = $sid; pattern = 'smoke-gibt-es-nie-460'; quiet_ms = 300; timeout_secs = 10 } 20000
  Check 'wait_for_output bei Lesen: ruhiges Terminal -> quiet, Cursor (#460)' (-not $wq.err -and $wq.data.matched -eq $false -and $wq.data.reason -in @('quiet', 'timeout') -and $wq.data.cursor -match '^pd1\.') $wq.text
  Check 'wait_for_output: session und process zugleich -> bad_args (#460)' ((Code (Tool 'wait_for_output' @{ session = $sid; process = 1; pattern = 'x' })) -eq 'bad_args')
  # #574: Fensternummern bei Stufe Lesen (window bleibt ab 0, window_id zaehlt ab 1)
  $lw = Tool 'list_windows'
  Check 'list_windows: ein Fenster, Hauptfenster = 1, Reiter terminals (#574)' (-not $lw.err -and @($lw.data.windows).Count -eq 1 -and $lw.data.windows[0].window_id -eq 1 -and $lw.data.windows[0].main -eq $true -and $lw.data.windows[0].tab -eq 'terminals' -and $lw.data.windows[0].yours -eq $false) $lw.text
  Check 'list_windows: nennt weder Titel noch Projekt (#574)' (@($lw.data.windows[0].PSObject.Properties.Name | Where-Object { $_ -notin @('window_id', 'main', 'tab', 'foreground', 'yours') }).Count -eq 0) $lw.text
  $g574 = Tool 'get_session' @{ session = $sid }
  Check 'get_session: window 0 und window_id 1 (#574)' ($g574.data.window -eq 0 -and $g574.data.window_id -eq 1) $g574.text
  $wi = Tool 'whoami'
  Check 'whoami ausserhalb: window_id null (#574)' ($wi.data.PSObject.Properties.Name -contains 'window_id' -and $null -eq $wi.data.window_id) $wi.text
  Check 'get_usage' (-not (Tool 'get_usage').err)
  Check 'search_history' (-not (Tool 'search_history' @{ query = 'smoke-test-gibt-es-nicht-xyz' }).err)
  Check 'send_text verboten' ((Code (Tool 'send_text' @{ session = $sid; text = 'x' })) -eq 'forbidden')
  Check 'run_command verboten' ((Code (Tool 'run_command' @{ session = $sid; command = 'dir' })) -eq 'forbidden')
  Check 'create_session verboten' ((Code (Tool 'create_session' @{})) -eq 'forbidden')

  Write-Host "== Stufe: Steuern" -ForegroundColor Cyan
  Set-Level 'Control'
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Check 'tools/list vollstaendig' ((Rpc 'tools/list').result.tools.Count -ge 14)
  # #460 Teil 4: initial_prompt ist ein Zweitname von prompt; beide zusammen -> bad_args
  $ip = Tool 'create_session' @{ claude = $true; prompt = 'a'; initial_prompt = 'b' }
  Check 'create_session: prompt und initial_prompt zugleich -> bad_args/prompt_and_initial_prompt (#460)' ((Code $ip) -eq 'bad_args' -and $ip.data.error.reason -eq 'prompt_and_initial_prompt') $ip.text
  $tl = (Rpc 'tools/list').result.tools
  Check 'tools/list: overview, list_templates, cancel_queued; create_session kennt initial_prompt, queue_prompt if_input_empty (#460)' ((@($tl | ForEach-Object name) -contains 'overview') -and (@($tl | ForEach-Object name) -contains 'list_templates') -and (@($tl | ForEach-Object name) -contains 'cancel_queued') -and ($tl | Where-Object name -eq 'create_session').inputSchema.properties.initial_prompt -and ($tl | Where-Object name -eq 'queue_prompt').inputSchema.properties.if_input_empty)
  $shells = @('powershell', 'cmd')
  if (Get-Command bash -ErrorAction SilentlyContinue) { if (Test-Path "$env:ProgramFiles\Git\bin\bash.exe") { $shells += 'gitbash' } }
  foreach ($sh in $shells) {
    $c = Tool 'create_session' @{ shell = $sh; cwd = "$proj"; name = "smoke-$sh" }
    Check "create_session $sh" (-not $c.err) $c.text
    if ($c.err) { continue }
    $id = $c.data.id; Start-Sleep 4
    # Isolation im Terminal des Hubs: `claude` darf nur der Ersatz sein.
    $wc = switch ($sh) { 'cmd' { 'where claude' } 'gitbash' { 'type -ap claude' } default { 'Get-Command claude -All | ForEach-Object { if ($_.CommandType -in ''Application'', ''ExternalScript'') { $_.Source } else { "$($_.CommandType):$($_.Name)" } }' } }
    $r = Tool 'run_command' @{ session = $id; command = $wc; timeout_secs = 25 }
    Check "Isolation: claude im $sh-Terminal des Hubs ist nur der Ersatz (fakebin)" (Only-Fake $r.data.output) $r.data.output
    if ($sh -eq 'powershell' -and $script:lastOk) {
      $r = Tool 'run_command' @{ session = $id; command = '"$env:USERPROFILE|$env:CLAUDE_CONFIG_DIR|" + ((Get-ChildItem Env: | Where-Object { $_.Name -match ''^(CLAUDECODE|CLAUDE_CODE_|ANTHROPIC_)'' -and $_.Value }).Name -join '','')'; timeout_secs = 25 }
      $want = "$($script:iso.Profile)|$($script:iso.Profile)\.claude|"
      Check 'Isolation: Terminal-Umgebung mit Schein-Profil, ohne CLAUDECODE/CLAUDE_CODE_*/ANTHROPIC_*' ($r.data.output.Trim() -eq $want) "'$($r.data.output.Trim())' statt '$want'"
      if ($script:lastOk) { $script:psClaudeFake = $true }
      # Die Registry-Auffrischung darf den Benutzer nicht durch HKLM-Werte ersetzen (dort steht USERNAME=SYSTEM).
      $r = Tool 'run_command' @{ session = $id; command = '"$env:USERNAME|$env:USERDOMAIN"'; timeout_secs = 25 }
      $want = "$env:USERNAME|$env:USERDOMAIN"
      Check 'Terminal: USERNAME = aktueller Benutzer (USERDOMAIN ebenso)' ($r.data.output.Trim() -eq $want) "'$($r.data.output.Trim())' statt '$want'"
    }
    if ($sh -eq 'cmd') {
      $r = Tool 'run_command' @{ session = $id; command = 'echo hallo-cmd'; timeout_secs = 25 }
      Check "run_command $sh (Ausgabe)" ($r.data.finished -and $r.data.output.Trim() -eq 'hallo-cmd') $r.text
    } elseif ($sh -eq 'gitbash') {
      $r = Tool 'run_command' @{ session = $id; command = 'echo hallo-bash'; timeout_secs = 25 }
      Check "run_command $sh (Ausgabe)" ($r.data.finished -and $r.data.output.Trim() -eq 'hallo-bash') $r.text
      $r = Tool 'run_command' @{ session = $id; command = 'false'; timeout_secs = 25 }
      Check "run_command $sh (Exit 1, leere Ausgabe)" ($r.data.exit_code -eq 1 -and $r.data.output -eq '') $r.text
      $r = Tool 'run_command' @{ session = $id; command = 'printf "x\ny\n"'; timeout_secs = 25 }
      Check "run_command $sh (zweiter Befehl sauber)" ($r.data.output -eq "x`ny") $r.text
      Test-WrapWidth $id $sh
      Test-ConhostWrap $id
      Test-FullHistory $id $sh
      Test-Osc52 $id $sh
    } else {
      $r = Tool 'run_command' @{ session = $id; command = 'echo hallo-ps'; timeout_secs = 25 }
      Check "run_command $sh (Ausgabe)" ($r.data.finished -and $r.data.output.Trim() -eq 'hallo-ps') $r.text
      # #460 Teil 3: Lese-Cursor liefert nur Neues, nichts doppelt; wait_for_output findet neue Ausgabe.
      $c0 = (Tool 'read_terminal' @{ session = $id; lines = 1 }).data.next_cursor
      $r = Tool 'run_command' @{ session = $id; command = '"cur-a"; "cur-b"'; timeout_secs = 25 }
      $c1 = Tool 'read_terminal' @{ session = $id; cursor = $c0 }
      $got = @("$($c1.data.text)" -split "`r?`n" | Where-Object { $_ -match '^cur-[ab]$' })
      Check 'read_terminal mit cursor: genau die neuen Zeilen (#460)' ($got.Count -eq 2 -and $got[0] -eq 'cur-a' -and $got[1] -eq 'cur-b') $c1.text
      $c2 = Tool 'read_terminal' @{ session = $id; cursor = $c1.data.next_cursor }
      Check 'read_terminal mit cursor: nichts doppelt (#460)' (-not $c2.err -and "$($c2.data.text)" -notmatch '(?m)^cur-[ab]$') $c2.text
      $c3 = (Tool 'read_terminal' @{ session = $id; lines = 1 }).data.next_cursor
      [void](Tool 'send_text' @{ session = $id; text = "Start-Sleep -Milliseconds 300; 'WO-' + 'READY-460'"; submit = $true })
      $wo = Tool 'wait_for_output' @{ session = $id; pattern = 'WO-READY-\d+'; regex = $true; cursor = $c3; timeout_secs = 20 } 40000
      Check 'wait_for_output: Treffer in neuer Ausgabe, Zeile und Cursor (#460)' (-not $wo.err -and $wo.data.matched -and $wo.data.reason -eq 'match' -and $wo.data.line -eq 'WO-READY-460' -and $wo.data.cursor -match '^pd1\.') $wo.text
      $wn = Tool 'wait_for_output' @{ session = $id; pattern = 'WO-READY-460'; cursor = $wo.data.cursor; quiet_ms = 500; timeout_secs = 10 } 20000
      Check 'wait_for_output ab Cursor: alter Treffer zaehlt nicht noch einmal (#460)' (-not $wn.err -and $wn.data.matched -eq $false) $wn.text
      $gf = Tool 'get_session' @{ session = $id }
      Check 'get_session: Shell laeuft, Startzeiten (#460)' (-not $gf.err -and $gf.data.shell.exited -eq $false -and $gf.data.shell.started_at -match '^\d{4}-' -and $gf.data.started_at -match '^\d{4}-') $gf.text
      $wm = Tool 'wait_for_status' @{ sessions = @($id); status = @('ready'); timeout_secs = 2 }
      Check 'wait_for_status mit sessions: Terminal ohne Claude -> not_claude (#460)' ((Code $wm) -eq 'not_claude') $wm.text
      Check 'wait_for_status: session und sessions zugleich -> bad_args (#460)' ((Code (Tool 'wait_for_status' @{ session = $id; sessions = @($id); status = @('ready') })) -eq 'bad_args')
      $r = Tool 'run_command' @{ session = $id; command = 'cmd /c exit 3'; timeout_secs = 25 }
      Check "run_command $sh (Exit-Code 3)" ($r.data.exit_code -eq 3) $r.text
      # Exit-Code-Genauigkeit: Cmdlet-Fehler nach einem nativen Programm darf nicht dessen alten Wert melden
      $r = Tool 'run_command' @{ session = $id; command = 'Get-Item gibt-es-nicht-xyz'; timeout_secs = 25 }
      Check "run_command $sh (Cmdlet-Fehler = 1, nicht der alte Exit-Code 3)" ($r.data.exit_code -eq 1) "exit=$($r.data.exit_code)"
      $r = Tool 'run_command' @{ session = $id; command = 'cmd /c exit 3'; timeout_secs = 25 }
      Check "run_command $sh (gleicher nativer Exit-Code erneut = 3)" ($r.data.exit_code -eq 3) "exit=$($r.data.exit_code)"
      # langer, umbrochener Befehl: Ausgabe exakt, Qualitaet exact
      $long = 'Write-Output hallo-lang # ' + ('z' * 220)
      $r = Tool 'run_command' @{ session = $id; command = $long; timeout_secs = 25 }
      Check "run_command $sh (langer Befehl: Ausgabe exakt)" ($r.data.output -eq 'hallo-lang' -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
      if ($sh -eq 'powershell') {
        # #460, Detail 16: progressToken -> notifications/progress etwa alle 10 s; notifications/cancelled -> keine Antwort,
        # der Hub verwirft den wartenden Aufruf (im Protokoll als cancelled)
        $script:rpc++; $cid = $script:rpc
        Send-Raw (@{ jsonrpc = '2.0'; id = $cid; method = 'tools/call'; params = @{ name = 'run_command'; arguments = @{ session = $id; command = 'Start-Sleep -Seconds 45'; timeout_secs = 60 }; _meta = @{ progressToken = 'smoke-460' } } } | ConvertTo-Json -Depth 20 -Compress)
        $pr = Read-Line 15000
        Check 'progressToken: notifications/progress nach etwa 10 s (#460)' ($pr.method -eq 'notifications/progress' -and $pr.params.progressToken -eq 'smoke-460' -and $pr.params.progress -eq 1) ($pr | ConvertTo-Json -Compress -Depth 5)
        Send-Raw (@{ jsonrpc = '2.0'; method = 'notifications/cancelled'; params = @{ requestId = $cid; reason = 'smoke' } } | ConvertTo-Json -Depth 5 -Compress)
        $after = Read-Line 5000
        Check 'notifications/cancelled: keine Antwort auf den abgebrochenen Aufruf (#460)' ($null -eq $after) ($after | ConvertTo-Json -Compress -Depth 5)
        $clog = [IO.File]::ReadAllText("$data\mcp-log.jsonl")
        Check 'notifications/cancelled: Hub verwirft den Aufruf (mcp-log: cancelled) (#460)' ($clog -match '"tool":"run_command"[^\n]*"info":"cancelled: ') ''
        [void](Tool 'send_keys' @{ session = $id; keys = @('ctrl+c') }); Start-Sleep -Milliseconds 800
        Check 'nach dem Abbruch: Bruecke antwortet weiter (#460)' ((Rpc 'ping').result -ne $null)
        # Strg+C muss `Start-Sleep -Seconds 45` beenden, sonst tippen die folgenden run_command voraus und lesen falsche
        # Ausgaben. Startet die Testumgebung den Hub aus einem Prozess, der Strg+C ignoriert (vererbt), schaltet der Hub es
        # fuer seine Shells wieder ein (`allow_ctrl_c_in_children`). Wartet hoechstens bis zum Ende des Start-Sleep.
        $r = Tool 'run_command' @{ session = $id; command = '"nach-abbruch-460"'; timeout_secs = 40 } 60000
        Check 'nach dem Abbruch: Strg+C beendet den laufenden Befehl, Shell wieder bereit (#460)' ($r.data.finished -and $r.data.output -eq 'nach-abbruch-460' -and $r.data.duration_ms -lt 10000) "out='$($r.data.output)' q=$($r.data.quality) ms=$($r.data.duration_ms)"
      }
      Test-WrapWidth $id $sh
      Test-FullHistory $id $sh
      Test-Osc52 $id $sh
      # Name/Version des Terminals in der Umgebung der Shell (#183)
      $r = Tool 'run_command' @{ session = $id; command = '"$env:TERM_PROGRAM|$env:TERM_PROGRAM_VERSION"'; timeout_secs = 25 }
      Check "TERM_PROGRAM=Paneldeck und TERM_PROGRAM_VERSION in $sh" ($r.data.output.Trim() -match '^Paneldeck\|\d+\.\d+\.\d+') "'$($r.data.output)'"
      # Farbabfrage OSC 11: Antwort kommt als Eingabe zurueck (nur mit der mitgelieferten ConPTY; die des Systems
      # reicht die Abfrage nicht an das Terminal weiter)
      if ($script:bundledConpty) {
        $q = '[Console]::Write("$([char]27)]11;?$([char]27)\"); $s = ''''; $t0 = [DateTime]::Now; while (([DateTime]::Now - $t0).TotalMilliseconds -lt 2000) { while ([Console]::KeyAvailable) { $s += [Console]::ReadKey($true).KeyChar }; if ($s -match ''rgb:[0-9a-f/]+'') { break }; Start-Sleep -Milliseconds 50 }; ''reply='' + ($s -replace "$([char]27)", ''ESC'' -replace "$([char]7)", ''BEL'')'
        $r = Tool 'run_command' @{ session = $id; command = $q; timeout_secs = 25 }
        # Sitzung per MCP angelegt und nie gezeichnet: Antwort trotzdem mit dem Theme der Sitzung (Dracula, 282a36).
        Check "OSC 11 (Hintergrundfarbe abfragen) meldet das Theme der Sitzung ($sh, mitgelieferte ConPTY, ungezeichnet)" ($r.data.output -match 'reply=ESC\]11;rgb:2828/2a2a/3636') "'$($r.data.output)'"
        $q = '[Console]::Write("$([char]27)[16t"); $s = ''''; $t0 = [DateTime]::Now; while (([DateTime]::Now - $t0).TotalMilliseconds -lt 2000) { while ([Console]::KeyAvailable) { $s += [Console]::ReadKey($true).KeyChar }; if ($s -match ''t$'') { break }; Start-Sleep -Milliseconds 50 }; ''reply='' + ($s -replace "$([char]27)", ''ESC'')'
        $r = Tool 'run_command' @{ session = $id; command = $q; timeout_secs = 25 }
        Check "CSI 16t (Zellgroesse) meldet eine echte Groesse ($sh, ungezeichnet)" ($r.data.output -match 'reply=ESC\[6;[1-9]\d*;[1-9]\d*t') "'$($r.data.output)'"
      } else {
        Skip "OSC 11 (Hintergrundfarbe abfragen) wird beantwortet ($sh)" 'keine mitgelieferte ConPTY (conpty.dll + OpenConsole.exe) neben der .exe'
      }
      $r = Tool 'run_command' @{ session = $id; command = 'Start-Sleep 4'; timeout_secs = 1 }
      Check "run_command $sh (Zeitlimit)" ($r.data.timed_out -eq $true -and -not $r.data.finished) $r.text
      Start-Sleep 5
      Check 'send_text' (-not (Tool 'send_text' @{ session = $id; text = 'echo per-send_text'; submit = $true }).err); Start-Sleep 1
      Check 'send_keys' (-not (Tool 'send_keys' @{ session = $id; keys = @('ctrl+l') }).err)
      Check 'send_keys ungueltige Taste' ((Code (Tool 'send_keys' @{ session = $id; keys = @('ctrl+alt+entf') })) -eq 'bad_args')
      Test-Keys $id
      Check 'rename_session' ((Tool 'rename_session' @{ session = $id; name = 'Agent' }).data.name -eq 'Agent')
      Check 'wait_for_status: keine Claude-Sitzung' ((Code (Tool 'wait_for_status' @{ session = $id; status = @('ready'); timeout_secs = 1 })) -eq 'not_claude')
      Check 'queue_prompt: keine Claude-Sitzung' ((Code (Tool 'queue_prompt' @{ session = $id; prompt = 'x' })) -eq 'not_claude')
    }
    Check "close_session $sh (selbst angelegt)" (-not (Tool 'close_session' @{ session = $id }).err)
  }
  Check 'unbekannte Sitzung' ((Code (Tool 'send_text' @{ session = 99999; text = 'x' })) -eq 'not_found')
  Check 'Fehlertexte sind standardmaessig englisch (keine Umlaute)' ((Tool 'send_text' @{ session = 99999; text = 'x' }).text -notmatch '[äöüÄÖÜß]')
  Check 'fremde Sitzung nicht schliessbar' ((Code (Tool 'close_session' @{ session = $sid })) -eq 'forbidden')

  Write-Host "== Besitz und Kurznamen (#460)" -ForegroundColor Cyan
  # Der Smoke kann im Hinweis nicht klicken: geprueft werden Besitz beim Anlegen, Kurznamen, Timeout (Frage bleibt offen),
  # Zurueckziehen/Zurueckgeben und die Rechte. Zulassen/Ablehnen/Sperre: TESTPLAN Abschnitt 132.
  $tlo = Rpc 'tools/list'
  $ro = @($tlo.result.tools | Where-Object name -eq 'request_ownership')
  $rtSchema = @($tlo.result.tools | Where-Object name -eq 'read_terminal')
  Check 'tools/list: request_ownership und release_ownership (Steuern), session nimmt auch den Kurznamen (#460)' ($ro.Count -eq 1 -and @($tlo.result.tools | Where-Object name -eq 'release_ownership').Count -eq 1 -and @($rtSchema[0].inputSchema.properties.session.type) -contains 'string') ($ro | ConvertTo-Json -Compress -Depth 6)
  $own = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Smoke Own' }
  $OW = $own.data.id
  Check 'create_session: owner = eigene Bruecke (ext-xxxx), handle aus dem Namen (#460)' (-not $own.err -and "$($own.data.owner)" -match '^ext-[0-9a-f]{4}$' -and "$($own.data.handle)" -match '^smoke-own(-\d+)?$') $own.text
  $lsO = (Tool 'list_sessions').data.sessions
  $mine = $lsO | Where-Object { $_.id -eq $OW }
  $usr = $lsO | Where-Object { $_.id -eq $sid }
  Check 'list_sessions: owner/you_own/handle (#460)' ($mine.owner -eq $own.data.owner -and $mine.you_own -eq $true -and $mine.handle -eq $own.data.handle -and $usr.owner -eq 'user' -and $usr.you_own -eq $false -and "$($usr.handle)" -match '^[a-z][a-z0-9-]*$') ($mine | ConvertTo-Json -Compress -Depth 4)
  $wo = Tool 'whoami'
  Check 'whoami von aussen: agent_label = owner, owned enthaelt die Sitzung (#460)' ($wo.data.agent_label -eq $own.data.owner -and @($wo.data.owned) -contains $OW -and @($wo.data.owned) -notcontains $sid) $wo.text
  Start-Sleep 3
  $rh = Tool 'read_terminal' @{ session = $own.data.handle; lines = 5 }
  Check 'Kurzname statt Kennung: read_terminal (#460)' (-not $rh.err -and $rh.data.session -eq $OW) $rh.text
  foreach ($bad in @("$($own.data.handle)".ToUpper(), 'smoke', "$($own.data.handle)-", 'gibts-nicht-460')) {
    Check "Kurzname nur exakt: '$bad' -> not_found (#460)" ((Code (Tool 'read_terminal' @{ session = $bad })) -eq 'not_found')
  }
  $nf = Tool 'send_text' @{ session = 'gibts-nicht-460'; text = 'x' }
  Check 'unbekannter Kurzname: details.reason unknown_handle (#460)' ((Code $nf) -eq 'not_found' -and $nf.text -match 'unknown_handle') $nf.text
  $wh = Tool 'wait_for_status' @{ sessions = @($own.data.handle, $OW); status = @('ready'); timeout_secs = 2 }
  Check 'wait_for_status sessions: Kurzname + Kennung werden aufgeloest -> not_claude (#460)' ((Code $wh) -eq 'not_claude') $wh.text
  $wn = Tool 'wait_for_status' @{ sessions = @($OW, 'gibts-nicht-460'); status = @('ready'); timeout_secs = 2 }
  Check 'wait_for_status sessions: unbekannter Kurzname -> not_found/unknown_handle (#460)' ((Code $wn) -eq 'not_found' -and $wn.text -match 'unknown_handle') $wn.text
  # Fremde Sitzung (vom Nutzer): forbidden mit not_owner; Frage nach Besitz -> timeout, Frage bleibt offen.
  $cf = Tool 'close_session' @{ session = $sid }
  Check 'close_session auf Sitzung des Nutzers: forbidden, details.reason not_owner (#460)' ((Code $cf) -eq 'forbidden' -and $cf.text -match 'not_owner') $cf.text
  $t0 = Get-Date
  $rq = Tool 'request_ownership' @{ session = $sid; reason = 'smoke #460'; timeout_secs = 2 } 30000
  $took = ((Get-Date) - $t0).TotalSeconds
  Check 'request_ownership: ohne Antwort des Nutzers result timeout, question_open (#460)' (-not $rq.err -and $rq.data.result -eq 'timeout' -and $rq.data.question_open -eq $true -and $rq.data.owner -eq 'user' -and $took -ge 1.5 -and $took -lt 20) "$took s: $($rq.text)"
  $rq2 = Tool 'request_ownership' @{ session = $usr.handle; timeout_secs = 1 } 30000
  Check 'request_ownership mit Kurzname: dieselbe offene Frage, wieder timeout (#460)' (-not $rq2.err -and $rq2.data.result -eq 'timeout' -and $rq2.data.session -eq $sid) $rq2.text
  $wd = Tool 'release_ownership' @{ session = $sid }
  Check 'release_ownership ohne Besitz: zieht die offene Frage zurueck (#460)' (-not $wd.err -and $wd.data.withdrawn -eq $true -and $wd.data.released -eq $false) $wd.text
  $wd2 = Tool 'release_ownership' @{ session = $sid }
  Check 'release_ownership ohne Besitz und ohne Frage: forbidden not_owner (#460)' ((Code $wd2) -eq 'forbidden' -and $wd2.text -match 'not_owner') $wd2.text
  $ra = Tool 'request_ownership' @{ session = $OW; timeout_secs = 5 }
  Check 'request_ownership auf eigene Sitzung: sofort granted, already (#460)' (-not $ra.err -and $ra.data.result -eq 'granted' -and $ra.data.already -eq $true) $ra.text
  [void](Tool 'release_ownership' @{ session = $sid })
  # Zurueckgeben: danach gehoert die Sitzung keinem Agenten - auch der Anleger darf sie nicht mehr schliessen.
  $rl = Tool 'release_ownership' @{ session = $OW }
  Check 'release_ownership: released, owner none (#460)' (-not $rl.err -and $rl.data.released -eq $true -and $rl.data.owner -eq 'none') $rl.text
  $cl2 = Tool 'close_session' @{ session = $OW }
  Check 'nach release_ownership: close_session forbidden (not_owner) (#460)' ((Code $cl2) -eq 'forbidden' -and $cl2.text -match 'not_owner') $cl2.text
  # Die Sitzung bleibt (nur der Nutzer kann sie jetzt schliessen); ihr Prozess wird beendet, damit nichts weiterlaeuft.
  [void](Tool 'send_text' @{ session = $OW; text = 'exit'; submit = $true })
  Check 'unbekannte Shell' ((Code (Tool 'create_session' @{ shell = 'gibtsnicht' })) -eq 'bad_args')
  Check 'ungueltiger Ordner' ((Code (Tool 'create_session' @{ cwd = "$work\gibtsnicht" })) -eq 'bad_args')

  Write-Host "== Pfadarten: ~ und Git Bash (#392)" -ForegroundColor Cyan
  $tl = Tool 'create_session' @{ shell = 'powershell'; cwd = '~'; name = 'smoke-tilde' }
  Check 'PowerShell: cwd ~ = Benutzerordner (#392)' (-not $tl.err -and $tl.data.cwd -eq $env:USERPROFILE) $tl.text
  if (-not $tl.err) { [void](Tool 'close_session' @{ session = $tl.data.id }) }
  Check 'PowerShell: Linux-Pfad weiter abgelehnt (#392)' ((Code (Tool 'create_session' @{ shell = 'powershell'; cwd = '/home/x' })) -eq 'bad_args')
  if ($shells -contains 'gitbash') {
    $gw = Tool 'create_session' @{ shell = 'gitbash'; cwd = '/c/Windows'; name = 'smoke-gb-cwd' }
    Check 'Git Bash: cwd /c/Windows = C:\Windows (#392)' (-not $gw.err -and $gw.data.cwd -eq 'C:\Windows') $gw.text
    if (-not $gw.err) { [void](Tool 'close_session' @{ session = $gw.data.id }) }
    $gh = Tool 'create_session' @{ shell = 'gitbash'; cwd = '~'; name = 'smoke-gb-home' }
    Check 'Git Bash: cwd ~ = Benutzerordner (#392)' (-not $gh.err -and $gh.data.cwd -eq $env:USERPROFILE) $gh.text
    if (-not $gh.err) { [void](Tool 'close_session' @{ session = $gh.data.id }) }
    Check 'Git Bash: fehlender Ordner /c/... -> bad_args (#392)' ((Code (Tool 'create_session' @{ shell = 'gitbash'; cwd = '/c/paneldeck-gibt-es-nicht' })) -eq 'bad_args')
  } else {
    Skip 'Git Bash: cwd /c/... und ~' 'kein Git Bash'
  }

  Write-Host "== WSL: Linux-Startordner (#172)" -ForegroundColor Cyan
  # Erkannte WSL-Shells aus der Fehlermeldung zu einer unbekannten Shell; Vorlagen/System-Distributionen auslassen.
  $avail = (Tool 'create_session' @{ shell = 'gibtsnicht' }).text
  $wslSh = [regex]::Matches($avail, 'wsl:[^,\s]+') | ForEach-Object { $_.Value.TrimEnd('.') } | Where-Object { $_ -notmatch '(?i)-template$|^wsl:docker-desktop' } | Select-Object -First 1
  if (-not $wslSh) {
    Skip 'WSL: Linux-Startordner' 'keine WSL-Distribution'
  } else {
    # Einschleusung ueber `wsl.exe --cd` (ein `"` beendet dort den Wert): immer bad_args, ohne zu starten
    $inj = Tool 'create_session' @{ shell = $wslSh; cwd = '/tmp/x" echo INJECTED-$((6*7)); #'; name = 'smoke-wsl-inj' }
    Check "WSL: cwd mit Anfuehrungszeichen abgelehnt ($wslSh)" ((Code $inj) -eq 'bad_args') $inj.text
    Check 'WSL: cwd mit Backslash abgelehnt' ((Code (Tool 'create_session' @{ shell = $wslSh; cwd = '/tmp/a\b' })) -eq 'bad_args')
    # #392: ~/x geht (geprueft wird der mit dem Linux-Home aufgeloeste Ordner); ein fehlender -> bad_args
    $tx = Tool 'create_session' @{ shell = $wslSh; cwd = '~/paneldeck-smoke-gibt-es-nicht'; name = 'smoke-wsl-tilde' } 60000
    Check 'WSL: ~/fehlt -> bad_args (oder WSL antwortete nicht)' ((Code $tx) -eq 'bad_args' -or $tx.data.cwd_checked -eq $false) $tx.text
    if (-not $tx.err) { [void](Tool 'close_session' @{ session = $tx.data.id }) }
    Check 'WSL: ~/x mit Anfuehrungszeichen abgelehnt' ((Code (Tool 'create_session' @{ shell = $wslSh; cwd = '~/x" echo pwned' })) -eq 'bad_args')
    Check 'Linux-cwd fuer Windows-Shell abgelehnt' ((Code (Tool 'create_session' @{ shell = 'powershell'; cwd = '/tmp' })) -eq 'bad_args')
    # Fehlender Ordner: Pruefung in WSL im Hintergrund -> bad_args (antwortet WSL nicht, wird angelegt mit cwd_checked=false)
    $miss = Tool 'create_session' @{ shell = $wslSh; cwd = '/paneldeck-smoke-gibt-es-nicht'; name = 'smoke-wsl-miss' } 60000
    if ($miss.err) { Check 'WSL: fehlender Linux-Ordner = bad_args' ((Code $miss) -eq 'bad_args') $miss.text }
    else { Check 'WSL: fehlender Linux-Ordner (WSL antwortete nicht: cwd_checked=false)' ($miss.data.cwd_checked -eq $false) $miss.text; [void](Tool 'close_session' @{ session = $miss.data.id }) }
    # Vorhandener Ordner: Sitzung startet dort (wsl.exe --cd /tmp)
    $w = Tool 'create_session' @{ shell = $wslSh; cwd = '/tmp/'; name = 'smoke-wsl' } 60000
    Check "WSL: create_session mit Linux-cwd ($wslSh)" (-not $w.err -and $w.data.cwd -eq '/tmp' -and $w.data.shell -eq $wslSh) $w.text
    if (-not $w.err) {
      Check 'WSL: cwd_checked gesetzt' ($null -ne $w.data.cwd_checked) $w.text
      Start-Sleep 6
      $r = Tool 'run_command' @{ session = $w.data.id; command = 'pwd'; timeout_secs = 30 } 45000
      if ($r.data.finished) { Check 'WSL: Sitzung laeuft in /tmp (pwd)' ($r.data.output.Trim() -eq '/tmp') $r.text }
      else { $rt = Tool 'read_terminal' @{ session = $w.data.id; lines = 30 }; Skip 'WSL: pwd' "run_command nicht beendet (Shell-Integration in WSL?): $($rt.data.text)" }
      Check 'WSL: close_session' (-not (Tool 'close_session' @{ session = $w.data.id }).err)
    }
  }

  Write-Host "== WSL: zsh und fish (#57)" -ForegroundColor Cyan
  # Nur in eigenen Test-Distributionen, nie in der des Nutzers: -WslZsh/-WslFish (bzw. PANELDECK_TEST_WSL_ZSH/_FISH) nennen
  # je eine Distribution, deren Login-Shell zsh bzw. fish ist. Ohne Angabe wird der Teil uebersprungen.
  $wslAll = [regex]::Matches($avail, 'wsl:[^,\s]+') | ForEach-Object { $_.Value.TrimEnd('.') }
  foreach ($c in @(@{ sh = 'zsh'; distro = $WslZsh; ver = 'echo "zsh:$ZSH_VERSION"'; left = 'echo "[${ZDOTDIR-unset}][${PANELDECK_ZSH_ZDOTDIR-}]"'; leftWant = '[unset][]' },
                   @{ sh = 'fish'; distro = $WslFish; ver = 'echo "fish:$FISH_VERSION"'; left = 'set -q PANELDECK_FISH_INIT; or echo "[gone]"'; leftWant = '[gone]' })) {
    $sh = $c.sh
    if (-not $c.distro) { Skip "WSL $sh (#57)" "keine Test-Distribution (-Wsl$((Get-Culture).TextInfo.ToTitleCase($sh)) <name> bzw. PANELDECK_TEST_WSL_$($sh.ToUpper()): eigene Distribution mit Login-Shell $sh, nie die eigene)"; continue }
    $id = "wsl:$($c.distro)"
    if ($wslAll -notcontains $id) { Check "WSL ${sh}: Test-Distribution $($c.distro) erkannt" $false "verfuegbar: $($wslAll -join ', ')"; continue }
    # Die Login-Shell wird beim ersten Start abgefragt; fish bekommt die Integration erst, wenn sie bekannt ist (dann neu anlegen).
    $sid = $null; $r = $null
    for ($try = 1; $try -le 4 -and -not $sid; $try++) {
      $w = Tool 'create_session' @{ shell = $id; cwd = '/tmp'; name = "smoke-$sh" } 60000
      if ($w.err) { Check "WSL ${sh}: create_session" $false $w.text; break }
      Start-Sleep 6
      $r = Tool 'run_command' @{ session = $w.data.id; command = $c.ver; timeout_secs = 30 } 45000
      if ($r.data.finished) { $sid = $w.data.id } else { [void](Tool 'close_session' @{ session = $w.data.id }); Start-Sleep 3 }
    }
    if (-not $sid) { Check "WSL ${sh}: Shell-Integration aktiv (run_command)" $false $r.text; continue }
    Check "WSL ${sh}: laeuft wirklich $sh, Ausgabe exakt" ($r.data.output -match "^${sh}:\d" -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
    $r = Tool 'run_command' @{ session = $sid; command = 'false'; timeout_secs = 25 }
    Check "WSL ${sh}: Exit-Code 1, leere Ausgabe" ($r.data.exit_code -eq 1 -and $r.data.output -eq '') $r.text
    $r = Tool 'run_command' @{ session = $sid; command = 'printf "x\ny\n"'; timeout_secs = 25 }
    Check "WSL ${sh}: zweiter Befehl sauber, Exit 0" ($r.data.output -eq "x`ny" -and $r.data.exit_code -eq 0 -and $r.data.quality -eq 'exact') $r.text
    $r = Tool 'run_command' @{ session = $sid; command = 'sleep 2'; timeout_secs = 25 }
    Check "WSL ${sh}: Dauer gemessen (sleep 2)" ($r.data.finished -and $r.data.duration_ms -ge 1500) $r.text
    # Ausgabe ohne Zeilenende: zsh haengt PROMPT_EOL_MARK (%) an, run_command entfernt sie
    $r = Tool 'run_command' @{ session = $sid; command = 'printf x'; timeout_secs = 25 }
    Check "WSL ${sh}: printf x liefert genau x" ($r.data.output -eq 'x' -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
    $r = Tool 'run_command' @{ session = $sid; command = $c.left; timeout_secs = 25 }
    Check "WSL ${sh}: Hilfsvariablen aufgeraeumt (ZDOTDIR wiederhergestellt)" ($r.data.output -eq $c.leftWant) "out='$($r.data.output)'"
    [void](Tool 'run_command' @{ session = $sid; command = 'cd /usr'; timeout_secs = 25 })
    $l = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $sid }
    Check "WSL ${sh}: Ordner folgt (cd /usr)" ($l.cwd -like '*usr') "cwd='$($l.cwd)'"
    $f = if ($sh -eq 'zsh') { "$data\shell-integration\zsh\.zshenv" } else { "$data\shell-integration\paneldeck.fish" }
    Check "WSL ${sh}: Hilfsdatei im Datenordner" (Test-Path -LiteralPath $f) $f
    if ($sh -eq 'zsh') {
      # Eigenes ZDOTDIR (nur in /tmp der Test-Distribution): dieselbe Huelle mit PANELDECK_ZSH_ZDOTDIR laedt die .zshrc von dort
      [void](Tool 'run_command' @{ session = $sid; command = "mkdir -p /tmp/pd-zdot && echo 'PD_OWN_RC=ok' > /tmp/pd-zdot/.zshrc"; timeout_secs = 25 })
      $wz = ("$data\shell-integration\zsh" -replace "'", "")
      [void](Tool 'run_command' @{ session = $sid; command = "exec env PANELDECK_ZSH_ZDOTDIR=/tmp/pd-zdot ZDOTDIR=`"`$(wslpath '$wz')`" zsh -i"; timeout_secs = 30 })
      $r = Tool 'run_command' @{ session = $sid; command = 'echo "[$PD_OWN_RC][$ZDOTDIR]"'; timeout_secs = 25 }
      Check 'WSL zsh: eigenes ZDOTDIR des Nutzers gilt (dessen .zshrc geladen, Marken weiter da)' ($r.data.output -eq '[ok][/tmp/pd-zdot]' -and $r.data.quality -eq 'exact') "out='$($r.data.output)' q=$($r.data.quality)"
    }
    Check "WSL ${sh}: close_session" (-not (Tool 'close_session' @{ session = $sid }).err)
  }

  Write-Host "== Selbst-Identifikation und Kinder-Sitzungen" -ForegroundColor Cyan
  $w0 = Tool 'whoami'
  Check 'whoami von aussen: nicht in einem Hub-Terminal' ($null -eq $w0.data.session -and $w0.data.identified_by -eq 'none')
  $ac = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Eltern-Agent' }; $A = $ac.data.id; Start-Sleep 4
  # Ein Agent in der Sitzung $A: startet die Bruecke als Kindprozess der Shell (Prozessbaum), ohne Umgebungsvariable.
  function InS($s, $tool, $targs) {
    $req = @{ jsonrpc = '2.0'; id = 1; method = 'tools/call'; params = @{ name = $tool; arguments = $targs } } | ConvertTo-Json -Depth 8 -Compress
    $cmd = "`$env:PANELDECK_SESSION=`$null; '" + $req.Replace("'", "''") + "' | & '$dir\paneldeck.exe' mcp | Out-String"
    $r = Tool 'run_command' @{ session = $s; command = $cmd; timeout_secs = 40 }
    $o = $null; try { $o = $r.data.output | ConvertFrom-Json } catch { }
    if (-not $o) { Write-Host "      InS $tool`: keine JSON-Antwort: $($r.text)" -ForegroundColor DarkGray }
    $o.result
  }
  function InA($tool, $targs) { InS $A $tool $targs }
  # Losgeloester Absender: eine kurzlebige Shell (in Sitzung $s per run_command, ohne $s vom Test selbst gestartet)
  # startet per Start-Process eine PowerShell und endet sofort; diese schickt nach 3 s eine rohe Anfrage ohne Aufrufer
  # (Token aus ipc.json) an den Hub. Rueckgabe: die rohe Antwort ('' ohne Antwort).
  # $flag: statt 3 s zu warten, bis diese Datei existiert (hoechstens 90 s); dann liefert die Funktion sofort den Pfad
  # der Ausgabedatei (Aufrufer liest sie spaeter, z. B. nachdem die Sitzung geschlossen wurde).
  function Detached($s, [string]$tool, [string]$argsJson, [string]$flag = '') {
    $n = [guid]::NewGuid().ToString('N').Substring(0, 6)
    $out = "$work\det-$n.txt"; $ps = "$work\det-$n.ps1"
    $wait = if ($flag) { "`$t0 = Get-Date; while (-not (Test-Path '$flag') -and ((Get-Date) - `$t0).TotalSeconds -lt 90) { Start-Sleep -Milliseconds 200 }" } else { 'Start-Sleep -Seconds 3' }
    [IO.File]::WriteAllText($ps, @"
$wait
`$j = Get-Content -Raw '$data\ipc.json' | ConvertFrom-Json
`$c = New-Object Net.Sockets.TcpClient('127.0.0.1', [int]`$j.port)
`$s = `$c.GetStream()
`$b = [Text.Encoding]::UTF8.GetBytes('{"token":"' + `$j.token + '","cmd":"mcp","tool":"$tool","args":$argsJson}')
`$s.Write(`$b, 0, `$b.Length); `$c.Client.Shutdown(1)
[IO.File]::WriteAllText('$out', (New-Object IO.StreamReader(`$s)).ReadToEnd())
"@, (New-Object Text.UTF8Encoding $false))
    $inner = "Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile','-ExecutionPolicy','Bypass','-File','$ps'"
    if ($s) { [void](Tool 'run_command' @{ session = $s; command = "powershell -NoProfile -Command ""$inner"""; timeout_secs = 30 }) }
    else { $p = Start-Process powershell -PassThru -WindowStyle Hidden -ArgumentList '-NoProfile', '-Command', $inner; [void]$p.WaitForExit(15000) }
    if ($flag) { return $out }
    $deadline = (Get-Date).AddSeconds(25)
    while (-not (Test-Path $out) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 300 }
    if (Test-Path $out) { [IO.File]::ReadAllText($out) } else { '' }
  }
  $me = InA 'whoami' @{}
  Check 'whoami in Hub-Sitzung (Prozessbaum, ohne Umgebungsvariable)' ($me.structuredContent.session -eq $A -and $me.structuredContent.identified_by -eq 'process') ($me | ConvertTo-Json -Compress -Depth 5)
  $kid = InA 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Kind' }; $K = $kid.structuredContent.id
  Check 'Kind-Sitzung unter dem Ordner des Eltern-Agenten angelegt' ($K -gt 0 -and $kid.structuredContent.group -like '*Eltern-Agent*' -and $kid.structuredContent.parent -eq $A) ($kid | ConvertTo-Json -Compress -Depth 5)
  Start-Sleep 4
  $kl = ((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $K })
  Check 'list_sessions: parent und group des Kindes' ($kl.parent -eq $A -and $kl.group -like '*Eltern-Agent*')
  # #455/#447: neu angelegt = nicht wiederhergestellt; input_draft gibt es nur bei Claude (sonst null).
  Check 'list_sessions: neue Sitzung restored = false, restored_at/restored_as/input_draft = null (#455, #447)' ($kl.restored -eq $false -and $null -eq $kl.restored_at -and $null -eq $kl.restored_as -and $null -eq $kl.input_draft -and ($kl.PSObject.Properties.Name -contains 'input_draft')) ($kl | ConvertTo-Json -Compress)
  Check 'whoami listet die Kinder' ((InA 'whoami' @{}).structuredContent.children -contains $K)
  Check 'fremder Agent darf das Kind nicht schliessen' ((Code (Tool 'close_session' @{ session = $K })) -eq 'forbidden')
  $rc = InA 'run_command' @{ session = $K; command = 'echo kind-ok'; timeout_secs = 25 }
  Check 'Eltern-Agent steuert sein Kind (run_command)' ($rc.structuredContent.output.Trim() -eq 'kind-ok') ($rc | ConvertTo-Json -Compress -Depth 5)
  $self = InA 'send_text' @{ session = $A; text = 'x' }
  Check 'Eltern-Agent darf nicht in die eigene Sitzung schreiben' ($self.isError -eq $true -and $self.content[0].text -like 'forbidden*')
  $ownSelf = InA 'request_ownership' @{ session = $A; timeout_secs = 1 }
  Check 'request_ownership auf die eigene Sitzung: forbidden (#460)' ($ownSelf.isError -eq $true -and $ownSelf.content[0].text -like 'forbidden*') ($ownSelf | ConvertTo-Json -Compress -Depth 5)
  $kOwn = InA 'request_ownership' @{ session = $K; timeout_secs = 1 }
  Check 'Agent in Sitzung: angelegtes Kind gehoert ihm (granted, already) (#460)' ($kOwn.isError -ne $true -and $kOwn.structuredContent.result -eq 'granted' -and $kOwn.structuredContent.already -eq $true) ($kOwn | ConvertTo-Json -Compress -Depth 5)
  $kl2 = ((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $K })
  Check 'list_sessions: Kind gehoert der Eltern-Sitzung (owner session:<id>), nicht der Bruecke (#460)' ($kl2.owner -eq "session:$A" -and $kl2.you_own -eq $false) ($kl2 | ConvertTo-Json -Compress -Depth 3)
  # Agenten-Kette, gelockert (#152, Entscheidung des Nutzers): Der Eltern-Agent wurde vom Nutzer gestartet (keine Kette),
  # also ist sein Kind nicht markiert und darf in ihn zurueckschreiben.
  $kw = InS $K 'whoami' @{}
  Check 'Kette gelockert: Kind eines vom Nutzer gestarteten Agenten ist frei (agent_chain leer)' ($kw.structuredContent.session -eq $K -and @($kw.structuredContent.agent_chain).Count -eq 0) ($kw | ConvertTo-Json -Compress -Depth 5)
  $kb = InS $K 'rename_session' @{ session = $A; name = 'Eltern-Agent' }
  Check 'Kette gelockert: Agent im Kind darf in den Eltern-Agenten zurueckschreiben (rename_session)' ($kb.isError -ne $true) ($kb | ConvertTo-Json -Compress -Depth 5)
  # Job Objects (#168): ein losgeloester Enkel (eine kurzlebige Shell im Kind startet per Start-Process eine PowerShell und
  # endet sofort; deren Elternteil gibt es dann nicht mehr) wird ueber den Job des Kindes zugeordnet - frueher "verwaist".
  $det = Detached $K 'whoami' '{}'
  Check 'Job: losgeloester Enkel (Start-Process nach Ende seiner Shell) -> der Sitzung des Kindes zugeordnet' ($det -match ('"session":' + $K + '[,}]') -and $det -match '"identified_by":"process"') $det
  # Gegenprobe: derselbe losgeloeste Start vom Test selbst (ausserhalb jeder Sitzung) -> keiner Sitzung zugeordnet.
  $out = Detached $null 'whoami' '{}'
  Check 'Job: losgeloester Prozess ausserhalb jeder Sitzung -> keiner Sitzung zugeordnet' ($out -match '"session":null' -and $out -match '"identified_by":"none"') $out
  # Hintergrundprozess (#168): das Kind startet eine versteckte PowerShell mit eigener Konsole (ueberlebt das Schliessen);
  # close_session per MCP fragt nie, laesst sie weiterlaufen und meldet sie in remaining_processes.
  $bgMark = "$work\bg-$([guid]::NewGuid().ToString('N').Substring(0, 6)).txt"
  $bgCmd = "Start-Process powershell -WindowStyle Hidden -ArgumentList '-NoProfile','-Command','`$PID | Out-File -Encoding ascii ''$bgMark''; Start-Sleep 120'"
  [void](Tool 'run_command' @{ session = $K; command = $bgCmd; timeout_secs = 30 })
  $t0 = Get-Date; while (-not (Test-Path $bgMark) -and ((Get-Date) - $t0).TotalSeconds -lt 15) { Start-Sleep -Milliseconds 200 }
  # Out-File kann die Datei kurz noch offen halten: Lesen wiederholen.
  $bgPid = 0
  for ($i = 0; $i -lt 25 -and $bgPid -eq 0 -and (Test-Path $bgMark); $i++) { try { $bgPid = [int]([IO.File]::ReadAllText($bgMark).Trim()) } catch { Start-Sleep -Milliseconds 200 } }
  $cl = InA 'close_session' @{ session = $K }
  $rem = @($cl.structuredContent.remaining_processes)
  Check 'close_session (MCP) fragt nicht und meldet den Hintergrundprozess in remaining_processes' ($cl.isError -ne $true -and $bgPid -gt 0 -and @($rem | Where-Object { $_.pid -eq $bgPid -and $_.name -match '^powershell' }).Count -eq 1) ($cl | ConvertTo-Json -Compress -Depth 6)
  Check 'close_session (MCP): Hintergrundprozess laeuft weiter (Weiterlaufen lassen)' ($bgPid -gt 0 -and $null -ne (Get-Process -Id $bgPid -ErrorAction SilentlyContinue))
  if ($bgPid -gt 0) { Stop-Process -Id $bgPid -Force -ErrorAction SilentlyContinue }
  Check 'Eltern-Agent schliesst sein Kind' ($cl.isError -ne $true)
  [void](Tool 'close_session' @{ session = $A })

  Write-Host "== Claude-Sitzung (simulierte Hooks)" -ForegroundColor Cyan
  $tok = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'smoke-token' }; $psid = $tok.data.id; Start-Sleep 4
  $o = (Tool 'run_command' @{ session = $psid; command = '"$env:PANELDECK_PORT|$env:PANELDECK_TOKEN"'; timeout_secs = 25 }).data.output.Trim()
  $port, $hookTok = $o.Split('|')
  Check 'Hook-Zugang aus der Sitzung gelesen' ($port -match '^\d+$' -and $hookTok.Length -gt 20)
  # Fail closed: ohne bestaetigten Ersatz im PowerShell-Terminal des Hubs wird keine Claude-Sitzung angelegt.
  if (-not $script:psClaudeFake) { throw 'SICHERHEIT: claude im PowerShell-Terminal des Hubs nicht als Ersatz bestaetigt - keine Claude-Sitzung' }
  # Shell fest auf PowerShell (nie WSL: dort gaelte der Ersatz-PATH nicht).
  $cs = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; name = 'smoke-claude' }
  Check 'create_session claude (PowerShell, nicht WSL)' (-not $cs.err -and $cs.data.shell -notlike 'wsl*') $cs.text
  if ($script:lastOk) {
    $cid = $cs.data.id
    $ct = Wait-FakeFile $calls 'claude\.cmd'
    Check 'Claude-Start erreicht den Ersatz (fakebin\calls.txt: Hooks per --settings aus dem Test-Datenordner)' ($ct -match 'claude\.cmd' -and $ct -match ('--settings "?[^ ]*' + [regex]::Escape($tag) + '/hub/paneldeck-data/claude-hooks\.json')) "calls.txt='$ct'"
    # #302: der erste Start einer neuen Sitzung beginnt immer neu: nur claude mit den Hook-Einstellungen (und Optionen),
    # ohne --session-id/--resume/--continue.
    Check 'Erster Start einer neuen Claude-Sitzung: kein --session-id/--resume/--continue (#302)' ($ct -notmatch '--session-id' -and $ct -notmatch '--resume' -and $ct -notmatch '--continue') "calls.txt='$ct'"
    Check 'Schein-Profil: keine globalen Hooks in ~/.claude/settings.json angelegt' (-not (Test-Path "$($script:iso.Profile)\.claude\settings.json"))
    # Schluessel des Starts (#260): der Ersatz schreibt PANELDECK_SESSION_KEY in calls.txt; ohne ihn verwirft der Hub Hooks.
    $hookKey = ''
    foreach ($ln in ($ct -split "`r?`n")) { if ($ln -match 'claude\.cmd' -and $ln -match 'key=([0-9a-f]{16,})') { $hookKey = $Matches[1] } }
    Check 'Schluessel des Starts im Ersatz-claude (PANELDECK_SESSION_KEY)' ($hookKey.Length -ge 16) "calls.txt='$ct'"
    # Konversation des Starts (#302): ohne --session-id ordnet der erste SessionStart des gestarteten Claude sie zu;
    # danach zaehlen Meldungen anderer Konversationen (claude -p) nicht (#260).
    $script:hookSid = [guid]::NewGuid().ToString()
    # $key = $null: Meldung ganz ohne Schluessel (globale Hooks einer aelteren paneldeck.exe).
    function Hook($evt, $extra = @{}, $key = $hookKey, $sid = $script:hookSid) {
      $msg = @{ token = $hookTok; session = [uint64]$cid; payload = (@{ hook_event_name = $evt; session_id = $sid } + $extra) }
      if ($null -ne $key) { $msg.key = $key }
      $body = $msg | ConvertTo-Json -Compress -Depth 5
      $cl = New-Object Net.Sockets.TcpClient('127.0.0.1', [int]$port); $st = $cl.GetStream(); $by = [Text.Encoding]::UTF8.GetBytes($body)
      $st.Write($by, 0, $by.Length); $cl.Client.Shutdown('Send'); Start-Sleep -Milliseconds 300; $cl.Close()
    }
    $w = Tool 'wait_for_status' @{ session = $cid; status = @('ready'); timeout_secs = 2 }
    Check 'wait_for_status ohne Hooks: Zeitlimit' ($w.data.timed_out -eq $true)
    Hook 'SessionStart'
    Check 'wait_for_status nach SessionStart' ((Tool 'wait_for_status' @{ session = $cid; status = @('ready'); timeout_secs = 5 }).data.matched -eq $true)
    $q = Tool 'queue_prompt' @{ session = $cid; prompt = 'hallo' }
    Check 'queue_prompt sendet sofort' ($q.data.sent_immediately -eq $true)
    # #447: ohne Eingabe des Nutzers nie ein Entwurf (Agenten-Eingaben zaehlen nicht); list_sessions meldet input_draft.
    $qd = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $cid }
    Check 'queue_prompt/list_sessions (#447): input_draft = false ohne Eingabe des Nutzers' ($q.data.input_draft -eq $false -and $qd.input_draft -eq $false) "$($q.text) | input_draft=$($qd.input_draft)"
    Check 'queue_prompt kommt beim Ersatz-claude an (fakebin\input.txt: hallo)' ((Wait-FakeFile $inputs 'hallo' 10000) -match 'hallo') "input.txt='$(Wait-FakeFile $inputs 'hallo' 1)'"
    Send-Raw (@{ jsonrpc = '2.0'; id = 900; method = 'tools/call'; params = @{ name = 'wait_for_status'; arguments = @{ session = $cid; status = @('ready'); timeout_secs = 20 } } } | ConvertTo-Json -Depth 8 -Compress)
    Start-Sleep 2; Hook 'Stop'
    $wr = (Read-Line 15000).result.structuredContent
    Check 'asynchrones wait_for_status endet mit Stop-Hook' ($wr.matched -eq $true -and $wr.waited_ms -ge 1500)
    # #457: Meldung der Statuszeile (--statusline) an den Hub: gleicher Zugang wie die Hooks, aber eigener Nachrichtentyp.
    # Seit dem Review: nur mit dem Schluessel des laufenden Starts ($hookKey) einer Claude-Sitzung (wie die Hooks, #260).
    function Status-Msg($wire, $sess = [uint64]$cid, $tk = $hookTok, $key = $hookKey) {
      $msg = @{ token = $tk; session = $sess; statusline = $wire }
      if ($null -ne $key) { $msg.key = $key }
      $body = $msg | ConvertTo-Json -Compress -Depth 6
      $cl = New-Object Net.Sockets.TcpClient('127.0.0.1', [int]$port); $st = $cl.GetStream(); $by = [Text.Encoding]::UTF8.GetBytes($body)
      $st.Write($by, 0, $by.Length); $cl.Client.Shutdown('Send'); Start-Sleep -Milliseconds 700; $cl.Close()
    }
    $u0 = (Tool 'get_usage').data
    Check 'get_usage (#457): ohne Statuszeilen-Meldung weder claude_limits noch statusline' ($null -eq $u0.claude_limits -and $null -eq (Tool 'get_usage' @{ session = $cid }).data.statusline) ($u0 | ConvertTo-Json -Compress)
    $now = [int64]([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())
    $wireOk = @{ model = 'Smoke Model'; cwd = "$proj"; ctx_used = 120000; ctx_size = 1000000; ctx_percent = 12; five_hour = @{ percent = 37.5; resets_at = ($now + 3600) }; seven_day = @{ percent = 12; resets_at = ($now + 86400) } }
    Status-Msg @{ junk = 1 } $cid 'falsches-token'
    Check 'Statuszeile (#457): Meldung mit falschem Token wird ignoriert' ($null -eq (Tool 'get_usage').data.claude_limits)
    # Seit 3.12.1 (#572) zaehlen Meldungen nur, solange "Nutzung in der Seitenleiste" an ist (Eintrag statusLine in der
    # settings.json des Schein-Profils); der Hub liest den Stand hoechstens alle 3 s neu.
    $slFile = "$($script:iso.Profile)\.claude\settings.json"
    Start-Sleep 4; Status-Msg $wireOk
    Check 'Statuszeile: Schalter aus, gueltige Meldung zaehlt nicht (#572)' ($null -eq (Tool 'get_usage').data.claude_limits)
    [IO.File]::WriteAllText($slFile, (@{ statusLine = [ordered]@{ type = 'command'; command = '"' + ("$work\hub\paneldeck.exe" -replace '\\', '/') + '" --statusline' } } | ConvertTo-Json -Depth 4), (New-Object Text.UTF8Encoding $false))
    Start-Sleep 4; Status-Msg $wireOk
    $ul = (Tool 'get_usage').data
    Check 'get_usage (#457): claude_limits.five_hour (used_percent, resets_at, updated_at, stale)' ($ul.claude_limits.five_hour.used_percent -eq 37.5 -and $ul.claude_limits.five_hour.resets_at -eq ($now + 3600) -and $ul.claude_limits.five_hour.updated_at -gt 0 -and $ul.claude_limits.five_hour.stale -eq $false) ($ul | ConvertTo-Json -Compress -Depth 6)
    Check 'get_usage (#457): claude_limits.seven_day' ($ul.claude_limits.seven_day.used_percent -eq 12 -and $ul.claude_limits.seven_day.stale -eq $false)
    Check 'get_usage (#457): bisherige Felder unveraendert' ($null -ne $ul.total_cost_usd -and $null -ne $ul.today_cost_usd -and $null -ne $ul.total_tokens -and $null -ne $ul.daily_budget_usd -and $null -ne $ul.session_budget_usd -and $ul.note)
    $us = (Tool 'get_usage' @{ session = $cid }).data
    Check 'get_usage mit session (#457): statusline mit Modell und Kontext' ($us.statusline.model -eq 'Smoke Model' -and $us.statusline.context_used_tokens -eq 120000 -and $us.statusline.context_window_tokens -eq 1000000 -and $us.statusline.context_used_percent -eq 12 -and $us.statusline.updated_at -gt 0) ($us | ConvertTo-Json -Compress -Depth 6)
    Check 'get_usage mit session (#457): statusline.note kennzeichnet die Angaben als nicht vertrauenswuerdig' ([string]$us.statusline.note -match 'untrusted|vertrauensw') ($us.statusline | ConvertTo-Json -Compress)
    Check 'get_usage (#457): Sitzung ohne Meldung hat kein statusline' ($null -eq (Tool 'get_usage' @{ session = $psid }).data.statusline)
    # Limits gelten kontoweit: ein niedrigerer Prozentwert im selben Fenster senkt die Anzeige nie (Regel „Prozent sinkt nie“),
    # ein Wert eines aelteren Fensters wird ignoriert.
    Status-Msg @{ five_hour = @{ percent = 5; resets_at = ($now + 3600) } }
    Check 'Statuszeile (#457): niedrigerer Prozentwert im selben Fenster sinkt nicht' ((Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 37.5)
    Status-Msg @{ five_hour = @{ percent = 90; resets_at = ($now + 600) } }
    Check 'Statuszeile (#457): Meldung eines aelteren Fensters wird ignoriert' ((Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 37.5 -and (Tool 'get_usage').data.claude_limits.five_hour.resets_at -eq ($now + 3600))
    Status-Msg @{ five_hour = @{ percent = 41; resets_at = ($now + 3600) } }
    Check 'Statuszeile (#457): hoeherer Prozentwert im selben Fenster gilt' ((Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 41)
    Status-Msg @{ model = 'Fremd'; five_hour = @{ percent = 60; resets_at = ($now + 3600) } } 999999
    Check 'Statuszeile (#457): unbekannte Sitzungsnummer aendert nichts (auch nicht die Limits), legt keine Sitzung an' ($null -eq (Tool 'get_usage' @{ session = $psid }).data.statusline -and (Tool 'get_usage' @{ session = $cid }).data.statusline.model -eq 'Smoke Model' -and (Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 41)
    Status-Msg @{ model = 'Falscher Schluessel'; five_hour = @{ percent = 70; resets_at = ($now + 3600) } } $cid $hookTok '0123456789abcdef0123456789abcdef'
    Check 'Statuszeile (#457): Meldung mit fremdem Schluessel aendert nichts' ((Tool 'get_usage' @{ session = $cid }).data.statusline.model -eq 'Smoke Model' -and (Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 41)
    Status-Msg @{ model = 'Ohne Schluessel'; five_hour = @{ percent = 71; resets_at = ($now + 3600) } } $cid $hookTok $null
    Check 'Statuszeile (#457): Meldung ohne Schluessel aendert nichts' ((Tool 'get_usage' @{ session = $cid }).data.statusline.model -eq 'Smoke Model' -and (Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 41)
    Status-Msg @{ model = 'Terminal'; five_hour = @{ percent = 72; resets_at = ($now + 3600) } } ([uint64]$psid)
    Check 'Statuszeile (#457): Meldung fuer ein Terminal ohne Claude aendert nichts' ($null -eq (Tool 'get_usage' @{ session = $psid }).data.statusline -and (Tool 'get_usage').data.claude_limits.five_hour.used_percent -eq 41)
    Status-Msg @{ five_hour = @{ percent = 1; resets_at = ($now + 30 * 86400) }; seven_day = @{ percent = 1; resets_at = ($now + 90 * 86400) } }
    Check 'Statuszeile (#457): Reset-Zeit weit in der Zukunft wird ignoriert' ((Tool 'get_usage').data.claude_limits.five_hour.resets_at -eq ($now + 3600) -and (Tool 'get_usage').data.claude_limits.seven_day.resets_at -eq ($now + 86400))
    Status-Msg @{ model = 'Evil <b>; `rm`!' }
    Check 'Statuszeile (#457): Modellname nur mit einfachen Zeichen' ((Tool 'get_usage' @{ session = $cid }).data.statusline.model -eq 'Evil b rm') ((Tool 'get_usage' @{ session = $cid }).data.statusline | ConvertTo-Json -Compress)
    Remove-Item -LiteralPath $slFile
    Start-Sleep 4; Status-Msg @{ model = 'Nach dem Ausschalten' }
    Check 'Statuszeile: nach dem Ausschalten verschwinden die Angaben und kommen nicht wieder (#572)' ($null -eq (Tool 'get_usage').data.claude_limits -and $null -eq (Tool 'get_usage' @{ session = $cid }).data.statusline) (Tool 'get_usage').text
    # #260: Meldungen ohne bzw. mit fremdem Schluessel oder aus einer anderen Konversation aendern den Status nicht.
    $stOf = { ((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $cid }).status }
    Hook 'Notification' @{ notification_type = 'permission_prompt'; message = 'gefaelscht' } ''; Start-Sleep 0.5
    Check 'Hook ohne Schluessel wird verworfen (#260)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Hook 'Notification' @{ notification_type = 'permission_prompt'; message = 'gefaelscht' } '0123456789abcdef0123456789abcdef'; Start-Sleep 0.5
    Check 'Hook mit fremdem Schluessel wird verworfen (#260)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Hook 'UserPromptSubmit' @{} $hookKey 'nested-claude-p'; Start-Sleep 0.5
    Check 'Hook einer anderen Konversation (claude -p) wird verworfen (#260)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Hook 'Notification' @{ notification_type = 'permission_prompt'; message = 'alt' } $null; Start-Sleep 0.5
    Check 'Hook ganz ohne Schluessel zaehlt nicht mehr, sobald Meldungen mit Schluessel kamen (#260)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    # --- Status ohne passenden Hook: Claude meldet nicht jedes Ende (kein Stop nach Esc, kein Stop fuer Hintergrund-Agenten ...)
    $rowOf = { (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $cid } }
    # Wartet bis $ms auf den Status $want; gibt den letzten Status zurueck.
    function Wait-Status([string]$want, [int]$ms = 12000) {
      $t0 = Get-Date
      do { $s = & $stOf; if ($s -eq $want) { return $s }; Start-Sleep -Milliseconds 400 } while (((Get-Date) - $t0).TotalMilliseconds -lt $ms)
      $s
    }
    $askBash = @{ notification_type = 'permission_prompt'; message = 'Claude needs your permission to use Bash' }
    # Hintergrund-Agent nach dem Ende der Runde: Werkzeug-Meldung -> working, sein Ende (SubagentStop) -> ready.
    Hook 'PostToolUse' @{ tool_name = 'Bash'; agent_id = 'bg1' }; Start-Sleep 0.5
    Check 'Hintergrund-Agent arbeitet nach dem Stop -> working' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'SubagentStop'; Start-Sleep 0.5
    Check 'SubagentStop ausserhalb einer Runde -> ready (vorher blieb working stehen)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    # Automatisches Zusammenfassen mitten in der Runde: SessionStart(compact) heisst nicht "bereit".
    Hook 'UserPromptSubmit'; Hook 'SessionStart' @{ source = 'compact' }; Start-Sleep 0.5
    Check 'SessionStart(compact) mitten in der Runde bleibt working' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'SubagentStop'; Start-Sleep 0.3
    Check 'SubagentStop in einer Runde bleibt working' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'Stop'; Start-Sleep 0.5
    Hook 'Notification' @{ notification_type = 'auth_success'; message = 'Auth ok' }; Start-Sleep 0.5
    Check 'Benachrichtigung auth_success aendert den Status nicht (vorher input)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    # Offene Freigabe-Frage: die Meldung eines anderen, gleichzeitig laufenden Werkzeugs ueberschreibt sie nicht.
    Hook 'UserPromptSubmit'; Hook 'Notification' $askBash; Start-Sleep 0.5
    Check 'Freigabe-Frage -> approval' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    Hook 'PostToolUse' @{ tool_name = 'Read'; agent_id = 'sub1' }; Hook 'PreToolUse' @{ tool_name = 'Bash' }; Start-Sleep 0.5
    Check 'Meldungen anderer Werkzeuge lassen approval stehen (vorher working)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    Hook 'PostToolUse' @{ tool_name = 'Bash' }; Start-Sleep 0.5
    Check 'Das gefragte Werkzeug ist fertig -> working' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'Stop'; Start-Sleep 0.5
    # Unterbrechung mit Esc: kein Stop-Hook. Das Transkript belegt das Ende der Runde -> ready; die Warteschlange wartet.
    # Ein Beleg zaehlt nur, wenn er in der Datei HINTER dem Stand bei der letzten Meldung steht (#282): die alte
    # Unterbrechung am Anfang der Datei nicht.
    $u8n = New-Object Text.UTF8Encoding $false
    $trFile = "$work\smoke-transcript.jsonl"
    $trPrompt = '{"type":"user","message":{"role":"user","content":"los"}}' + "`n"
    $trStop = '{"type":"user","message":{"role":"user","content":[{"type":"text","text":"[Request interrupted by user]"}]}}' + "`n"
    [IO.File]::WriteAllText($trFile, ($trPrompt + $trStop), $u8n)
    Hook 'UserPromptSubmit' @{ transcript_path = $trFile }; Start-Sleep 0.5
    $q2 = Tool 'queue_prompt' @{ session = $cid; prompt = 'nach-der-unterbrechung' }
    Check 'queue_prompt waehrend working: wartet' ($q2.data.sent_immediately -eq $false -and $q2.data.queue_len -eq 1) $q2.text
    # #460 Teil 4: Kennungen der Warteschlange
    $row = & $rowOf; $qe = @($row.queue | Where-Object { $_.queue_id -eq $q2.data.queue_id })
    Check 'queue_prompt: queue_id; list_sessions zeigt den Eintrag (waiting, by_you, ohne Text) (#460)' ($q2.data.queue_id -gt 0 -and $qe.Count -eq 1 -and $qe[0].state -eq 'waiting' -and $qe[0].by_you -eq $true -and -not ($qe[0].PSObject.Properties.Name -contains 'text')) ($row.queue | ConvertTo-Json -Compress)
    $qx = Tool 'queue_prompt' @{ session = $cid; prompt = 'zum-zuruecknehmen' }
    $cx = Tool 'cancel_queued' @{ session = $cid; queue_id = $qx.data.queue_id }
    Check 'cancel_queued: eigener wartender Eintrag -> ok, queue_len wieder 1 (#460)' (-not $cx.err -and $cx.data.ok -and $cx.data.queue_len -eq 1 -and $qx.data.queue_id -ne $q2.data.queue_id) "$($qx.text) | $($cx.text)"
    $cy = Tool 'cancel_queued' @{ session = $cid; queue_id = $qx.data.queue_id }
    Check 'cancel_queued: schon zurueckgenommen -> not_found/unknown_queue_id (#460)' ((Code $cy) -eq 'not_found' -and $cy.data.error.reason -eq 'unknown_queue_id') $cy.text
    $cz = Tool 'cancel_queued' @{ session = $cid; queue_id = $q.data.queue_id }
    Check 'cancel_queued: schon gesendet -> not_found/already_sent (#460)' ($q.data.queue_id -gt 0 -and (Code $cz) -eq 'not_found' -and $cz.data.error.reason -eq 'already_sent') $cz.text
    Start-Sleep 6
    Check 'Ohne Stop bleibt working; eine Unterbrechung von vor der Meldung ist kein Beleg (#282)' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    [IO.File]::AppendAllText($trFile, ($trPrompt + $trStop), $u8n)
    $st = Wait-Status 'ready' 15000
    Check 'Unterbrechung ohne Stop-Hook: Status wird ready (Beleg im Transkript; vorher blieb working stehen)' ($st -eq 'ready') "status=$st"
    Start-Sleep 1
    Check 'Nach der Unterbrechung wartet die Warteschlange (nichts gesendet)' ((& $rowOf).queue_len -eq 1 -and (Wait-FakeFile $inputs 'nach-der-unterbrechung' 1) -notmatch 'nach-der-unterbrechung') "queue_len=$((& $rowOf).queue_len)"
    # Ein Stop ohne abgeschickten Prompt davor (Runde von einem Hintergrund-Ergebnis geweckt) laesst sie auch nicht los (#282).
    Hook 'PreToolUse' @{ tool_name = 'Bash' }; Hook 'Stop'; Start-Sleep 1
    Check 'Stop einer Runde ohne Prompt: Warteschlange wartet weiter (#282)' ((& $rowOf).queue_len -eq 1 -and (& $stOf) -eq 'ready') "queue_len=$((& $rowOf).queue_len) status=$(& $stOf)"
    Hook 'UserPromptSubmit'; Hook 'Stop'
    Check 'Nach dem Stop einer Runde mit Prompt laeuft die Warteschlange weiter' ((Wait-FakeFile $inputs 'nach-der-unterbrechung' 10000) -match 'nach-der-unterbrechung')
    # Runde des gesendeten Prompts (ein zweiter Stop ohne Meldung dazwischen gaelte als doppelt zugestellt).
    Hook 'UserPromptSubmit'; Start-Sleep 0.3; Hook 'Stop'; Start-Sleep 0.5
    Check 'Runde des Warteschlangen-Prompts beendet -> ready' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    # Vom Hub angenommenes "arbeitet" (send_text mit Enter), das keine Meldung bestaetigt (lokaler Befehl): zurueck auf ready.
    [void](Tool 'send_text' @{ session = $cid; text = '/model' }); Start-Sleep 0.5
    Check 'send_text mit Enter -> working (angenommen)' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    $t0 = Get-Date; $st = Wait-Status 'ready' 20000; $took = ((Get-Date) - $t0).TotalSeconds
    Check 'Unbestaetigtes working faellt auf ready zurueck (nach ca. 10 s, vorher nie)' ($st -eq 'ready' -and $took -ge 6) "status=$st nach $([int]$took) s"
    # #282 (HIGH-1): Ein Programm taeuscht den Prompt der Shell vor (OSC 133;A), waehrend Claude laeuft und eine
    # Freigabe-Frage offen ist. Ohne Bestaetigung (im Vordergrund der Shell laeuft noch etwas) aendert das nichts.
    [void](Tool 'send_text' @{ session = $cid; text = 'spoof-shell-prompt' })
    Hook 'UserPromptSubmit'; Hook 'Notification' $askBash; Start-Sleep 0.5
    Check 'Freigabe-Frage offen (vor dem vorgetaeuschten Prompt)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    $t0 = Get-Date; while ((& $rowOf).cwd -notmatch 'spoof-prompt' -and ((Get-Date) - $t0).TotalSeconds -lt 12) { Start-Sleep -Milliseconds 400 }
    Check 'Die vorgetaeuschten Sequenzen kommen im Hub an (Ordnermeldung OSC 9;9)' ((& $rowOf).cwd -match 'spoof-prompt') "cwd=$((& $rowOf).cwd)"
    Start-Sleep 5
    Check 'Vorgetaeuschter Prompt hebt die Freigabe-Frage nicht auf (#282)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    Check 'Vorgetaeuschter Prompt: send_text bleibt verweigert (#282)' ((Code (Tool 'send_text' @{ session = $cid; text = 'ja' })) -eq 'permission_pending')
    Hook 'SessionStart' @{ source = 'startup' } $hookKey 'nested-after-spoof'; Start-Sleep 0.5
    Check 'Vorgetaeuschter Prompt: ein claude -p uebernimmt die Sitzung nicht (#282, #260)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    Hook 'PostToolUse' @{ tool_name = 'Bash' }; Start-Sleep 0.5
    Check 'Vorgetaeuschter Prompt: Meldungen der Konversation zaehlen weiter (#282)' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'Stop'; Start-Sleep 0.5
    # #282 (MEDIUM-3/4): Solange unten im Bild eine Rueckfrage steht, macht weder "Claude wartet auf deine Eingabe"
    # (idle_prompt) noch ein Beleg im Transkript aus approval ein ready. Die Zeile im Ersatz-claude sieht so aus.
    [void](Tool 'send_text' @{ session = $cid; text = 'Do you want to proceed?' }); Start-Sleep 0.5
    Hook 'UserPromptSubmit' @{ transcript_path = $trFile }; Hook 'Notification' $askBash; Start-Sleep 0.5
    Hook 'Notification' @{ notification_type = 'idle_prompt'; message = 'Claude is waiting for your input' }; Start-Sleep 0.5
    Check 'idle_prompt laesst eine sichtbare Rueckfrage stehen (#282)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    [IO.File]::AppendAllText($trFile, ($trPrompt + $trStop), $u8n)
    Start-Sleep 6
    Check 'Beleg im Transkript beendet eine sichtbare Rueckfrage nicht (#282)' ((& $stOf) -eq 'approval') "status=$(& $stOf)"
    Hook 'Stop'; Start-Sleep 0.5
    Check 'Stop beendet die Rueckfrage -> ready' ((& $stOf) -eq 'ready') "status=$(& $stOf)"

    # Claude beendet (SessionEnd) und im selben Terminal neu gestartet: neue Konversation wird wieder zugeordnet (Review
    # zu #260). Die Warteschlange wird angehalten und laeuft fuer den neuen Claude nicht von selbst weiter (#282): ein
    # `claude -p` naehme den Prompt nicht an, und die Shell fuehrte ihn danach als Befehl aus.
    Hook 'UserPromptSubmit'; Start-Sleep 0.3
    $q3 = Tool 'queue_prompt' @{ session = $cid; prompt = 'nach-dem-ende' }
    Check 'queue_prompt vor dem Ende von Claude: wartet' ($q3.data.sent_immediately -eq $false -and $q3.data.queue_len -eq 1) $q3.text
    Hook 'SessionEnd' @{ reason = 'prompt_input_exit' }; Start-Sleep 0.3
    $script:hookSid = [guid]::NewGuid().ToString()
    Hook 'SessionStart' @{ source = 'startup' }; Start-Sleep 0.5
    Check 'Neu gebundener Claude meldet sich bereit' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Hook 'UserPromptSubmit'; Start-Sleep 0.5
    Check 'Neu gestarteter Claude im selben Terminal wird zugeordnet (UserPromptSubmit -> working)' ((& $stOf) -eq 'working') "status=$(& $stOf)"
    Hook 'Stop'; Start-Sleep 1.5
    Check 'Stop des neuen Claude -> ready' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Check 'Nach dem Ende von Claude laeuft die Warteschlange nicht von selbst weiter (#282)' ((& $rowOf).queue_len -eq 1 -and (Wait-FakeFile $inputs 'nach-dem-ende' 1) -notmatch 'nach-dem-ende') "queue_len=$((& $rowOf).queue_len)"
    # Claude endet ohne SessionEnd (abgeschossen): die Shell steht wieder am Prompt und in ihrem Vordergrund laeuft nichts
    # mehr -> Status weg, neuer Claude wird zugeordnet.
    [void](Tool 'send_text' @{ session = $cid; text = 'exit-fake-claude' })
    $st = Wait-Status 'unknown' 12000
    Check 'Claude beendet ohne SessionEnd: Status faellt am (bestaetigten) Prompt der Shell weg' ($st -eq 'unknown') "status=$st"
    Hook 'Stop'; Start-Sleep 0.5
    Check 'Nachzuegler des beendeten Claude zaehlt nicht' ((& $stOf) -eq 'unknown') "status=$(& $stOf)"
    $script:hookSid = [guid]::NewGuid().ToString()
    Hook 'SessionStart' @{ source = 'startup' }; Start-Sleep 0.5
    Check 'Neuer Claude nach einem Ende ohne SessionEnd wird zugeordnet (vorher fuer immer fremd)' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Hook 'UserPromptSubmit'; Start-Sleep 0.4; Hook 'Stop'; Start-Sleep 0.5
    Check 'Der neue Claude meldet seinen Status' ((& $stOf) -eq 'ready') "status=$(& $stOf)"
    Check 'Die Warteschlange bleibt angehalten (nichts in die Shell getippt)' ((& $rowOf).queue_len -eq 1 -and (Wait-FakeFile $inputs 'nach-dem-ende' 1) -notmatch 'nach-dem-ende') "queue_len=$((& $rowOf).queue_len)"

    Hook 'Notification' @{ notification_type = 'permission_prompt'; message = 'darf ich?' }; Start-Sleep 0.5
    Check 'Freigabe-Frage: send_text verweigert' ((Code (Tool 'send_text' @{ session = $cid; text = 'ja' })) -eq 'permission_pending')
    [void](Tool 'close_session' @{ session = $cid })
  }
  [void](Tool 'close_session' @{ session = $psid })

  Write-Host "== Claude-Startoptionen (#161)" -ForegroundColor Cyan
  Check 'create_session: model ohne claude -> bad_args' ((Code (Tool 'create_session' @{ model = 'opus' })) -eq 'bad_args')
  Check 'create_session: effort ohne claude -> bad_args' ((Code (Tool 'create_session' @{ shell = 'cmd'; effort = 'high' })) -eq 'bad_args')
  $bp = Tool 'create_session' @{ claude = $true; cwd = "$proj"; permission_mode = 'bypassPermissions' }
  Check 'create_session: bypassPermissions -> bad_args' ((Code $bp) -eq 'bad_args' -and $bp.text -match 'never allowed via MCP') $bp.text
  Check 'create_session: ungueltiges Modell -> bad_args' ((Code (Tool 'create_session' @{ claude = $true; cwd = "$proj"; model = 'opus; calc' })) -eq 'bad_args')
  Check 'create_session: unbekannter effort -> bad_args' ((Code (Tool 'create_session' @{ claude = $true; cwd = "$proj"; effort = 'ultra' })) -eq 'bad_args')
  # Gestartet wird nur der Ersatz (fakebin, bestaetigt im PowerShell-Terminal); geprueft werden die Argumente, die er
  # bekommt (fakebin\calls.txt), nicht die angezeigte Zeile.
  if (-not $script:psClaudeFake) { throw 'SICHERHEIT: claude im PowerShell-Terminal des Hubs nicht als Ersatz bestaetigt - keine Claude-Sitzung' }
  $co = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; name = 'smoke-copts'; model = 'haiku'; effort = 'high'; permission_mode = 'plan'; agent = 'smoke-agent' }
  Check 'create_session mit model/effort/permission_mode/agent' (-not $co.err -and $co.data.model -eq 'haiku' -and $co.data.effort -eq 'high' -and $co.data.permission_mode -eq 'plan' -and $co.data.agent -eq 'smoke-agent') $co.text
  if ($script:lastOk) {
    $coid = $co.data.id
    $cl = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $coid }
    Check 'list_sessions meldet die Startoptionen' ($cl.claude -eq $true -and $cl.model -eq 'haiku' -and $cl.effort -eq 'high' -and $cl.permission_mode -eq 'plan' -and $cl.agent -eq 'smoke-agent') ($cl | ConvertTo-Json -Compress)
    $re = '(?m)args=.*--model haiku --effort high --permission-mode plan --agent smoke-agent\r?$'
    $ct = Wait-FakeFile $calls $re
    Check 'Ersatz-claude bekommt die geprueften Optionen (fakebin\calls.txt)' ($ct -match $re) "calls.txt='$ct'"
    [void](Tool 'close_session' @{ session = $coid })
  }
  # Ohne permission_mode: ausdruecklich "default" (sonst gaelte permissions.defaultMode aus ~/.claude/settings.json).
  $cd = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; name = 'smoke-copts2'; model = 'sonnet' }
  Check 'create_session ohne permission_mode meldet "default"' (-not $cd.err -and $cd.data.permission_mode -eq 'default') $cd.text
  if ($script:lastOk) {
    $re2 = '(?m)args=.*--model sonnet --permission-mode default\r?$'
    $ct2 = Wait-FakeFile $calls $re2
    Check 'Ersatz-claude bekommt --permission-mode default' ($ct2 -match $re2) "calls.txt='$ct2'"
    [void](Tool 'close_session' @{ session = $cd.data.id })
  }
  Check 'kein bypassPermissions in fakebin\calls.txt' ((Wait-FakeFile $calls 'bypassPermissions' 1) -notmatch 'bypassPermissions|dangerously')
  $pl = Tool 'create_session' @{ shell = 'cmd'; cwd = "$proj"; name = 'smoke-plain' }
  $plr = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $pl.data.id }
  Check 'list_sessions: ohne Claude sind die Optionen null' ($plr.PSObject.Properties.Name -contains 'effort' -and $null -eq $plr.model -and $null -eq $plr.effort -and $null -eq $plr.permission_mode -and $null -eq $plr.agent)
  Check 'list_sessions: ohne Claude keine claude_flags/claude_user_options' ($plr.PSObject.Properties.Name -contains 'claude_flags' -and @($plr.claude_flags).Count -eq 0 -and @($plr.claude_user_options).Count -eq 0)
  [void](Tool 'close_session' @{ session = $pl.data.id })

  Write-Host "== Weitere Claude-Optionen (#182)" -ForegroundColor Cyan
  Check 'create_session: claude_flags ohne claude -> bad_args' ((Code (Tool 'create_session' @{ shell = 'cmd'; claude_flags = @('chrome') })) -eq 'bad_args')
  foreach ($bad in @('add-dir', '--dangerously-skip-permissions', 'mcp-config', 'allowed-tools', 'resume', 'settings', 'remote-control', 'safe-mode', 'autocompact', 'plugin-dir', '--strict-mcp-config', 'system-prompt')) {
    $r = Tool 'create_session' @{ claude = $true; cwd = "$proj"; claude_flags = @($bad) }
    Check "create_session: claude_flags [$bad] -> bad_args (never allowed)" ((Code $r) -eq 'bad_args' -and $r.text -match 'never allowed via MCP') $r.text
  }
  $r = Tool 'create_session' @{ claude = $true; cwd = "$proj"; claude_flags = @('chrome', 'no-chrome') }
  Check 'create_session: chrome + no-chrome -> bad_args' ((Code $r) -eq 'bad_args' -and $r.text -match 'mutually exclusive') $r.text
  Check 'create_session: claude_flags als String -> bad_args' ((Code (Tool 'create_session' @{ claude = $true; cwd = "$proj"; claude_flags = 'chrome' })) -eq 'bad_args')
  Check 'create_session: unbekannter Schalter -> bad_args' ((Code (Tool 'create_session' @{ claude = $true; cwd = "$proj"; claude_flags = @('chrome; calc') })) -eq 'bad_args')
  foreach ($k in @('add_dir', 'mcp_config', 'append_system_prompt', 'allowed_tools', 'safe_mode', 'plugin_dir', 'plugin_dirs', 'mcp_configs', 'strict_mcp_config', 'system_prompt')) {
    $r = Tool 'create_session' @{ claude = $true; cwd = "$proj"; $k = "$proj" }
    Check "create_session: Parameter $k -> bad_args" ((Code $r) -eq 'bad_args' -and $r.text -match 'not allowed via MCP') $r.text
  }
  Check 'create_session (Chat): claude_flags -> bad_args' ((Code (Tool 'create_session' @{ kind = 'chat'; claude_flags = @('ide') })) -eq 'bad_args')
  $cf = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; name = 'smoke-flags'; claude_flags = @('verbose', '--chrome', 'ide') }
  Check 'create_session mit claude_flags' (-not $cf.err -and (@($cf.data.claude_flags) -join ',') -eq 'chrome,ide,verbose') $cf.text
  if ($script:lastOk) {
    $cfl = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $cf.data.id }
    Check 'list_sessions meldet claude_flags' ((@($cfl.claude_flags) -join ',') -eq 'chrome,ide,verbose' -and @($cfl.claude_user_options).Count -eq 0) ($cfl | ConvertTo-Json -Compress)
    $re3 = '(?m)args=.*--permission-mode default --chrome --ide --verbose\r?$'
    $ct3 = Wait-FakeFile $calls $re3
    Check 'Ersatz-claude bekommt --chrome --ide --verbose (fakebin\calls.txt)' ($ct3 -match $re3) "calls.txt='$ct3'"
    [void](Tool 'close_session' @{ session = $cf.data.id })
  }
  Check 'keine verbotenen Flags in fakebin\calls.txt' ((Wait-FakeFile $calls 'add-dir|mcp-config|dangerously| --allowed-tools|remote-control' 1) -notmatch 'add-dir|mcp-config|dangerously| --allowed-tools|remote-control')

  # Standards des Nutzers mit Rechte erweiternden Wertoptionen: gelten fuer Sitzungen des Nutzers (hier: --open --claude
  # von aussen), nie fuer Sitzungen eines Agenten. Neustart mit vorbereiteter settings.json.
  Write-Host "== Weitere Claude-Optionen: Standards des Nutzers (#182)" -ForegroundColor Cyan
  $mcpCfg = "$work\smoke-mcp-config.json"
  [IO.File]::WriteAllText($mcpCfg, '{"mcpServers":{}}', (New-Object Text.UTF8Encoding $false))
  # #289: mehrere MCP-Konfigurationen, Plugin-Ordner, --strict-mcp-config und ein eigener (mehrzeiliger) System-Prompt.
  $mcpCfg2 = "$work\smoke-mcp-config2.json"
  [IO.File]::WriteAllText($mcpCfg2, '{"mcpServers":{}}', (New-Object Text.UTF8Encoding $false))
  $plugDir = "$work\smoke-plugin"
  New-Item -ItemType Directory -Force $plugDir | Out-Null
  $script:prestart = {
    $f = "$data\settings.json"; $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    $d = [pscustomobject]@{ flags = @('verbose', 'no-chrome', 'safe-mode'); add_dirs = @("$proj", "$work\smoke-missing-dir"); plugin_dirs = @($plugDir, "$work\smoke-missing-plugin"); allowed_tools = 'Read'; disallowed_tools = 'WebFetch'; mcp_configs = @($mcpCfg, $mcpCfg2); strict_mcp_config = $true; system_prompt = "Smoke prompt`nsecond line"; fallback_model = 'haiku' }
    $j | Add-Member -Force claude_defaults $d
    $j | Add-Member -Force default_shell 'powershell'
    [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
    # Terminal-Vorlagen (#244): mit Isolationsprofil 1 (Schein-PATH); riskante Optionen, die ein Agent nie bekommt.
    $tpl = @(
      [pscustomobject]@{ name = 'smoke-tpl'; terminal = $true; grid = $false; items = @([pscustomobject]@{ name = 'API'; shell_id = 'powershell'; cwd = "$proj"; claude = $true; profile = 1; group = 'tplgrp'; prompt = ''; tags = @('smoke'); color = @(1, 2, 3); notes = 'tpl-note'; claude_opts = [pscustomobject]@{ model = 'haiku'; permission_mode = 'bypassPermissions'; flags = @('ide', 'safe-mode'); add_dirs = @("$proj"); plugin_dirs = @($plugDir); allowed_tools = 'Read'; mcp_config = $mcpCfg; system_prompt = 'Template prompt' } }) },
      [pscustomobject]@{ name = 'smoke-plain'; terminal = $true; items = @([pscustomobject]@{ name = ''; shell_id = 'cmd'; cwd = "$proj"; claude = $false; profile = 1; group = 'tplplain' }) },
      [pscustomobject]@{ name = 'smoke-admin'; terminal = $true; items = @([pscustomobject]@{ name = 'adm'; shell_id = 'cmd'; cwd = "$proj"; claude = $false; profile = 77 }) },
      [pscustomobject]@{ name = 'smoke-group'; items = @([pscustomobject]@{ name = 'a'; shell_id = 'cmd'; profile = 1 }, [pscustomobject]@{ name = 'b'; shell_id = 'cmd'; profile = 1 }) },
      # Profile mit eigenem Programm bzw. gefaehrlichem Startbefehl (Review #244): fuer Agenten nie.
      [pscustomobject]@{ name = 'smoke-custom'; terminal = $true; items = @([pscustomobject]@{ name = 'cust'; shell_id = 'cmd'; cwd = "$proj"; claude = $false; profile = 78 }) },
      [pscustomobject]@{ name = 'smoke-danger'; terminal = $true; items = @([pscustomobject]@{ name = 'dng'; shell_id = 'cmd'; cwd = "$proj"; claude = $false; profile = 79 }) }
    )
    [IO.File]::WriteAllText("$data\templates.json", (ConvertTo-Json -InputObject $tpl -Depth 10), (New-Object Text.UTF8Encoding $false))
  }
  $script:extraProfiles = @(
    [pscustomobject]@{ id = 77; name = 'Smoke-Admin'; env = $ptyEnv; admin = $true },
    [pscustomobject]@{ id = 78; name = 'Smoke-Custom'; env = $ptyEnv; program = "$env:SystemRoot\System32\cmd.exe"; args = '/k echo smoke-custom' },
    [pscustomobject]@{ id = 79; name = 'Smoke-Danger'; env = $ptyEnv; startup = 'claude --dangerously-skip-permissions' }
  )
  Set-Level 'Control'
  $script:extraProfiles = @()
  # Beim naechsten Neustart die Standards wieder entfernen (spaetere Abschnitte erwarten keine).
  $script:prestart = {
    $f = "$data\settings.json"; $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    $j.PSObject.Properties.Remove('claude_defaults'); $j.PSObject.Properties.Remove('default_shell')
    [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
    Remove-Item -LiteralPath "$data\templates.json" -ErrorAction SilentlyContinue
  }
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  # Nach dem Neustart erneut bestaetigen, dass claude im PowerShell-Terminal nur der Ersatz ist.
  $iso2 = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'smoke-iso2' }
  Start-Sleep 4
  $r = Tool 'run_command' @{ session = $iso2.data.id; command = 'Get-Command claude -All | ForEach-Object { if ($_.CommandType -in ''Application'', ''ExternalScript'') { $_.Source } else { "$($_.CommandType):$($_.Name)" } }'; timeout_secs = 25 }
  Check 'Isolation nach Neustart: claude im PowerShell-Terminal ist nur der Ersatz' (Only-Fake $r.data.output) $r.data.output
  [void](Tool 'close_session' @{ session = $iso2.data.id })
  if (-not $script:lastOk) { throw 'SICHERHEIT: claude nach dem Neustart nicht als Ersatz bestaetigt - keine Claude-Sitzung' }
  $chr = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; claude_flags = @('chrome') }
  Check 'Agent: chrome gegen no-chrome des Nutzers -> bad_args' ((Code $chr) -eq 'bad_args' -and $chr.text -match 'turned Chrome off') $chr.text
  $ag = Tool 'create_session' @{ claude = $true; shell = 'powershell'; cwd = "$proj"; name = 'smoke-risky'; claude_flags = @('ide') }
  $uo = @($ag.data.claude_user_options)
  Check 'Agenten-Sitzung: Schalter des Nutzers + eigene, nur harmlose Wertoptionen' (-not $ag.err -and (@($ag.data.claude_flags) -join ',') -eq 'no-chrome,ide,verbose' -and ($uo -join ',') -eq 'disallowed_tools,fallback_model') $ag.text
  if ($script:lastOk) {
    $re4 = '(?m)args=.*--permission-mode default --no-chrome --ide --verbose --disallowed-tools WebFetch --fallback-model haiku\r?$'
    $ct4 = Wait-FakeFile $calls $re4
    $line4 = @(($ct4 -split "`r?`n") | Where-Object { $_ -match $re4 }) | Select-Object -Last 1
    Check 'Ersatz-claude (Agent): ohne --add-dir/--plugin-dir/--allowed-tools/--mcp-config/--strict-mcp-config/--system-prompt/--safe-mode' ($line4 -and $line4 -notmatch '--add-dir|--plugin-dir|--mcp-config|--strict-mcp-config|--system-prompt| --allowed-tools|--safe-mode') "calls.txt='$ct4'"
    [void](Tool 'close_session' @{ session = $ag.data.id })
  }
  Write-Host "== Terminal-Vorlagen: create_session mit template (#244)" -ForegroundColor Cyan
  $t1 = Tool 'create_session' @{ template = 'smoke-tpl' }
  Check 'create_session mit template: Name, Ordner, Shell und Claude aus der Vorlage' (-not $t1.err -and $t1.data.name -eq 'API' -and $t1.data.group -eq 'tplgrp' -and $t1.data.template -eq 'smoke-tpl' -and $t1.data.claude -and $t1.data.shell -eq 'powershell') $t1.text
  $tuo = @($t1.data.claude_user_options); $tfl = @($t1.data.claude_flags)
  Check 'create_session mit template: Optionen der Vorlage, nie bypassPermissions/--safe-mode/riskante Wertoptionen' (-not $t1.err -and $t1.data.model -eq 'haiku' -and $t1.data.permission_mode -eq 'default' -and $tfl -contains 'ide' -and $tfl -notcontains 'safe-mode' -and -not ($tuo | Where-Object { $_ -in 'add_dir', 'plugin_dir', 'allowed_tools', 'mcp_config', 'strict_mcp_config', 'system_prompt' })) $t1.text
  if ($script:lastOk) {
    $re6 = '(?m)args=.*--model haiku --permission-mode default .*\r?$'
    $ct6 = Wait-FakeFile $calls $re6
    $line6 = @(($ct6 -split "`r?`n") | Where-Object { $_ -match $re6 }) | Select-Object -Last 1
    Check 'Ersatz-claude (Vorlage per Agent): ohne --add-dir/--plugin-dir/--allowed-tools/--mcp-config/--system-prompt/--safe-mode/bypassPermissions' ($line6 -and $line6 -notmatch '--add-dir|--plugin-dir|--mcp-config|--system-prompt| --allowed-tools|--safe-mode|bypass') "calls.txt='$ct6'"
  }
  $t2 = Tool 'create_session' @{ template = 'SMOKE-TPL'; claude = $false }
  Check 'template: zweiter Start zaehlt hoch (API #2), Name ohne Gross-/Kleinschreibung, claude=false gewinnt' (-not $t2.err -and $t2.data.name -eq 'API #2' -and -not $t2.data.claude) $t2.text
  $t3 = Tool 'create_session' @{ template = 'smoke-plain'; name = 'tpl-eigener-name'; group = 'tplg2' }
  Check 'template: Parameter des Aufrufs gehen vor (name, group), Shell aus der Vorlage' (-not $t3.err -and $t3.data.name -eq 'tpl-eigener-name' -and $t3.data.group -eq 'tplg2' -and $t3.data.shell -eq 'cmd' -and -not $t3.data.claude) $t3.text
  $t4 = Tool 'create_session' @{ template = 'smoke-plain' }
  Check 'template ohne Sitzungsnamen: Name der Vorlage' (-not $t4.err -and $t4.data.name -eq 'smoke-plain' -and $t4.data.group -eq 'tplplain') $t4.text
  $u = Tool 'create_session' @{ template = 'gibt-es-nicht' }
  Check 'template: unbekannte Vorlage -> bad_args mit den Terminal-Vorlagen' ((Code $u) -eq 'bad_args' -and $u.text -match 'smoke-tpl' -and $u.text -notmatch 'smoke-group') $u.text
  $g = Tool 'create_session' @{ template = 'smoke-group' }
  Check 'template: Gruppen-Vorlage -> bad_args' ((Code $g) -eq 'bad_args' -and $g.text -match 'group template') $g.text
  $ad = Tool 'create_session' @{ template = 'smoke-admin' }
  Check 'template: Administrator-Profil der Vorlage -> admin_profile' ((Code $ad) -eq 'admin_profile') $ad.text
  $cu = Tool 'create_session' @{ template = 'smoke-custom' }
  Check 'template: Profil mit eigenem Programm (nicht Standardprofil) -> bad_args' ((Code $cu) -eq 'bad_args' -and $cu.text -match 'own program') $cu.text
  $dg = Tool 'create_session' @{ template = 'smoke-danger' }
  Check 'template: Profil mit dangerously im Startbefehl -> bad_args' ((Code $dg) -eq 'bad_args' -and $dg.text -match 'dangerously') $dg.text
  $ign = @($t1.data.template_ignored)
  Check 'template: template_ignored nennt die weggelassenen Optionen' (-not $t1.err -and $ign -contains 'add_dir' -and $ign -contains 'allowed_tools' -and $ign -contains 'mcp_config' -and $ign -contains 'safe-mode' -and $ign -contains 'plugin_dir' -and $ign -contains 'system_prompt') $t1.text
  Check 'template ohne riskante Optionen: template_ignored leer' (-not $t4.err -and ($t4.data.PSObject.Properties.Name -contains 'template_ignored') -and @($t4.data.template_ignored).Count -eq 0) $t4.text
  Check 'template mit kind=chat -> bad_args' ((Code (Tool 'create_session' @{ template = 'smoke-plain'; kind = 'chat' })) -eq 'bad_args')
  # #460 Teil 4: list_templates nennt Vorlagen ohne Prompt-Texte, Startbefehle, System-Prompts oder MCP-Konfiguration
  $lt = Tool 'list_templates'
  $ltT = @($lt.data.templates | Where-Object name -eq 'smoke-tpl') | Select-Object -First 1
  Check 'list_templates: smoke-tpl mit Shell, Modell, Tags; Gruppen-Vorlage mit items; Admin-Profil markiert (#460)' (-not $lt.err -and $ltT.kind -eq 'terminal' -and $ltT.shell -eq 'powershell' -and $ltT.model -eq 'haiku' -and (@($ltT.tags) -contains 'smoke') -and @((@($lt.data.templates | Where-Object name -eq 'smoke-group'))[0].items).Count -eq 2 -and (@($lt.data.profiles | Where-Object { $_.id -eq 77 }))[0].admin -eq $true -and (@($lt.data.shells | Where-Object default))[0].id -eq 'powershell') $lt.text
  Check 'list_templates: nie System-Prompt, Notizen, MCP-Datei, Startbefehle oder Programm-Argumente (#460)' ($lt.text -notmatch 'Template prompt' -and $lt.text -notmatch 'tpl-note' -and $lt.text -notmatch [regex]::Escape((Split-Path $mcpCfg -Leaf)) -and $lt.text -notmatch 'echo smoke-custom' -and $lt.text -notmatch 'dangerously') $lt.text
  foreach ($x in @($t1, $t2, $t3, $t4)) { if ($x.data.id) { [void](Tool 'close_session' @{ session = $x.data.id }) } }
  # Sitzung des Nutzers: Start von aussen (wie aus dem Explorer) per --open --claude -> alle Standards.
  $before = @((Tool 'list_sessions').data.sessions | ForEach-Object id)
  # Der zweite Aufruf reicht nur per IPC an den laufenden Hub weiter und endet sofort (sonst nach 15 s beenden).
  $op = Start-Process "$dir\paneldeck.exe" -ArgumentList '--open', "`"$proj`"", '--claude' -WindowStyle Hidden -PassThru
  if (-not $op.WaitForExit(15000)) { $op.Kill() }
  $us = $null; $t0 = Get-Date
  while (-not $us -and ((Get-Date) - $t0).TotalSeconds -lt 15) { Start-Sleep -Milliseconds 500; $us = (Tool 'list_sessions').data.sessions | Where-Object { $before -notcontains $_.id -and $_.claude } | Select-Object -First 1 }
  Check 'Sitzung des Nutzers (--open --claude): alle Wertoptionen der Standards' ($us -and (@($us.claude_user_options) -join ',') -eq 'add_dir,plugin_dir,allowed_tools,disallowed_tools,mcp_config,strict_mcp_config,system_prompt,fallback_model' -and (@($us.claude_flags) -join ',') -eq 'no-chrome,verbose,safe-mode') ($us | ConvertTo-Json -Compress)
  if ($script:lastOk) {
    $re5 = '(?m)args=.*--no-chrome --verbose --safe-mode --add-dir "?' + [regex]::Escape("$proj") + '"? --plugin-dir "?' + [regex]::Escape($plugDir) + '"? --allowed-tools Read --disallowed-tools WebFetch --mcp-config "?' + [regex]::Escape($mcpCfg) + '"? "?' + [regex]::Escape($mcpCfg2) + '"? --strict-mcp-config --system-prompt "Smoke prompt second line" --fallback-model haiku\r?$'
    $ct5 = Wait-FakeFile $calls $re5
    Check 'Ersatz-claude (Nutzer) bekommt --add-dir/--plugin-dir/--allowed-tools/mehrere --mcp-config/--strict-mcp-config/--system-prompt gequotet (fakebin\calls.txt)' ($ct5 -match $re5) "calls.txt='$ct5'"
    [void](Tool 'close_session' @{ session = $us.id })
  }

  if ($Visible) {
    Write-Host "== Screenshot (Fenster sichtbar)" -ForegroundColor Cyan
    Send-Raw (@{ jsonrpc = '2.0'; id = 950; method = 'tools/call'; params = @{ name = 'screenshot'; arguments = @{} } } | ConvertTo-Json -Depth 5 -Compress)
    $s1 = Read-Line 20000; $img = $s1.result.content | Where-Object type -eq 'image' | Select-Object -First 1
    Check 'screenshot (Fenster)' ($null -ne $img -and $img.mimeType -eq 'image/png' -and $s1.result.structuredContent.width -gt 100)
    $any = (Tool 'list_sessions').data.sessions | Where-Object { $_.status -ne 'exited' } | Select-Object -First 1
    [void](Tool 'focus_session' @{ session = $any.id }); Start-Sleep 1
    Send-Raw (@{ jsonrpc = '2.0'; id = 951; method = 'tools/call'; params = @{ name = 'screenshot'; arguments = @{ session = $any.id } } } | ConvertTo-Json -Depth 5 -Compress)
    $s2 = Read-Line 20000; $img2 = $s2.result.content | Where-Object type -eq 'image' | Select-Object -First 1
    Check 'screenshot (Sitzungs-Ausschnitt kleiner als Fenster)' ($null -ne $img2 -and $s2.result.structuredContent.height -lt $s1.result.structuredContent.height + 1)
  }

  Write-Host "== Aufgaben-Werkzeuge: einfache Todo-Liste (Expertenmodus aus)" -ForegroundColor Cyan
  Set-Level 'Control'
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'einfacher Modus: tools/list hat die Todo-Werkzeuge' ($names -contains 'list_todos' -and $names -contains 'add_todo' -and $names -contains 'set_todo_done')
  Check 'einfacher Modus: tools/list hat keine Ticket-Werkzeuge' ($names -notcontains 'create_ticket' -and $names -notcontains 'get_ticket' -and $names -notcontains 'link_terminal')
  Check 'kein Werkzeug zum Loeschen von Tickets/Karten' (-not ($names | Where-Object { $_ -match 'delete|remove' }))
  $t1 = Tool 'add_todo' @{ title = 'Milch kaufen'; text = '2 Liter'; tags = @('Haushalt', 'haushalt', 'Einkauf'); due = '20.11.2026 18:00' }
  Check 'add_todo legt eine Karte an (Tags automatisch, ohne Doppelte)' (-not $t1.err -and $t1.data.todo.key -eq 'TODO-1' -and $t1.data.todo.tags.Count -eq 2) $t1.text
  Check 'add_todo: Faelligkeit (deutsches Datum mit Uhrzeit) wird gespeichert und ausgewertet' ($t1.data.todo.due -eq '2026-11-20T18:00' -and $null -ne $t1.data.todo.due_state.minutes_left) $t1.text
  Check 'add_todo: unlesbare Faelligkeit -> bad_args' ((Code (Tool 'add_todo' @{ title = 'x'; due = 'irgendwann' })) -eq 'bad_args')
  Check 'add_todo ohne Titel und Text: bad_args' ((Code (Tool 'add_todo' @{})) -eq 'bad_args')
  Check 'add_todo: unbekannter Parameter: bad_args' ((Code (Tool 'add_todo' @{ title = 'x'; bogus = 1 })) -eq 'bad_args')
  Check 'add_todo: zu langer Titel: too_large' ((Code (Tool 'add_todo' @{ title = ('x' * 300) })) -eq 'too_large')
  $lt = Tool 'list_todos'
  Check 'list_todos: eine offene Karte, nicht nur lesbar' ($lt.data.total -eq 1 -and $lt.data.read_only -eq $false -and $lt.data.todos[0].title -eq 'Milch kaufen')
  Check 'list_todos: Filter nach Tag' ((Tool 'list_todos' @{ tags = @('einkauf') }).data.total -eq 1 -and (Tool 'list_todos' @{ tags = @('gibts-nicht') }).data.total -eq 0)
  $sd = Tool 'set_todo_done' @{ id = 'TODO-1' }
  Check 'set_todo_done hakt ab' (-not $sd.err -and $sd.data.todo.done -eq $true -and $sd.data.changed -eq $true)
  Check 'set_todo_done erneut: keine Aenderung' ((Tool 'set_todo_done' @{ id = 1 }).data.changed -eq $false)
  Check 'list_todos: erledigte standardmaessig ausgeblendet' ((Tool 'list_todos').data.total -eq 0 -and (Tool 'list_todos' @{ state = 'all' }).data.total -eq 1)
  Check 'einfacher Modus: create_ticket -> wrong_mode' ((Code (Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x' })) -eq 'wrong_mode')
  Check 'einfacher Modus: get_ticket -> wrong_mode (englische Meldung)' ((Tool 'get_ticket' @{ ticket = 'PAN-1' }).text -match 'Expert mode is off')
  Check 'Todo-Aufruf im Protokoll ohne Langtext' ((Get-Content "$data\mcp-log.jsonl" -Raw) -notmatch '2 Liter')
  # App-Befehle der einfachen Todo-Liste (#527, Testplan 155): bearbeiten, verschieben, Tags; Tags umbenennen braucht Verwalten.
  $cu = Tool 'run_app_command' @{ command = 'todo.card.update'; args = @{ card = 1; title = 'Milch und Brot'; due = $null } }
  $cuUndo = @($cu.data.undo)
  Check 'todo.card.update: Titel geaendert, Tags bleiben, undo mit altem Titel (#527)' (-not $cu.err -and $cu.data.todo.title -eq 'Milch und Brot' -and $cu.data.todo.tags.Count -eq 2 -and $null -eq $cu.data.todo.due -and $cuUndo.Count -eq 1 -and $cuUndo[0].args.title -eq 'Milch kaufen') $cu.text
  if ($cuUndo.Count -eq 1) {
    $cuU = Tool 'run_app_command' @{ command = $cuUndo[0].command; args = $cuUndo[0].args }
    Check 'todo.card.update: undo stellt Titel und Faelligkeit wieder her (#527)' (-not $cuU.err -and $cuU.data.todo.title -eq 'Milch kaufen' -and $cuU.data.todo.due -eq '2026-11-20T18:00') $cuU.text
  }
  # Keine weiteren Karten anlegen (spaetere Pruefungen zaehlen genau eine): einzige Karte ans Ende = keine Aenderung.
  $cmv = Tool 'run_app_command' @{ command = 'todo.card.move'; args = @{ card = 1 } }
  Check 'todo.card.move: einzige Karte, keine Aenderung, undo null (#527)' (-not $cmv.err -and $cmv.data.changed -eq $false -and $null -eq $cmv.data.undo) $cmv.text
  Check 'todo.card.move: before = die Karte selbst -> bad_args (#527)' ((Code (Tool 'run_app_command' @{ command = 'todo.card.move'; args = @{ card = 1; before = 1 } })) -eq 'bad_args')
  Check 'todo.card.update: unbekannte Karte -> not_found (#527)' ((Code (Tool 'run_app_command' @{ command = 'todo.card.update'; args = @{ card = 99999; title = 'x' } })) -eq 'not_found')
  $tl = Tool 'run_app_command' @{ command = 'todo.tag.list' }
  Check 'todo.tag.list: Tags mit Zahl der Karten (#527)' (-not $tl.err -and @($tl.data.tags | Where-Object { $_.name -eq 'Haushalt' -and $_.cards -eq 1 }).Count -eq 1) $tl.text
  $tu = Tool 'run_app_command' @{ command = 'todo.tag.update'; args = @{ tag = [int]@($tl.data.tags)[0].id; name = 'umbenannt' } }
  Check 'todo.tag.update mit Steuern -> forbidden/manage_level (#527)' ((Code $tu) -eq 'forbidden' -and $tu.data.error.reason -eq 'manage_level') $tu.text
  $tdl = Tool 'run_app_command' @{ command = 'todo.tag.delete'; args = @{ tag = 1 } }
  Check 'todo.tag.delete -> never_for_agents (#527)' ((Code $tdl) -eq 'forbidden' -and $tdl.data.error.reason -eq 'never_for_agents') $tdl.text

  Write-Host "== Aufgaben-Werkzeuge: Stufe Nur lesen" -ForegroundColor Cyan
  Set-Level 'Read'
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Nur lesen: list_todos ja, add_todo nein' ($names -contains 'list_todos' -and $names -notcontains 'add_todo' -and $names -notcontains 'set_todo_done')
  Check 'Nur lesen: add_todo verboten' ((Code (Tool 'add_todo' @{ title = 'x' })) -eq 'forbidden')
  Check 'Nur lesen: list_todos liest die Karte' ((Tool 'list_todos' @{ state = 'all' }).data.total -eq 1)
  # #479: Agenten koennen keinen Systemprompt eines Chats setzen oder aendern (kein Werkzeug, kein Parameter).
  Set-Level 'Control'
  $sp = @((Rpc 'tools/list').result.tools | Where-Object { ($_.name -match 'system_?prompt') -or ($_.inputSchema.properties.PSObject.Properties.Name -contains 'system_prompt') -or ($_.inputSchema.properties.PSObject.Properties.Name -contains 'user_prompt') })
  Check '#479: kein MCP-Werkzeug setzt einen Chat-Systemprompt (weder Name noch Parameter system_prompt)' ($sp.Count -eq 0) (($sp | ForEach-Object name) -join ',')
  # #525: kein MCP-Werkzeug aendert das Kontextmenue (Sicherheitsfunktion, nur die Einstellungsseite schreibt es): kein
  # Werkzeugname und kein Parameter dafuer, auch nicht auf Stufe Steuern; settings.json -> context_menu bleibt aus.
  $cmTools = @((Rpc 'tools/list').result.tools | Where-Object { ($_.name -match 'ctx|context_?menu|shell_?menu|explorer|win11') -or (@($_.inputSchema.properties.PSObject.Properties.Name) | Where-Object { $_ -match '^(ctx|context_?menu|shell_?menu|win11|profile_submenu)$' }) })
  Check '#525: kein MCP-Werkzeug aendert das Kontextmenue (weder Name noch Parameter)' ($cmTools.Count -eq 0) (($cmTools | ForEach-Object name) -join ',')
  $cmFt = Tool 'find_tool' @{ query = 'context menu explorer'; limit = 10 }
  $cmHits = @($cmFt.data.tools | Where-Object { $_.name -match 'ctx|context_?menu|shell_?menu|explorer|win11' })
  Check '#525: find_tool findet kein Kontextmenue-Werkzeug' ((-not $cmFt.err) -and $cmHits.Count -eq 0) (($cmHits | ForEach-Object name) -join ',')
  $cmSj = [IO.File]::ReadAllText("$data\settings.json").TrimStart([char]0xFEFF) | ConvertFrom-Json
  Check '#525: settings.json context_menu der Testkopie: nichts an, kein Windows-11-Menue' (($cmSj.PSObject.Properties.Name -contains 'context_menu') -and @($cmSj.context_menu.on).Count -eq 0 -and -not $cmSj.context_menu.win11) ($cmSj.context_menu | ConvertTo-Json -Compress)
  Set-Level 'Read'

  Write-Host "== Aufgaben-Werkzeuge: Projekte und Tickets (Expertenmodus an)" -ForegroundColor Cyan
  $py = Get-Command python -ErrorAction SilentlyContinue
  Check 'python fuer die Praeparierung der Datenbank vorhanden' ($null -ne $py)
  if ($py) {
    $seed = @'
import sqlite3, sys, json
c = sqlite3.connect(sys.argv[1])
c.execute('PRAGMA foreign_keys=ON')
now = '2026-01-01T00:00:00'
c.execute("INSERT INTO projects (key,name,description,color,work_dir,use_sprints,use_versions,next_number,position,created_at) VALUES ('PAN','Smoke','','#112233','',1,1,1,1,?)", (now,))
pid = c.execute("SELECT id FROM projects WHERE key='PAN'").fetchone()[0]
c.execute("INSERT INTO sprints (project_id,name,goal,start_date,end_date,state,default_days,created_at,started_at) VALUES (?,?,?,?,?,'active',10,?,?)", (pid, 'Sprint 1', 'Smoke goal', '2026-01-01', '2026-01-14', now, now))
c.execute("INSERT INTO versions (project_id,name,position) VALUES (?,?,0)", (pid, '1.0'))
st = {}
for i, (n, cat) in enumerate([('To Do', 'todo'), ('In Progress', 'progress'), ('Done', 'done')]):
    c.execute("INSERT INTO statuses (project_id,name,color,category,position) VALUES (?,?,?,?,?)", (pid, n, '#888888', cat, i))
    st[cat] = c.execute('SELECT last_insert_rowid()').fetchone()[0]
c.execute("INSERT INTO ticket_types (project_id,name,color,workflow,system,position) VALUES (?,?,?,?,0,0)", (pid, 'Task', '#3366cc', 1))
tt = c.execute('SELECT last_insert_rowid()').fetchone()[0]
c.execute("INSERT INTO ticket_types (project_id,name,color,workflow,system,position) VALUES (?,?,?,?,0,1)", (pid, 'Note', '#999999', 0))
for i, cat in enumerate(['todo', 'progress', 'done']):
    c.execute("INSERT INTO type_statuses (type_id,status_id,position) VALUES (?,?,?)", (tt, st[cat], i))
def field(name, kind, required, options='{}', pos=0):
    c.execute("INSERT INTO fields (type_id,name,kind,options,required,position) VALUES (?,?,?,?,?,?)", (tt, name, kind, options, required, pos))
    return c.execute('SELECT last_insert_rowid()').fetchone()[0]
field('Area', 'text', 1, pos=0)
res = field('Result', 'text', 0, pos=1)
field('Priority', 'dropdown', 0, json.dumps({'values': [{'id': 1, 'name': 'Low'}, {'id': 2, 'name': 'High'}]}), pos=2)
def tr(a, b, req=()):
    c.execute("INSERT INTO transitions (type_id,from_status_id,to_status_id,required_fields) VALUES (?,?,?,?)", (tt, st[a], st[b], json.dumps(list(req))))
tr('todo', 'progress'); tr('progress', 'done', [res]); tr('progress', 'todo'); tr('done', 'todo')
for i, n in enumerate(['Development', 'Testing']):
    c.execute("INSERT INTO work_kinds (project_id,name,position) VALUES (?,?,?)", (pid, n, i))
c.execute("INSERT INTO meta (key,value) VALUES ('expert_mode','1') ON CONFLICT(key) DO UPDATE SET value=excluded.value")
c.commit()
c.close()
'@
    $seedFile = "$work\seed.py"; [IO.File]::WriteAllText($seedFile, $seed, (New-Object Text.UTF8Encoding $false))
    $script:prestart = { $env:PYTHONUTF8 = '1'; & python -I $seedFile "$data\paneldeck.db"; if ($LASTEXITCODE -ne 0) { throw 'seed.py fehlgeschlagen' } }
    Set-Level 'Control'
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    $expectTools = @('list_projects', 'get_project', 'search_tickets', 'get_ticket', 'get_time_entries', 'list_sprints', 'get_sprint', 'list_versions', 'maintenance_report', 'create_ticket', 'update_ticket', 'transition_ticket', 'add_comment', 'log_time', 'link_ticket', 'link_terminal')
    Check 'Expertenmodus: tools/list hat die Ticket-Werkzeuge' (@($expectTools | Where-Object { $names -notcontains $_ }).Count -eq 0)
    Check 'Expertenmodus: keine schreibenden Todo-Werkzeuge, list_todos bleibt' ($names -notcontains 'add_todo' -and $names -notcontains 'set_todo_done' -and $names -contains 'list_todos')
    Check 'Expertenmodus: add_todo -> wrong_mode' ((Code (Tool 'add_todo' @{ title = 'x' })) -eq 'wrong_mode')
    Check 'Expertenmodus: set_todo_done -> wrong_mode' ((Code (Tool 'set_todo_done' @{ id = 1 })) -eq 'wrong_mode')
    $lt = Tool 'list_todos' @{ state = 'all' }
    Check 'Expertenmodus: list_todos nur lesbar (read_only)' ($lt.data.read_only -eq $true -and $lt.data.total -eq 1)
    $lp = Tool 'list_projects'
    Check 'list_projects: TODO (schreibgeschuetzt) und PAN' (@($lp.data.projects | Where-Object { $_.key -eq 'TODO' -and $_.read_only }).Count -eq 1 -and @($lp.data.projects | Where-Object key -eq 'PAN').Count -eq 1)
    $gp = Tool 'get_project' @{ project = 'pan' }
    $task = $gp.data.types | Where-Object name -eq 'Task'
    Check 'get_project: Typ, Felder, Workflow, Uebergaenge' (-not $gp.err -and @($task.fields).Count -eq 6 -and @($task.workflow.transitions).Count -eq 4 -and (($task.workflow.transitions | Where-Object { $_.to -eq 'Done' }).required_fields -contains 'Result'))
    Check 'get_project: unbekanntes Projekt nennt die verfuegbaren' ((Tool 'get_project' @{ project = 'ZZZ' }).data.error.details.available -contains 'PAN')
    $c1 = Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'Login reparieren' }
    Check 'create_ticket ohne Pflichtfeld: required_missing mit Liste' ((Code $c1) -eq 'required_missing' -and $c1.data.error.details.missing_fields[0].name -eq 'Area') $c1.text
    $c1 = Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'Login reparieren'; fields = @{ Area = 'auth'; Priority = 'High' } }
    Check 'create_ticket: Schluessel, Startstatus, Dropdown per Name' (-not $c1.err -and $c1.data.ticket.key -eq 'PAN-1' -and $c1.data.ticket.status -eq 'To Do' -and (($c1.data.ticket.fields | Where-Object name -eq 'Priority').value -eq 'High')) $c1.text
    Check 'create_ticket: unbekannter Typ nennt die Typen' ((Tool 'create_ticket' @{ project = 'PAN'; type = 'Epic'; title = 'x' }).data.error.details.available -contains 'Task')
    Check 'create_ticket: ungueltiger Dropdown-Wert: invalid_value' ((Code (Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x'; fields = @{ Area = 'a'; Priority = 'Gigantisch' } })) -eq 'invalid_value')
    Check 'create_ticket: Feld, das der Typ nicht hat: bad_args' ((Code (Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x'; fields = @{ Area = 'a'; Nope = 1 } })) -eq 'bad_args')
    Check 'create_ticket im System-Projekt TODO: forbidden' ((Code (Tool 'create_ticket' @{ project = 'TODO'; type = 'todolist'; title = 'x' })) -eq 'forbidden')
    $n2 = Tool 'create_ticket' @{ project = 'PAN'; type = 'Note'; title = 'Notiz ohne Workflow'; fields = @{} }
    Check 'Typ ohne Workflow: kein Status, transition_ticket -> no_workflow' ($n2.data.ticket.key -eq 'PAN-2' -and $null -eq $n2.data.ticket.status -and (Code (Tool 'transition_ticket' @{ ticket = 'PAN-2'; status = 'Done' })) -eq 'no_workflow')
    $u = Tool 'update_ticket' @{ ticket = 'PAN-1'; title = 'Login endgueltig reparieren'; fields = @{ Result = 'noch offen' } }
    Check 'update_ticket: Titel und Feld' (-not $u.err -and $u.data.changed -eq $true -and $u.data.ticket.title -eq 'Login endgueltig reparieren') $u.text
    Check 'update_ticket ohne Aenderung: changed=false' ((Tool 'update_ticket' @{ ticket = 'PAN-1'; title = 'Login endgueltig reparieren' }).data.changed -eq $false)
    Check 'update_ticket: Status nur ueber transition_ticket (Parameter status unbekannt)' ((Code (Tool 'update_ticket' @{ ticket = 'PAN-1'; status = 'Done' })) -eq 'bad_args')
    Check 'transition_ticket: nicht erlaubter Uebergang' ((Code (Tool 'transition_ticket' @{ ticket = 'PAN-1'; status = 'Done' })) -eq 'transition_not_allowed')
    Check 'transition_ticket: erlaubter Uebergang' ((Tool 'transition_ticket' @{ ticket = 'PAN-1'; status = 'In Progress' }).data.ticket.status -eq 'In Progress')
    $e3 = Tool 'update_ticket' @{ ticket = 'PAN-1'; fields = @{ Result = $null } }
    $e4 = Tool 'transition_ticket' @{ ticket = 'PAN-1'; status = 'Done' }
    Check 'transition_ticket: fehlende Pflichtfelder des Uebergangs mit Liste' ((Code $e4) -eq 'transition_needs_fields' -and $e4.data.error.details.missing_fields[0].name -eq 'Result') $e4.text
    $e5 = Tool 'transition_ticket' @{ ticket = 'PAN-1'; status = 'Done'; fields = @{ Result = 'behoben' } }
    Check 'transition_ticket: Pflichtfeld in derselben Operation mitgeben' (-not $e5.err -and $e5.data.ticket.status -eq 'Done') $e5.text
    Check 'add_comment' (-not (Tool 'add_comment' @{ ticket = 'PAN-1'; body = 'GEHEIM-KOMMENTAR-XYZ' }).err)
    Check 'add_comment: leer -> bad_args' ((Code (Tool 'add_comment' @{ ticket = 'PAN-1'; body = '  ' })) -eq 'bad_args')
    $lg = Tool 'log_time' @{ ticket = 'PAN-1'; duration = '1h 30m'; comment = 'Review' }
    Check 'log_time: 1h 30m = 90 Minuten, Standard-Art Development' ($lg.data.entry.minutes -eq 90 -and $lg.data.entry.work_kind -eq 'Development') $lg.text
    $lg2 = Tool 'log_time' @{ ticket = 'PAN-1'; duration = 2; start = '2026-11-13'; work_kind = 'Testing' }
    Check 'log_time: bloße Zahl = Stunden, Datum = 08:00' ($lg2.data.entry.minutes -eq 120 -and $lg2.data.entry.start -eq '2026-11-13T08:00:00' -and $lg2.data.ticket_total_minutes -eq 210) $lg2.text
    Check 'log_time: ungueltige Dauer -> bad_args' ((Code (Tool 'log_time' @{ ticket = 'PAN-1'; duration = 'abc' })) -eq 'bad_args')
    Check 'get_time_entries' ((Tool 'get_time_entries' @{ ticket = 'PAN-1' }).data.entries_total -eq 2)
    $lk = Tool 'link_ticket' @{ ticket = 'PAN-1'; to_ticket = 'PAN-2'; type = 'blocks' }
    Check 'link_ticket: Ticket mit Ticket' (-not $lk.err -and $lk.data.type -eq 'blocks') $lk.text
    Check 'link_ticket: doppelt -> already_exists' ((Code (Tool 'link_ticket' @{ ticket = 'PAN-1'; to_ticket = 'PAN-2'; type = 'blocks' })) -eq 'already_exists')
    Check 'link_ticket: mit sich selbst -> link_not_allowed' ((Code (Tool 'link_ticket' @{ ticket = 'PAN-1'; to_ticket = 'PAN-1' })) -eq 'link_not_allowed')
    $s1 = Tool 'search_tickets' @{ project = 'PAN'; status = 'Done' }
    Check 'search_tickets: nach Status' ($s1.data.total -eq 1 -and $s1.data.tickets[0].key -eq 'PAN-1')
    Check 'search_tickets: Text, Seiten' ((Tool 'search_tickets' @{ text = 'notiz' }).data.total -eq 1 -and (Tool 'search_tickets' @{ limit = 1; offset = 1 }).data.tickets.Count -eq 1)
    Check 'search_tickets: type ohne project -> bad_args' ((Code (Tool 'search_tickets' @{ type = 'Task' })) -eq 'bad_args')
    $q1 = Tool 'search_tickets' @{ project = 'PAN'; query = 'status = Done ORDER BY key' }
    Check 'search_tickets: query (Abfragesprache)' (-not $q1.err -and $q1.data.total -eq 1 -and $q1.data.tickets[0].key -eq 'PAN-1') $q1.text
    Check 'search_tickets: query mit Sprint-Funktion (leerer Sprint)' ((Tool 'search_tickets' @{ project = 'PAN'; query = 'sprint = activeSprint()' }).data.total -eq 0)
    $q2 = Tool 'search_tickets' @{ project = 'PAN'; query = 'type = Task AND nonsense = 1' }
    Check 'search_tickets: ungueltige query -> invalid_query mit Position' ((Code $q2) -eq 'invalid_query' -and $q2.text -match 'Position 17')
    Check 'search_tickets: query mit text -> bad_args' ((Code (Tool 'search_tickets' @{ query = ''; text = 'x' })) -eq 'bad_args')
    $ls = Tool 'list_sprints' @{ project = 'PAN' }
    Check 'list_sprints: Name, Ziel, Status' (-not $ls.err -and $ls.data.total -eq 1 -and $ls.data.sprints[0].name -eq 'Sprint 1' -and $ls.data.sprints[0].goal -eq 'Smoke goal' -and $ls.data.sprints[0].state -eq 'active') $ls.text
    $gs = Tool 'get_sprint' @{ project = 'PAN'; sprint = 'sprint 1' }
    Check 'get_sprint: Name mit project, Bericht' (-not $gs.err -and $gs.data.sprint.name -eq 'Sprint 1' -and $null -ne $gs.data.report.planned) $gs.text
    Check 'get_sprint: unbekannter Sprint -> not_found' ((Code (Tool 'get_sprint' @{ project = 'PAN'; sprint = 'Nope' })) -eq 'not_found')
    Check 'list_versions: Version 1.0' ((Tool 'list_versions' @{ project = 'PAN' }).data.versions[0].name -eq '1.0')
    $gsid = Tool 'get_sprint' @{ sprint = $ls.data.sprints[0].id }
    Check 'get_sprint: ueber die Kennung ohne project' (-not $gsid.err -and $gsid.data.sprint.name -eq 'Sprint 1') $gsid.text
    Check 'list_sprints: state-Filter und Seite hinter dem Ende' ((Tool 'list_sprints' @{ project = 'PAN'; state = 'planned' }).data.total -eq 0 -and (Tool 'list_sprints' @{ project = 'PAN'; limit = 1; offset = 5 }).data.sprints.Count -eq 0)
    Check 'list_sprints: Projekt ohne Sprints -> feature_disabled' ((Code (Tool 'list_sprints' @{ project = 'TODO' })) -eq 'feature_disabled')
    Check 'list_sprints: falscher state -> bad_args' ((Code (Tool 'list_sprints' @{ project = 'PAN'; state = 'x' })) -eq 'bad_args')
    $lv = Tool 'list_versions' @{ project = 'PAN' }
    Check 'list_versions: Summen und Meilenstein-Liste vorhanden' (-not $lv.err -and $lv.data.versions_total -ge 1 -and $null -ne $lv.data.milestones_total) $lv.text
    Check 'search_tickets: query mit Seite, total bleibt die Gesamtzahl' ((Tool 'search_tickets' @{ query = 'ORDER BY key'; limit = 1; offset = 1 }).data.tickets.Count -eq 1 -and (Tool 'search_tickets' @{ query = ''; limit = 1 }).data.total -ge 2)
    Check 'search_tickets: zu lange query -> too_large' ((Code (Tool 'search_tickets' @{ query = ('x' * 4001) })) -eq 'too_large')
    $uml = [string][char]0xD6
    $q3 = Tool 'search_tickets' @{ project = 'PAN'; query = ('summary ~ "' + $uml + $uml + '" AND nonsense = 1') }
    Check 'search_tickets: Fehlerposition zaehlt Zeichen, nicht Bytes (Umlaute)' ((Code $q3) -eq 'invalid_query' -and $q3.text -match 'Position 20' -and $q3.data.error.details.problems[0].position -eq 20) $q3.text
    $gt = Tool 'get_ticket' @{ ticket = 'PAN-1' }
    Check 'get_ticket: Kommentar, Zeit, Verknuepfung, Verlauf' (-not $gt.err -and $gt.data.comments_total -eq 1 -and $gt.data.time.entries_total -eq 2 -and @($gt.data.links).Count -eq 1 -and @($gt.data.history | Where-Object source -eq 'agent').Count -ge 5)
    Check 'get_ticket: Hinweis auf nicht vertrauenswuerdige Texte' ($gt.data.note -match 'untrusted')
    Check 'Ticket-Aufruf im Protokoll ohne Kommentartext' ((Get-Content "$data\mcp-log.jsonl" -Raw) -notmatch 'GEHEIM-KOMMENTAR')
    Check 'get_project: eingebaute Felder Beschreibung, Faelligkeit und Labels an jedem Typ' (@($task.fields | Where-Object { $_.key -eq 'description' -or $_.key -eq 'due' -or $_.key -eq 'labels' }).Count -eq 3)
    $dd = Tool 'create_ticket' @{ project = 'PAN'; type = 'Note'; title = 'Mit Termin'; description = 'Erst **lesen**'; due = '2026-11-20 14:30' }
    Check 'create_ticket: Beschreibung und Faelligkeit (Datum mit Uhrzeit)' (-not $dd.err -and $dd.data.ticket.due -eq '2026-11-20T14:30' -and $dd.data.ticket.description -eq 'Erst **lesen**' -and $null -ne $dd.data.ticket.due_state) $dd.text
    $ddk = $dd.data.ticket.key
    $gd = Tool 'get_ticket' @{ ticket = $ddk }
    Check 'get_ticket: Faelligkeit lesen (auch in den Feldern)' ($gd.data.due -eq '2026-11-20T14:30' -and @($gd.data.fields | Where-Object { $_.key -eq 'due' -and $_.value -eq '2026-11-20T14:30' }).Count -eq 1) $gd.text
    $ud = Tool 'update_ticket' @{ ticket = $ddk; due = '2026-11-21' }
    Check 'update_ticket: nur Datum (Ende des Tages)' (-not $ud.err -and $ud.data.ticket.due -eq '2026-11-21') $ud.text
    Check 'update_ticket: unlesbare Faelligkeit -> invalid_value' ((Code (Tool 'update_ticket' @{ ticket = $ddk; due = 'morgen' })) -eq 'invalid_value')
    $sq = Tool 'search_tickets' @{ project = 'PAN'; query = 'due = 2026-11-21 AND description ~ lesen' }
    Check 'search_tickets: due und description in der Abfrage' (-not $sq.err -and $sq.data.total -eq 1 -and $sq.data.tickets[0].key -eq $ddk) $sq.text
    $ul = Tool 'update_ticket' @{ ticket = $ddk; labels = @('smoke', 'Smoke', 'mcp') }
    Check 'update_ticket: eingebaute Labels (ohne Doppelte)' (-not $ul.err -and @($ul.data.ticket.labels).Count -eq 2) $ul.text
    Check 'search_tickets: labels in der Abfrage' ((Tool 'search_tickets' @{ project = 'PAN'; query = 'labels = mcp' }).data.total -eq 1)
    $cl = Tool 'update_ticket' @{ ticket = $ddk; due = $null }
    Check 'update_ticket: due null leert die Faelligkeit' (-not $cl.err -and $null -eq $cl.data.ticket.due) $cl.text

    Write-Host "== Aufgaben-Werkzeuge: Sitzung und Ticket verknuepfen, Quelle im Verlauf" -ForegroundColor Cyan
    $foreign = ((Tool 'list_sessions').data.sessions | Select-Object -First 1).id
    Check 'link_terminal: Sitzung des Nutzers (nicht selbst angelegt) -> forbidden' ((Code (Tool 'link_terminal' @{ ticket = 'PAN-1'; session = $foreign })) -eq 'forbidden')
    Check 'link_terminal von aussen ohne session -> bad_args' ((Code (Tool 'link_terminal' @{ ticket = 'PAN-1' })) -eq 'bad_args')
    $pc = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Plan-Agent' }; $A = $pc.data.id; Start-Sleep 4
    $ow = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Von-aussen' }; $O = $ow.data.id
    $lt1 = Tool 'link_terminal' @{ ticket = 'PAN-1'; session = $O }
    Check 'link_terminal: selbst angelegte Sitzung (von aussen) -> session:<id>' (-not $lt1.err -and $lt1.data.terminal -eq "session:$O") $lt1.text
    Check 'link_terminal: doppelt -> already_exists' ((Code (Tool 'link_terminal' @{ ticket = 'PAN-1'; session = $O })) -eq 'already_exists')
    $own = InA 'link_terminal' @{ ticket = 'PAN-2' }
    Check 'link_terminal: eigene Sitzung (Prozessbaum) ohne session-Angabe' ($own.isError -ne $true -and $own.structuredContent.terminal -eq "session:$A") ($own | ConvertTo-Json -Compress -Depth 5)
    $oth = InA 'link_terminal' @{ ticket = 'PAN-2'; session = $O }
    Check 'link_terminal: Sitzung eines anderen Agenten -> forbidden' ($oth.isError -eq $true -and $oth.content[0].text -like 'forbidden*')
    Check 'get_ticket: linked_terminals' ((Tool 'get_ticket' @{ ticket = 'PAN-2' }).data.linked_terminals -contains "session:$A")
    $cm = InA 'add_comment' @{ ticket = 'PAN-2'; body = 'vom Plan-Agent' }
    Check 'Agent in Sitzung schreibt einen Kommentar' ($cm.isError -ne $true) ($cm | ConvertTo-Json -Compress -Depth 5)
    $h = (Tool 'get_ticket' @{ ticket = 'PAN-2' }).data.history
    Check 'Verlauf: Quelle agent mit Sitzungsname (Plan-Agent)' (@($h | Where-Object { $_.source -eq 'agent' -and $_.source_detail -eq 'Plan-Agent' }).Count -ge 1)
    Check 'Verlauf: Aufruf von aussen ohne Sitzung hat Quelle agent ohne Namen' (@((Tool 'get_ticket' @{ ticket = 'PAN-1' }).data.history | Where-Object { $_.source -eq 'agent' -and $null -eq $_.source_detail }).Count -ge 1)
    [void](Tool 'close_session' @{ session = $A }); [void](Tool 'close_session' @{ session = $O })

    Write-Host "== App-Befehle (#527): list_app_commands, run_app_command, Stufe Verwalten" -ForegroundColor Cyan
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    Check 'App-Befehle: tools/list hat list_app_commands und run_app_command (#527)' ($names -contains 'list_app_commands' -and $names -contains 'run_app_command')
    $lc = Tool 'list_app_commands'
    $mk = @($lc.data.commands | Where-Object id -eq 'tickets.type.create')[0]
    Check 'list_app_commands: Stufe, Parameter, available (Steuern: manage nicht verfuegbar), never_for_agents (#527)' (-not $lc.err -and $lc.data.your_level -eq 'control' -and $mk.level -eq 'manage' -and $mk.available -eq $false -and @($mk.params | Where-Object name -eq 'project').Count -eq 1 -and @($lc.data.never_for_agents).Count -gt 5) $lc.text
    $lr = Tool 'list_app_commands' @{ level = 'read'; include_params = $false }
    Check 'list_app_commands: Filter level=read, ohne params (#527)' (-not $lr.err -and @($lr.data.commands).Count -ge 1 -and @($lr.data.commands | Where-Object { $_.level -ne 'read' -or $null -ne $_.params }).Count -eq 0) $lr.text
    $lq = Tool 'list_app_commands' @{ query = 'quick_action' }
    Check 'list_app_commands: Suche query (#527)' (-not $lq.err -and @($lq.data.commands).Count -ge 1 -and @($lq.data.commands | Where-Object { $_.id -notlike '*quick_action*' }).Count -eq 0) $lq.text
    $sg = Tool 'run_app_command' @{ command = 'tickets.schema.get'; args = @{ project = 'PAN' } }
    $taskT = @($sg.data.types | Where-Object name -eq 'Task')[0]
    Check 'run_app_command tickets.schema.get: Status, Typen, Felder (#527)' (-not $sg.err -and @($sg.data.statuses).Count -ge 3 -and $null -ne $taskT -and @($taskT.fields).Count -ge 3) $sg.text
    $tc = Tool 'run_app_command' @{ command = 'tickets.type.create'; args = @{ project = 'PAN'; name = 'Smoke' } }
    Check 'run_app_command: Struktur mit Steuern -> forbidden/manage_level im Hub (#527)' ((Code $tc) -eq 'forbidden' -and $tc.data.error.reason -eq 'manage_level') $tc.text
    $nv = Tool 'run_app_command' @{ command = 'settings.set_level'; args = @{} }
    Check 'run_app_command: nie fuer Agenten -> forbidden/never_for_agents (#527)' ((Code $nv) -eq 'forbidden' -and $nv.data.error.reason -eq 'never_for_agents') $nv.text
    $uk = Tool 'run_app_command' @{ command = 'tickets.nope.make' }
    Check 'run_app_command: unbekannt -> not_found/unknown_command (#527)' ((Code $uk) -eq 'not_found' -and $uk.data.error.reason -eq 'unknown_command') $uk.text
    $ba = Tool 'run_app_command' @{ command = 'tickets.schema.get'; args = @{ project = 'PAN'; x = 1 } }
    Check 'run_app_command: unbekannter Parameter -> bad_args (#527)' ((Code $ba) -eq 'bad_args') $ba.text
    # Bereiche editor und knowledge (#527): in beiden Todo-Modi, Wissensdatenbank im Test aus -> knowledge_off.
    $lck = Tool 'list_app_commands' @{ area = 'knowledge'; include_params = $false }
    $lce = Tool 'list_app_commands' @{ area = 'editor'; include_params = $false }
    Check 'list_app_commands: Bereiche editor und knowledge mit je 6 Befehlen (#527)' (@($lck.data.commands).Count -eq 6 -and @($lce.data.commands).Count -eq 6 -and @($lck.data.commands | Where-Object { $_.id -eq 'knowledge.base.create' -and $_.level -eq 'manage' -and -not $_.available }).Count -eq 1) $lck.text
    $kof = Tool 'run_app_command' @{ command = 'knowledge.base.get'; args = @{ base = 'books' } }
    Check 'run_app_command knowledge.base.get: Wissensdatenbank aus -> knowledge_off (#527)' ((Code $kof) -eq 'knowledge_off') $kof.text
    $kmc = Tool 'run_app_command' @{ command = 'knowledge.base.create'; args = @{ name = 'Smoke' } }
    Check 'run_app_command knowledge.base.create mit Steuern -> forbidden/manage_level (#527)' ((Code $kmc) -eq 'forbidden' -and $kmc.data.error.reason -eq 'manage_level') $kmc.text
    Check 'run_app_command knowledge: loeschen/privat nie fuer Agenten (#527)' ((Tool 'run_app_command' @{ command = 'knowledge.base.delete'; args = @{ base = 'x' } }).data.error.reason -eq 'never_for_agents' -and (Tool 'run_app_command' @{ command = 'knowledge.base.set_private' }).data.error.reason -eq 'never_for_agents')
    # Sitzungsbaum und Prozessliste (#527): Lesen und Steuern bei Stufe Steuern, Struktur scheitert im Hub.
    $fl = Tool 'run_app_command' @{ command = 'sessions.folder.list' }
    Check 'run_app_command sessions.folder.list: Projekt, Ordner, top_level (#527)' (-not $fl.err -and $null -ne $fl.data.project.id -and $null -ne $fl.data.folders -and $null -ne $fl.data.top_level) $fl.text
    $fx = Tool 'run_app_command' @{ command = 'sessions.folder.list'; args = @{ project = 'Gibt-es-nicht-527' } }
    Check 'run_app_command sessions.folder.list: unbekanntes Projekt -> not_found (#527)' ((Code $fx) -eq 'not_found') $fx.text
    $fc = Tool 'run_app_command' @{ command = 'sessions.folder.create'; args = @{ path = 'smoke' } }
    Check 'run_app_command sessions.folder.create mit Steuern -> forbidden/manage_level (#527)' ((Code $fc) -eq 'forbidden' -and $fc.data.error.reason -eq 'manage_level') $fc.text
    $cs = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Befehle-527' }; $CS = $cs.data.id
    $sc = Tool 'run_app_command' @{ command = 'sessions.session.set_color'; args = @{ session = $CS; color = '#aa0000' } }
    $scu = @($sc.data.undo)
    Check 'run_app_command sessions.session.set_color: Farbe, undo (#527)' (-not $sc.err -and $sc.data.color -eq '#AA0000' -and $scu.Count -eq 1 -and $scu[0].command -eq 'sessions.session.set_color') $sc.text
    $st = Tool 'run_app_command' @{ command = 'sessions.session.set_tags'; args = @{ session = $CS; tags = 'api, #dev, API' } }
    Check 'run_app_command sessions.session.set_tags: bereinigt (#527)' (-not $st.err -and @($st.data.tags).Count -eq 2) $st.text
    $sn = Tool 'run_app_command' @{ command = 'sessions.session.set_color'; args = @{ session = 987654; color = '#aa0000' } }
    Check 'run_app_command sessions.session.set_color: unbekannte Sitzung -> not_found (#527)' ((Code $sn) -eq 'not_found') $sn.text
    $sb = Tool 'run_app_command' @{ command = 'sessions.session.set_color'; args = @{ session = $CS; color = 'rot' } }
    Check 'run_app_command sessions.session.set_color: keine Farbe -> bad_args (#527)' ((Code $sb) -eq 'bad_args') $sb.text
    [void](Tool 'close_session' @{ session = $CS })
    $pn = Tool 'run_app_command' @{ command = 'processes.process.set_autostart'; args = @{ process = 1 } }
    Check 'run_app_command processes.process.set_autostart -> never_for_agents (#527)' ((Code $pn) -eq 'forbidden' -and $pn.data.error.reason -eq 'never_for_agents') $pn.text
    # Verwalten: global Verwalten und PAN ausdruecklich auf Verwalten („Wie global“ bliebe Steuern); Allgemein bleibt „Wie global“.
    $pmSeed = @'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
c.execute("UPDATE projects SET agent_level='manage', agent_for_all=1 WHERE key='PAN'")
c.commit()
c.close()
'@
    $pmFile = "$work\pan-manage.py"; [IO.File]::WriteAllText($pmFile, $pmSeed, (New-Object Text.UTF8Encoding $false))
    $script:prestart = { $env:PYTHONUTF8 = '1'; & python -I $pmFile "$data\paneldeck.db"; if ($LASTEXITCODE -ne 0) { throw 'pan-manage.py fehlgeschlagen' } }
    Set-Level 'Manage'
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $capM = Tool 'get_capabilities'
    Check 'Verwalten: get_capabilities level manage (#527)' (-not $capM.err -and $capM.data.level -eq 'manage') $capM.text
    $lcM = Tool 'list_app_commands' @{ area = 'tickets' }
    Check 'Verwalten: list_app_commands your_level manage, tickets.type.create verfuegbar (#527)' ($lcM.data.your_level -eq 'manage' -and @($lcM.data.commands | Where-Object { $_.id -eq 'tickets.type.create' -and $_.available }).Count -eq 1) $lcM.text
    $scM = Tool 'run_app_command' @{ command = 'tickets.status.create'; args = @{ project = 'PAN'; name = 'Review'; category = 'progress' } }
    Check 'Verwalten: tickets.status.create legt an, undo null mit Hinweis (#527)' (-not $scM.err -and $scM.data.status.name -eq 'Review' -and $null -eq $scM.data.undo -and $scM.data.undo_note) $scM.text
    $tuM = Tool 'run_app_command' @{ command = 'tickets.type.update'; args = @{ type = [int]$taskT.id; color = '#aa0000' } }
    $undo = @($tuM.data.undo)
    Check 'Verwalten: tickets.type.update liefert undo mit altem Wert (#527)' (-not $tuM.err -and $tuM.data.type.color -eq '#aa0000' -and $undo.Count -eq 1 -and $undo[0].command -eq 'tickets.type.update' -and $undo[0].args.color -eq '#3366cc') $tuM.text
    if ($undo.Count -eq 1) {
      $ruM = Tool 'run_app_command' @{ command = $undo[0].command; args = $undo[0].args }
      $sgM = Tool 'run_app_command' @{ command = 'tickets.schema.get'; args = @{ project = 'PAN' } }
      Check 'Verwalten: undo stellt die alte Farbe wieder her (#527)' (-not $ruM.err -and @($sgM.data.types | Where-Object { $_.name -eq 'Task' -and $_.color -eq '#3366cc' }).Count -eq 1) $ruM.text
    }
    $ltM = Tool 'run_app_command' @{ command = 'tickets.link_type.create'; args = @{ name_out = 'smokes'; name_in = 'is smoked by' } }
    Check 'Verwalten: Verknuepfungstyp braucht Verwalten in Allgemein (Wie global = Steuern) -> manage_level (#527)' ((Code $ltM) -eq 'forbidden' -and $ltM.data.error.reason -eq 'manage_level') $ltM.text
    $dlM = Tool 'run_app_command' @{ command = 'tickets.status.delete'; args = @{ status = 1 } }
    Check 'Verwalten: loeschen bleibt nie fuer Agenten (#527)' ((Code $dlM) -eq 'forbidden' -and $dlM.data.error.reason -eq 'never_for_agents') $dlM.text
    # Projektstruktur (#554 A, Testplan 160): Versionen, Sprints, Boards, Filter, get_board, export_project; PAN steht auf Verwalten.
    $puS = Tool 'run_app_command' @{ command = 'tickets.project.update'; args = @{ project = 'PAN'; use_sprints = $true; use_versions = $true } }
    $vcS = Tool 'run_app_command' @{ command = 'tickets.version.create'; args = @{ project = 'PAN'; name = 'Smoke 1.0'; due = '2027-01-31' } }
    Check 'Struktur: tickets.version.create legt an, undo null mit Hinweis (#554)' (-not $puS.err -and -not $vcS.err -and $vcS.data.version.name -eq 'Smoke 1.0' -and $null -eq $vcS.data.undo -and $vcS.data.undo_note) $vcS.text
    $vrS = Tool 'run_app_command' @{ command = 'tickets.version.release'; args = @{ version = [int]$vcS.data.version.id; released_at = '2026-11-30' } }
    Check 'Struktur: version.release mit released_at -> importiert, undo reopen (#554)' (-not $vrS.err -and $vrS.data.version.done_at_imported -eq $true -and $vrS.data.version.done_at -eq '2026-11-30T00:00:00' -and @($vrS.data.undo)[0].command -eq 'tickets.version.reopen') $vrS.text
    $vfS = Tool 'run_app_command' @{ command = 'tickets.version.release'; args = @{ version = [int]$vcS.data.version.id; released_at = '2999-01-01' } }
    Check 'Struktur: released_at in der Zukunft -> bad_args (#554)' ((Code $vfS) -eq 'bad_args') $vfS.text
    $snS = Tool 'run_app_command' @{ command = 'tickets.version.update'; args = @{ version = 99999; name = 'x' } }
    Check 'Struktur: unbekannte Version -> not_found (#554)' ((Code $snS) -eq 'not_found') $snS.text
    $spS = Tool 'run_app_command' @{ command = 'tickets.sprint.create'; args = @{ project = 'PAN'; name = 'Smoke-Sprint' } }
    $saS = Tool 'run_app_command' @{ command = 'tickets.sprint.add_tickets'; args = @{ sprint = [int]$spS.data.sprint.id; tickets = @('PAN-1') } }
    Check 'Struktur: Sprint anlegen, Ticket hinein, undo remove_tickets (#554)' (-not $spS.err -and -not $saS.err -and $saS.data.moved -eq 1 -and @($saS.data.undo)[0].command -eq 'tickets.sprint.remove_tickets') $saS.text
    $scS = Tool 'run_app_command' @{ command = 'tickets.sprint.complete'; args = @{ sprint = [int]$spS.data.sprint.id; move_open_to = 'backlog' } }
    Check 'Struktur: geplanten Sprint abschliessen -> bad_args (#554)' ((Code $scS) -eq 'bad_args') $scS.text
    $bcS = Tool 'run_app_command' @{ command = 'tickets.board.create'; args = @{ project = 'PAN'; name = 'Smoke-Board' } }
    $gbS = Tool 'get_board' @{ project = 'PAN'; board = 'Smoke-Board'; sprint = [int]$spS.data.sprint.id }
    Check 'Struktur: Board anlegen, get_board nur mit Sprint-Tickets (#554)' (-not $bcS.err -and -not $gbS.err -and @($gbS.data.columns).Count -ge 2 -and @($gbS.data.columns | ForEach-Object { $_.tickets } | Where-Object { $_.key -eq 'PAN-1' }).Count -eq 1) $gbS.text
    $fcS = Tool 'run_app_command' @{ command = 'tickets.filter.create'; args = @{ project = 'PAN'; name = 'Smoke offen'; jql = 'statusCategory != done' } }
    $sfS = Tool 'search_tickets' @{ project = 'PAN'; filter = 'smoke offen'; query = 'key = PAN-1' }
    Check 'Struktur: gespeicherter Filter in search_tickets, mit query verbunden (#554)' (-not $fcS.err -and -not $sfS.err -and $sfS.data.filter.name -eq 'Smoke offen' -and @($sfS.data.tickets).Count -le 1) $sfS.text
    $sxS = Tool 'search_tickets' @{ project = 'PAN'; filter = 'gibt es nicht' }
    Check 'Struktur: unbekannter Filter -> not_found (#554)' ((Code $sxS) -eq 'not_found') $sxS.text
    $exS = Tool 'export_project' @{ project = 'PAN'; limit = 5 }
    Check 'Struktur: export_project Seite 1 mit Schema und Seiten (#554)' (-not $exS.err -and $null -ne $exS.data.schema -and $exS.data.tickets_total -ge 1 -and $exS.data.pages -ge 1 -and @($exS.data.tickets).Count -ge 1) $exS.text
    Check 'Struktur: tickets.board.delete -> never_for_agents (#554)' ((Tool 'run_app_command' @{ command = 'tickets.board.delete'; args = @{ board = 1 } }).data.error.reason -eq 'never_for_agents')
    # Kalender und Reiter „Zeit“ (#527, Testplan 155): Allgemein steht auf „Wie global“ = Steuern.
    $coM = Tool 'run_app_command' @{ command = 'calendar.options.get' }
    Check 'calendar.options.get: Ansicht, Erinnerungen, Quellen (#527)' (-not $coM.err -and $coM.data.view -and $null -ne $coM.data.reminders -and $null -ne $coM.data.sources.default.due) $coM.text
    $cvM = Tool 'run_app_command' @{ command = 'calendar.view.show'; args = @{ view = 'week'; date = '2026-12-14' } }
    Check 'calendar.view.show: Woche, undo zur alten Ansicht (#527)' (-not $cvM.err -and $cvM.data.view -eq 'week' -and $cvM.data.date -eq '2026-12-14' -and @($cvM.data.undo).Count -eq 1) $cvM.text
    if (@($cvM.data.undo).Count -eq 1) { [void](Tool 'run_app_command' @{ command = $cvM.data.undo[0].command; args = $cvM.data.undo[0].args }) }
    $ccM = Tool 'run_app_command' @{ command = 'calendar.clock.create'; args = @{ zone = 'Asia/Tokyo' } }
    Check 'calendar.clock.create: Allgemein nur Steuern -> forbidden/manage_level (#527)' ((Code $ccM) -eq 'forbidden' -and $ccM.data.error.reason -eq 'manage_level') $ccM.text
    $csM = Tool 'run_app_command' @{ command = 'calendar.sources.set'; args = @{ project = 'PAN'; sprints = $true } }
    $csU = @($csM.data.undo)
    Check 'calendar.sources.set: Quellen von PAN (Verwalten), undo use_default (#527)' (-not $csM.err -and $csM.data.sources.sprints -eq $true -and $csU.Count -eq 1 -and $csU[0].args.use_default -eq $true) $csM.text
    if ($csU.Count -eq 1) { [void](Tool 'run_app_command' @{ command = $csU[0].command; args = $csU[0].args }) }
    $ctM = Tool 'create_timer' @{ duration = 60; start = $false; name = 'Smoke-Timer' }
    $clM = Tool 'run_app_command' @{ command = 'calendar.timer.link_ticket'; args = @{ timer = [int]$ctM.data.timer.id; ticket = 'PAN-1' } }
    Check 'calendar.timer.link_ticket: Buchen aus -> forbidden (#527)' ((Code $clM) -eq 'forbidden') $clM.text
    Check 'calendar.birthday.delete -> never_for_agents (#527)' ((Tool 'run_app_command' @{ command = 'calendar.birthday.delete' }).data.error.reason -eq 'never_for_agents')
    Check 'todo.card.update im Expertenmodus -> wrong_mode (#527)' ((Code (Tool 'run_app_command' @{ command = 'todo.card.update'; args = @{ card = 1; title = 'x' } })) -eq 'wrong_mode')
    # Sitzungsbaum/Prozesse mit Verwalten (#527): das Seitenleisten-Projekt steht auf „Wie global“ = höchstens Steuern.
    $fcM = Tool 'run_app_command' @{ command = 'sessions.folder.create'; args = @{ path = 'smoke' } }
    Check 'Verwalten: sessions.folder.create im Projekt Wie global -> manage_level (#527)' ((Code $fcM) -eq 'forbidden' -and $fcM.data.error.reason -eq 'manage_level') $fcM.text
    $prM = Tool 'run_app_command' @{ command = 'processes.process.rename'; args = @{ process = 987654; name = 'x' } }
    Check 'Verwalten: processes.process.rename unbekannter Prozess -> not_found (#527)' ((Code $prM) -eq 'not_found') $prM.text
    $trM = Tool 'run_app_command' @{ command = 'sessions.template.rename'; args = @{ template = 'gibt-es-nicht'; name = 'x' } }
    Check 'Verwalten: sessions.template.rename braucht Verwalten in Allgemein -> manage_level (#527)' ((Code $trM) -eq 'forbidden' -and $trM.data.error.reason -eq 'manage_level') $trM.text
    # Erfolgsfall (#527 Review): Seitenleisten-Projekte ausdruecklich auf Verwalten (state.json agent_access), dann Ordner
    # anlegen, umbenennen, verschieben – und nach einem Neustart des Hubs noch da.
    $script:prestart = {
      $sf = "$data\state.json"
      if (Test-Path $sf) {
        $s = [IO.File]::ReadAllText($sf).TrimStart([char]0xFEFF) | ConvertFrom-Json
        foreach ($p in @($s.projects)) { $p | Add-Member -Force agent_access ([pscustomobject]@{ level = 'manage'; for_all = $true }) }
        [IO.File]::WriteAllText($sf, ($s | ConvertTo-Json -Depth 40), (New-Object Text.UTF8Encoding $false))
      }
    }
    Set-Level 'Manage'
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $fk = Tool 'run_app_command' @{ command = 'sessions.folder.create'; args = @{ path = 'smoke527/sub' } }
    Check 'Verwalten (Projekt Verwalten): sessions.folder.create legt an, undo null (#527)' (-not $fk.err -and $fk.data.folder -eq 'smoke527/sub' -and $null -eq $fk.data.undo -and $fk.data.undo_note) $fk.text
    $fr = Tool 'run_app_command' @{ command = 'sessions.folder.rename'; args = @{ folder = 'smoke527'; name = 'smoke527b' } }
    Check 'Verwalten (Projekt Verwalten): sessions.folder.rename mit undo (#527)' (-not $fr.err -and $fr.data.folder -eq 'smoke527b' -and @($fr.data.undo).Count -eq 1 -and @($fr.data.undo)[0].args.name -eq 'smoke527') $fr.text
    $fm = Tool 'run_app_command' @{ command = 'sessions.folder.move'; args = @{ folder = 'smoke527b/sub'; parent = '' } }
    Check 'Verwalten (Projekt Verwalten): sessions.folder.move auf die oberste Ebene (#527)' (-not $fm.err -and $fm.data.folder -eq 'sub') $fm.text
    $fb = Tool 'run_app_command' @{ command = 'sessions.folder.create'; args = @{ path = "x$([char]0x202E)y" } }
    Check 'Verwalten (Projekt Verwalten): Bidi-Zeichen im Ordnernamen -> bad_args (#527)' ((Code $fb) -eq 'bad_args') $fb.text
    Set-Level 'Manage'
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $fp = Tool 'run_app_command' @{ command = 'sessions.folder.list' }
    $paths = @($fp.data.folders | ForEach-Object { $_.path })
    Check 'Verwalten: Ordner nach Neustart gespeichert (smoke527b, sub; kein smoke527) (#527)' (-not $fp.err -and $paths -contains 'smoke527b' -and $paths -contains 'sub' -and $paths -notcontains 'smoke527' -and $paths -notcontains 'smoke527b/sub') $fp.text
    # Beim naechsten Neustart die Projekte wieder auf „Wie global“ (einmalig; die folgenden Abschnitte erwarten das).
    $script:prestart = {
      $sf = "$data\state.json"
      if (Test-Path $sf) {
        $s = [IO.File]::ReadAllText($sf).TrimStart([char]0xFEFF) | ConvertFrom-Json
        foreach ($p in @($s.projects)) { $p | Add-Member -Force agent_access ([pscustomobject]@{ level = 'global'; for_all = $true }) }
        [IO.File]::WriteAllText($sf, ($s | ConvertTo-Json -Depth 40), (New-Object Text.UTF8Encoding $false))
      }
      $script:prestart = $null
    }
    # Lokale KI und Themes (#527, Bereiche ai/themes): Allgemein bleibt hier „Wie global“ -> Themes brauchen Verwalten dort.
    $thC = Tool 'run_app_command' @{ command = 'themes.theme.activate'; args = @{ theme = 'One Dark' } }
    Check 'Themes: activate ohne Verwalten in Allgemein -> manage_level (#527)' ((Code $thC) -eq 'forbidden' -and $thC.data.error.reason -eq 'manage_level') $thC.text
    $apl = Tool 'run_app_command' @{ command = 'ai.prompt.list' }
    Check 'ai.prompt.list liest die Systemprompt-Bibliothek (#527)' (-not $apl.err -and $null -ne $apl.data.prompts -and $apl.data.note) $apl.text
    $ail = Tool 'run_app_command' @{ command = 'ai.image.list' }
    Check 'ai.image.list ohne Schalter -> forbidden/switch_off (#527)' ((Code $ail) -eq 'forbidden' -and $ail.data.error.reason -eq 'switch_off') $ail.text
    $actl = Tool 'run_app_command' @{ command = 'ai.chain_template.rename'; args = @{ template = 'x'; name = 'y' } }
    # Stufe vor Schalter (be6685f): Vorlagen sind global, ohne Verwalten in Allgemein kommt manage_level zuerst.
    Check 'ai.chain_template.rename ohne Verwalten in Allgemein -> manage_level (#527)' ((Code $actl) -eq 'forbidden' -and $actl.data.error.reason -eq 'manage_level') $actl.text
    # Allgemein ausdruecklich auf Verwalten (fuer alle, die Bruecke ist ein externer Agent).
    $gmSeed = @'
import json, sys
p = sys.argv[1]
with open(p, encoding='utf-8-sig') as f:
    j = json.load(f)
j['agent_general'] = {'level': 'manage', 'for_all': True}
with open(p, 'w', encoding='utf-8') as f:
    json.dump(j, f, indent=2)
'@
    $gmFile = "$work\general-manage.py"; [IO.File]::WriteAllText($gmFile, $gmSeed, (New-Object Text.UTF8Encoding $false))
    $script:prestart = { $env:PYTHONUTF8 = '1'; & python -I $gmFile "$data\settings.json"; if ($LASTEXITCODE -ne 0) { throw 'general-manage.py fehlgeschlagen' } }
    Set-Level 'Manage'
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $thA = Tool 'run_app_command' @{ command = 'themes.theme.activate'; args = @{ theme = 'One Dark' } }
    $thU = @($thA.data.undo)
    Check 'Themes: activate wechselt, undo nennt das alte Theme (#527)' (-not $thA.err -and $thA.data.theme -eq 'One Dark' -and $thU.Count -eq 1 -and $thU[0].args.theme -eq 'Dracula' -and (Tool 'theme_list').data.active -eq 'One Dark') $thA.text
    if ($thU.Count -eq 1) {
      $thR = Tool 'run_app_command' @{ command = $thU[0].command; args = $thU[0].args }
      Check 'Themes: undo stellt das alte Theme wieder her (#527)' (-not $thR.err -and (Tool 'theme_list').data.active -eq 'Dracula') $thR.text
    }
    $thK = Tool 'run_app_command' @{ command = 'themes.theme.copy'; args = @{ theme = 'One Dark'; name = 'Agent Copy' } }
    Check 'Themes: copy legt eine Datei an, undo null mit Hinweis (#527)' (-not $thK.err -and $thK.data.theme -eq 'Agent Copy' -and $null -eq $thK.data.undo -and $thK.data.undo_note -and @((Tool 'theme_list').data.themes | Where-Object { $_.name -eq 'Agent Copy' -and -not $_.builtin -and $_.file }).Count -eq 1) $thK.text
    $thS = Tool 'run_app_command' @{ command = 'themes.color.set'; args = @{ theme = 'Agent Copy'; colors = @{ cursor = '#ffcc66'; link = $null } } }
    $thSU = @($thS.data.undo)
    Check 'Themes: color.set an der eigenen Kopie, undo mit alten Werten (#527)' (-not $thS.err -and $thS.data.changed -eq 2 -and $thSU.Count -eq 1 -and $thSU[0].args.colors.cursor -match '^#[0-9a-f]{6}$' -and (Tool 'theme_get' @{ name = 'Agent Copy' }).data.terminal.cursor -eq '#ffcc66') $thS.text
    $thBg = (Tool 'theme_get' @{ name = 'Agent Copy' }).data.colors.window_bg
    $thX = Tool 'run_app_command' @{ command = 'themes.color.set'; args = @{ theme = 'Agent Copy'; colors = @{ text = $thBg } } }
    Check 'Themes: unlesbarer Text -> bad_args, nichts geaendert (#527)' ((Code $thX) -eq 'bad_args' -and (Tool 'theme_get' @{ name = 'Agent Copy' }).data.colors.text -ne $thBg) $thX.text
    $thF = Tool 'run_app_command' @{ command = 'themes.color.set'; args = @{ theme = 'One Dark'; colors = @{ cursor = '#ffcc66' } } }
    Check 'Themes: color.set an fremdem Theme -> forbidden (#527)' ((Code $thF) -eq 'forbidden') $thF.text
    $thN = Tool 'run_app_command' @{ command = 'themes.theme.rename'; args = @{ theme = 'Agent Copy'; name = "Agent$([char]0x202E)Copy" } }
    Check 'Themes: Name mit Bidi-Zeichen -> bad_args (#527)' ((Code $thN) -eq 'bad_args') $thN.text
    $thM = Tool 'run_app_command' @{ command = 'themes.theme.rename'; args = @{ theme = 'Agent Copy'; name = 'Agent Copy 2' } }
    Check 'Themes: rename benennt um, undo nennt den alten Namen (#527)' (-not $thM.err -and $thM.data.theme -eq 'Agent Copy 2' -and @($thM.data.undo)[0].args.name -eq 'Agent Copy') $thM.text
    $thD = Tool 'run_app_command' @{ command = 'themes.theme.delete'; args = @{ theme = 'Agent Copy 2' } }
    Check 'Themes: loeschen nie fuer Agenten (#527)' ((Code $thD) -eq 'forbidden' -and $thD.data.error.reason -eq 'never_for_agents') $thD.text

    Write-Host "== #554 Inhalt: Import, externe Kennung, Stapel, Klonen, Verknuepfung loesen, Zeiten, Verlauf, Lese-Kommandozeile" -ForegroundColor Cyan
    # Stufe hier: Verwalten, PAN ausdruecklich Verwalten (siehe oben); Schalter "Loeschen" aus.
    $tid = ((Tool 'get_project' @{ project = 'PAN' }).data.types | Where-Object name -eq 'Task').id
    $xf = Tool 'run_app_command' @{ command = 'tickets.field.create'; args = @{ type = $tid; name = 'Jira'; kind = 'external_id'; url_template = 'https://jira.example/browse/{id}' } }
    Check '#554 tickets.field.create kind external_id' (-not $xf.err -and $xf.data.field.kind -eq 'external_id') $xf.text
    Check '#554 url_template ohne https -> abgelehnt' ((Code (Tool 'run_app_command' @{ command = 'tickets.field.create'; args = @{ type = $tid; name = 'J2'; kind = 'external_id'; url_template = 'javascript:{id}' } })) -ne '')
    $im = Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'Alt importiert'; fields = @{ Area = 'import' }; status = 'Done'; created_at = '2024-03-01'; resolved_at = '2024-03-05T10:00'; sprint = 'Sprint 1'; external_id = 'OLD-559' }
    $imk = $im.data.ticket.key
    Check '#554 create_ticket: Status, Ursprungsdaten, externe Kennung mit Link' (-not $im.err -and $im.data.ticket.status -eq 'Done' -and $im.data.ticket.imported -eq $true -and $im.data.ticket.external_url -eq 'https://jira.example/browse/OLD-559') $im.text
    Check '#554 create_ticket: created_at in der Zukunft -> bad_args' ((Code (Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x'; fields = @{ Area = 'a' }; created_at = '2099-01-01' })) -eq 'bad_args')
    $dup = Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x'; fields = @{ Area = 'a' }; external_id = 'old-559' }
    Check '#554 externe Kennung doppelt -> conflict mit vorhandenem Schluessel' ((Code $dup) -eq 'conflict' -and $dup.data.error.details.existing -eq $imk) $dup.text
    Check '#554 Typ ohne Feld -> bad_args mit Hinweis' ((Tool 'create_ticket' @{ project = 'PAN'; type = 'Note'; title = 'x'; external_id = 'n1' }).text -like '*has no External ID field*')
    $sx = Tool 'search_tickets' @{ project = 'PAN'; query = 'external_id = "OLD-559"' }
    $sj = Tool 'search_tickets' @{ project = 'PAN'; query = 'Jira = OLD-559' }
    Check '#554 search_tickets ueber external_id und Feldnamen' ($sx.data.total -eq 1 -and $sj.data.total -eq 1 -and $sx.data.tickets[0].key -eq $imk) $sx.text
    $before = (Tool 'search_tickets' @{ project = 'PAN'; include_archived = $true }).data.total
    $bad = Tool 'create_tickets' @{ project = 'PAN'; items = @(@{ ref = 'a'; type = 'Task'; title = 'A'; fields = @{ Area = 'x' } }, @{ type = 'Task'; title = 'B'; fields = @{ Area = 'x' }; status = 'Gibt es nicht' }) }
    Check '#554 create_tickets: Fehler nennt Index, nichts angelegt' ((Code $bad) -eq 'not_found' -and $bad.data.error.details.index -eq 1 -and (Tool 'search_tickets' @{ project = 'PAN'; include_archived = $true }).data.total -eq $before) $bad.text
    $ok = Tool 'create_tickets' @{ project = 'PAN'; items = @(
        @{ ref = 'a'; type = 'Task'; title = 'Stapel A'; fields = @{ Area = 'x' }; comments = @(@{ body = 'alt'; original_author = 'Jane Doe'; original_date = '2024-01-02' }) },
        @{ ref = 'b'; type = 'Task'; title = 'Stapel B'; fields = @{ Area = 'x' }; external_id = 'OLD-560'; links = @(@{ to_ticket = 'a'; type = 'blocks' }) }) }
    $ka = $ok.data.tickets[0].key; $kb = $ok.data.tickets[1].key
    Check '#554 create_tickets: Schluessel in Reihenfolge, ref' (-not $ok.err -and $ok.data.tickets.Count -eq 2 -and $ok.data.tickets[1].ref -eq 'b') $ok.text
    $ga = (Tool 'get_ticket' @{ ticket = $ka }).data
    Check '#554 Kommentar mit Originalautor und -datum' ($ga.comments[0].original_author -eq 'Jane Doe' -and $ga.comments[0].original_date -like '2024-01-02*') ($ga.comments | ConvertTo-Json -Compress -Depth 4)
    Check '#554 add_comment: Autor mit Bidi-Zeichen -> bad_args' ((Code (Tool 'add_comment' @{ ticket = $ka; body = 'x'; original_author = "a$([char]0x202E)b" })) -eq 'bad_args')
    $up = Tool 'update_ticket' @{ ticket = $kb; rank_before = $ka; sprint = 'backlog' }
    Check '#554 update_ticket: Rang, Sprint' (-not $up.err) $up.text
    $cl = Tool 'clone_ticket' @{ ticket = $kb; with_links = $true; with_comments = $true }
    Check '#554 clone_ticket: ohne externe Kennung, mit Verknuepfungen' (-not $cl.err -and $null -eq $cl.data.ticket.external_id -and @((Tool 'get_ticket' @{ ticket = $cl.data.ticket.key }).data.links).Count -ge 1) $cl.text
    $lid = (@((Tool 'get_ticket' @{ ticket = $kb }).data.links) | Where-Object kind -eq 'ticket' | Select-Object -First 1).id
    $ul = Tool 'unlink_ticket' @{ ticket = $kb; link = $lid }
    Check '#554 unlink_ticket mit undo' (-not $ul.err -and $ul.data.undo.tool -eq 'link_ticket') $ul.text
    if (-not $ul.err) { $ur = Tool $ul.data.undo.tool $ul.data.undo.arguments; Check '#554 unlink_ticket: undo stellt wieder her' (-not $ur.err) $ur.text }
    $te = Tool 'log_time' @{ ticket = $ka; duration = '1h' }
    $ue = Tool 'update_time_entry' @{ entry = $te.data.entry.id; duration = '30m' }
    Check '#554 update_time_entry: eigener Eintrag' (-not $ue.err -and $ue.data.entry.minutes -eq 30 -and $ue.data.entry.origin -eq 'agent') $ue.text
    Check '#554 update_time_entry: unbekannt -> not_found' ((Code (Tool 'update_time_entry' @{ entry = 987654; duration = '1m' })) -eq 'not_found')
    Check '#554 delete_time_entry ohne Schalter -> forbidden' ((Code (Tool 'delete_time_entry' @{ entry = $te.data.entry.id })) -eq 'forbidden')
    $hp = Tool 'get_ticket' @{ ticket = $imk; history = $true; history_limit = 2 }
    Check '#554 get_ticket: Verlauf seitenweise mit Quelle import' (-not $hp.err -and $hp.data.history_paged.page -eq 1 -and $hp.data.history_paged.total -ge 2 -and @((Tool 'get_ticket' @{ ticket = $imk; history = $true }).data.history_paged.entries | Where-Object source -eq 'import').Count -eq 1) $hp.text
    Check '#554 restore_ticket: nicht im Papierkorb -> bad_args' ((Code (Tool 'restore_ticket' @{ ticket = $ka })) -eq 'bad_args')
    # Lese-Kommandozeile (I17): stdout JSON, Fehler auf stderr, Exit-Codes
    $cliRun = {
      param([string]$argline)
      $psi = New-Object System.Diagnostics.ProcessStartInfo
      $psi.FileName = "$dir\paneldeck.exe"; $psi.Arguments = $argline
      $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
      $psi.StandardOutputEncoding = [Text.Encoding]::UTF8; $psi.StandardErrorEncoding = [Text.Encoding]::UTF8
      $p = [System.Diagnostics.Process]::Start($psi)
      $o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
      if (-not $p.WaitForExit(20000)) { $p.Kill(); return [pscustomobject]@{ code = -1; out = ''; err = 'TIMEOUT' } }
      [pscustomobject]@{ code = $p.ExitCode; out = $o.Result; err = $e.Result }
    }
    $cg = & $cliRun "tickets get $imk --history --json"
    $cgj = $null; try { $cgj = $cg.out | ConvertFrom-Json } catch {}
    Check '#554 CLI tickets get: JSON auf stdout, Exit 0' ($cg.code -eq 0 -and $cgj.key -eq $imk -and $null -ne $cgj.history_paged -and $cg.out -notmatch [char]27) "$($cg.code) $($cg.err)"
    $cs = & $cliRun 'tickets search --project PAN --query "external_id = OLD-560"'
    $csj = $null; try { $csj = $cs.out | ConvertFrom-Json } catch {}
    Check '#554 CLI tickets search mit query' ($cs.code -eq 0 -and $csj.total -eq 1) "$($cs.code) $($cs.err)"
    $cn = & $cliRun 'tickets get PAN-99999'
    Check '#554 CLI: Fehler auf stderr, stdout leer, Exit 1' ($cn.code -eq 1 -and $cn.out.Trim() -eq '' -and $cn.err -like '*not_found*') "$($cn.code) $($cn.err)"
    $cu = & $cliRun 'tickets delete PAN-1'
    Check '#554 CLI: unbekannter Befehl -> Exit 2' ($cu.code -eq 2 -and $cu.out.Trim() -eq '') "$($cu.code) $($cu.err)"
    $outF = "$work\cli-export.json"; Set-Content -LiteralPath $outF -Value 'keep' -Encoding ASCII
    $ce = & $cliRun "tickets export --project PAN --out `"$outF`""
    Check '#554 CLI export: vorhandene Datei nicht ueberschrieben' ($ce.code -eq 1 -and $ce.err -like '*exists*' -and (Get-Content -LiteralPath $outF -Raw).Trim() -eq 'keep') "$($ce.code) $($ce.err)"
    $ce2 = & $cliRun "tickets export --project PAN --out `"$outF`" --force"
    Check '#554 CLI export --force schreibt' ($ce2.code -eq 0 -and (Get-Content -LiteralPath $outF -Raw).Trim() -ne 'keep') "$($ce2.code) $($ce2.err)"
    # Export (Teil A, export_project; die Kommandozeile haengt alle Seiten an) mit der Import-Herkunft wie get_ticket (Fund 9).
    $cej = $null; try { $cej = [IO.File]::ReadAllText($outF) | ConvertFrom-Json } catch {}
    $ceI = @($cej.tickets | Where-Object { $_.key -eq $imk }) | Select-Object -First 1
    $ceA = @($cej.tickets | Where-Object { $_.key -eq $ka }) | Select-Object -First 1
    Check '#554 CLI export: Import-Herkunft und Originalautor, ohne page/next_page' ($null -ne $cej -and $null -ne $cej.schema -and $null -ne $ceI -and $null -ne $ceA -and $ceI.imported -eq $true -and $ceI.external_id -eq 'OLD-559' -and $ceI.resolved_at -like '2024-03-05*' -and $ceA.comments[0].original_author -eq 'Jane Doe' -and $cej.PSObject.Properties.Name -notcontains 'next_page') "$(@($cej.tickets).Count) $($ce2.err)"
    # Gespeicherter Filter (Teil A: „Smoke offen“ = statusCategory != done) mit query: $ka ist offen, $imk erledigt.
    $cf = & $cliRun "tickets search --project PAN --filter `"Smoke offen`" --query `"key = $ka`""
    $cfj = $null; try { $cfj = $cf.out | ConvertFrom-Json } catch {}
    $cf2 = & $cliRun "tickets search --project PAN --filter `"Smoke offen`" --query `"key = $imk`""
    $cf2j = $null; try { $cf2j = $cf2.out | ConvertFrom-Json } catch {}
    Check '#554 CLI tickets search --filter mit query' ($cf.code -eq 0 -and $cfj.total -eq 1 -and $cfj.filter.name -eq 'Smoke offen' -and $cf2.code -eq 0 -and $cf2j.total -eq 0) "$($cf.code) $($cf.err) $($cf2.err)"
    $ch = & $cliRun 'tickets --help --lang de'
    Check '#554 CLI --help deutsch' ($ch.code -eq 0 -and $ch.out -like '*Aufruf*') "$($ch.code) $($ch.err)"

    Write-Host "== Aufgaben-Werkzeuge: Expertenmodus, Stufe Nur lesen" -ForegroundColor Cyan
    Set-Level 'Read'
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    Check 'Expert + Nur lesen: Ticket-Lesewerkzeuge ja, schreibende nein' ($names -contains 'get_ticket' -and $names -contains 'search_tickets' -and $names -notcontains 'create_ticket' -and $names -notcontains 'link_terminal')
    Check 'Expert + Nur lesen: create_ticket verboten' ((Code (Tool 'create_ticket' @{ project = 'PAN'; type = 'Task'; title = 'x' })) -eq 'forbidden')
    Check 'Expert + Nur lesen: get_ticket liest' ((Tool 'get_ticket' @{ ticket = 'PAN-1' }).data.key -eq 'PAN-1')
    # Der Struktur-Block (#554 A) legt in PAN den geplanten „Smoke-Sprint“ an: nur den aktiven Sprint zaehlen.
    $lsR = Tool 'list_sprints' @{ project = 'PAN'; state = 'active' }
    Check 'Expert + Nur lesen: list_sprints, list_versions und query lesen' ($names -contains 'list_sprints' -and $names -contains 'get_sprint' -and $names -contains 'list_versions' -and $lsR.data.total -eq 1 -and $lsR.data.sprints[0].name -eq 'Sprint 1' -and (Tool 'search_tickets' @{ query = 'type = Task' }).data.total -ge 1) $lsR.text
    Check 'Expert + Nur lesen: get_sprint und list_versions lesen' ((Tool 'get_sprint' @{ project = 'PAN'; sprint = 'Sprint 1' }).data.sprint.state -eq 'active' -and (Tool 'list_versions' @{ project = 'PAN' }).data.versions_total -ge 1)
    Write-Host "== Wartung: maintenance_report, Archiv, busy (#308)" -ForegroundColor Cyan
    # Zweites Projekt MNT mit bekannten Problemen: MNT-1 nie begonnen und alt (ignoriert), MNT-2 in Arbeit und alt, MNT-3/MNT-4
    # fast gleiche Titel, MNT-5 archiviert (taucht nirgends auf), MNT-6 mit geloeschtem Eltern-Ticket.
    $seedM = @'
import sqlite3, sys, datetime
c = sqlite3.connect(sys.argv[1])
fresh = datetime.datetime.now().strftime('%Y-%m-%dT%H:%M:%S')
old = '2024-01-01T10:00:00'
c.execute("INSERT INTO projects (key,name,description,color,work_dir,use_sprints,use_versions,next_number,position,created_at) VALUES ('MNT','Maint','','#335577','',0,0,7,2,?)", (fresh,))
pid = c.execute("SELECT id FROM projects WHERE key='MNT'").fetchone()[0]
st = {}
for i, (n, cat) in enumerate([('To Do', 'todo'), ('In Progress', 'progress'), ('Done', 'done')]):
    c.execute("INSERT INTO statuses (project_id,name,color,category,position) VALUES (?,?,?,?,?)", (pid, n, '#888888', cat, i))
    st[cat] = c.execute('SELECT last_insert_rowid()').fetchone()[0]
c.execute("INSERT INTO ticket_types (project_id,name,color,workflow,system,position) VALUES (?,?,?,1,0,0)", (pid, 'Task', '#3366cc'))
tt = c.execute('SELECT last_insert_rowid()').fetchone()[0]
for i, cat in enumerate(['todo', 'progress', 'done']):
    c.execute("INSERT INTO type_statuses (type_id,status_id,position) VALUES (?,?,?)", (tt, st[cat], i))
c.execute("INSERT INTO work_kinds (project_id,name,position) VALUES (?,?,0)", (pid, 'Development'))
rows = [(1, 'Write the onboarding guide', 'todo', old, 0), (2, 'Refactor the session store', 'progress', old, 0),
        (3, 'Login fails on Safari', 'todo', fresh, 0), (4, 'Login fails in Safari', 'todo', fresh, 0),
        (5, 'Archived old item', 'todo', old, 1), (6, 'Child without parent', 'todo', fresh, 0)]
for n, title, cat, upd, arch in rows:
    c.execute("INSERT INTO tickets (project_id,number,type_id,title,status_id,rank,created_at,updated_at,archived) VALUES (?,?,?,?,?,?,?,?,?)", (pid, n, tt, title, st[cat], n, old, upd, arch))
c.execute('PRAGMA foreign_keys=OFF')
c.execute("UPDATE tickets SET parent_id = 99999 WHERE project_id = ? AND number = 6", (pid,))
c.execute("INSERT INTO maintenance_ignored (project_id, finding, ignored_at) VALUES (?, 'stale_new:MNT-1', ?)", (pid, fresh))
c.execute("INSERT INTO maintenance_settings (project_id, wont_do_status_id) VALUES (?, ?)", (pid, st['done']))
c.commit()
c.close()
'@
    $seedMFile = "$work\seed-maint.py"; [IO.File]::WriteAllText($seedMFile, $seedM, (New-Object Text.UTF8Encoding $false))
    $script:prestart = { $env:PYTHONUTF8 = '1'; & python -I $seedMFile "$data\paneldeck.db"; if ($LASTEXITCODE -ne 0) { throw 'seed-maint.py fehlgeschlagen' } }
    Set-Level 'Read'
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    Check 'Wartung: maintenance_report ab Stufe Nur lesen in tools/list' ($names -contains 'maintenance_report')
    $mr = Tool 'maintenance_report' @{ project = 'MNT'; category = 'tickets' }
    $mids = @($mr.data.findings | ForEach-Object id | Sort-Object)
    Check 'maintenance_report: Ticket-Befunde wie erwartet (ignorierter fehlt)' (-not $mr.err -and $mr.data.total -eq 3 -and ($mids -join ',') -eq 'orphaned_subtask:MNT-6,possible_duplicate:MNT-3:MNT-4,stale_in_progress:MNT-2' -and $mr.data.ignored_hidden -eq 1 -and $mr.data.truncated -eq $false) "$($mids -join ',') total=$($mr.data.total) hidden=$($mr.data.ignored_hidden)"
    $dup = $mr.data.findings | Where-Object kind -eq 'possible_duplicate'
    Check 'maintenance_report: Duplikat mit Partner, Schwere und Kategorie' ($dup.ticket -eq 'MNT-3' -and $dup.other_ticket -eq 'MNT-4' -and $dup.severity -eq 'hint' -and $dup.category -eq 'tickets' -and $mr.data.counts.tickets -eq 3)
    Check 'maintenance_report: archiviertes Ticket taucht nicht auf' (@($mr.data.findings | Where-Object { $_.ticket -eq 'MNT-5' }).Count -eq 0)
    $mi = Tool 'maintenance_report' @{ project = 'MNT'; category = 'tickets'; include_ignored = $true }
    Check 'maintenance_report: include_ignored zeigt den ignorierten Befund' ($mi.data.total -eq 4 -and @($mi.data.findings | Where-Object { $_.id -eq 'stale_new:MNT-1' -and $_.ignored }).Count -eq 1) "total=$($mi.data.total)"
    $ml = Tool 'maintenance_report' @{ project = 'MNT'; category = 'tickets'; limit = 1 }
    Check 'maintenance_report: limit kuerzt mit truncated und total' ($ml.data.returned -eq 1 -and $ml.data.truncated -eq $true -and $ml.data.total -eq 3)
    $me = Tool 'maintenance_report' @{ project = 'MNT'; category = 'tickets'; severity = 'error' }
    Check 'maintenance_report: Filter Schwere (error = verwaiste Unteraufgabe)' ($me.data.total -eq 1 -and $me.data.findings[0].kind -eq 'orphaned_subtask')
    $ma = Tool 'maintenance_report' @{ project = 'MNT' }
    Check 'maintenance_report: ohne Filter alle Kategorien, hoechstens 200' (-not $ma.err -and $ma.data.total -ge 3 -and $ma.data.returned -le 200 -and $null -ne $ma.data.counts.database -and $null -ne $ma.data.counts.configuration)
    Check 'maintenance_report: System-Projekt TODO -> forbidden' ((Code (Tool 'maintenance_report' @{ project = 'TODO' })) -eq 'forbidden')
    Check 'maintenance_report: unbekannte Kategorie -> bad_args' ((Code (Tool 'maintenance_report' @{ project = 'MNT'; category = 'nope' })) -eq 'bad_args')
    $sa = Tool 'search_tickets' @{ project = 'MNT' }
    $sb = Tool 'search_tickets' @{ project = 'MNT'; include_archived = $true }
    Check 'search_tickets: archivierte nur mit include_archived, Feld archived' ($sa.data.total -eq 5 -and $sb.data.total -eq 6 -and @($sb.data.tickets | Where-Object { $_.key -eq 'MNT-5' -and $_.archived -eq $true }).Count -eq 1 -and @($sa.data.tickets | Where-Object { $_.archived -eq $false }).Count -eq 5) "ohne=$($sa.data.total) mit=$($sb.data.total)"
    Check 'search_tickets: query archived = true' ((Tool 'search_tickets' @{ project = 'MNT'; query = 'archived = true' }).data.total -eq 1)
    Check 'get_ticket: Feld archived' ((Tool 'get_ticket' @{ ticket = 'MNT-5' }).data.archived -eq $true)

    # Schreibsperre der Wartung: PANELDECK_TEST_MAINT_BUSY=1 haelt sie dauerhaft (nur in der Umgebung dieses Hub-Starts)
    $env:PANELDECK_TEST_MAINT_BUSY = '1'
    try { Set-Level 'Control' } finally { Remove-Item Env:PANELDECK_TEST_MAINT_BUSY -ErrorAction SilentlyContinue }
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $bz = Tool 'create_ticket' @{ project = 'MNT'; type = 'Task'; title = 'waehrend der Wartung' }
    Check 'Wartung schreibt: create_ticket -> busy mit retry_after_ms' ((Code $bz) -eq 'busy' -and $bz.data.error.details.retry_after_ms -eq 2000) $bz.text
    Check 'Wartung schreibt: add_comment -> busy' ((Code (Tool 'add_comment' @{ ticket = 'MNT-3'; body = 'x' })) -eq 'busy')
    Check 'Wartung schreibt: Lesen geht weiter (get_ticket, maintenance_report)' (-not (Tool 'get_ticket' @{ ticket = 'MNT-3' }).err -and -not (Tool 'maintenance_report' @{ project = 'MNT'; category = 'tickets' }).err)
    Check 'Wartung schreibt: nichts angelegt' ((Tool 'search_tickets' @{ project = 'MNT'; include_archived = $true }).data.total -eq 6)
  }

  Write-Host "== Systemprompt (initialize -> instructions)" -ForegroundColor Cyan
  Set-Level 'Read'
  $i = Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } }
  $ins = [string]$i.result.instructions
  Check 'initialize: instructions nennt whoami und die Stufe Nur lesen, ohne Werkzeugliste (#453)' ($ins -match 'whoami' -and $ins -match 'Your level: Read only' -and -not $ins.Contains('- `list_sessions` (') -and -not $ins.Contains('- `send_text` (') -and $ins.Length -le 2048) ($ins.Substring(0, [Math]::Min(200, $ins.Length)))
  $tl = Rpc 'tools/list'; $tn = @($tl.result.tools | ForEach-Object name)
  Check 'tools/list (Nur lesen): list_sessions ja, send_text nein' ($tn -contains 'list_sessions' -and $tn -notcontains 'send_text')
  $ver = [string]$i.result.serverInfo.version
  $spFile = "$data\system-prompt.md"
  [IO.File]::WriteAllText($spFile, 'Eigener Prompt {{version}} / {{level}} / {{gibtsnicht}}', (New-Object Text.UTF8Encoding $true))
  try { $script:bridge.StandardInput.Close(); [void]$script:bridge.WaitForExit(2000) } catch {}
  if (-not $script:bridge.HasExited) { $script:bridge.Kill() }
  Start-Bridge
  $i2 = Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } }
  Check 'initialize: eigene system-prompt.md (mit BOM) gerendert, unbekannter Platzhalter bleibt' ([string]$i2.result.instructions -eq "Eigener Prompt $ver / Read only / {{gibtsnicht}}") ([string]$i2.result.instructions)
  Remove-Item -LiteralPath $spFile -ErrorAction SilentlyContinue

  Write-Host "== Kommandozeile: --version, --help, Fehler, Datenordner, Profile, PANELDECK_DATA" -ForegroundColor Cyan
  $script:prestart = $null
  # Ausgabe ueber umgeleitete Pipes (die GUI-.exe schreibt dann dorthin statt in eine Konsole oder ein Meldungsfenster).
  function Run-Exe([string]$argline, $envs = @{}) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "$dir\paneldeck.exe"; $psi.Arguments = $argline
    $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true; $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
    $psi.StandardOutputEncoding = [Text.Encoding]::UTF8; $psi.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($k in $envs.Keys) { $psi.EnvironmentVariables[$k] = $envs[$k] }
    $p = [System.Diagnostics.Process]::Start($psi)
    $o = $p.StandardOutput.ReadToEndAsync(); $e = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(20000)) { $p.Kill(); return [pscustomobject]@{ code = -1; out = ''; err = 'TIMEOUT' } }
    [pscustomobject]@{ code = $p.ExitCode; out = $o.Result; err = $e.Result }
  }
  # Weitere Hub-Instanz (minimiert) mit eigenen Argumenten; wartet auf ipc.json im erwarteten Datenordner.
  function Start-ExtraHub([string]$argline, [string]$dataDir) {
    Remove-Item -LiteralPath "$dataDir\ipc.json" -ErrorAction SilentlyContinue
    $h = if ($argline) { Start-Process "$dir\paneldeck.exe" -ArgumentList $argline -PassThru -WindowStyle Minimized } else { Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle Minimized }
    $script:extra += $h
    $t0 = Get-Date
    while (-not (Test-Path "$dataDir\ipc.json") -and ((Get-Date) - $t0).TotalSeconds -lt 20) { Start-Sleep -Milliseconds 200 }
    Start-Sleep 2
    $h
  }
  # Eine Bruecke mit Argumenten/Umgebung starten, list_sessions aufrufen und den Fehlercode liefern
  # (Stufe Aus: 'mcp_disabled' = der richtige Hub wurde erreicht; 'hub_not_running' = keiner gefunden).
  function Probe-Bridge([string]$argline, $envs = @{}) {
    $keep = $script:bridge
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "$dir\paneldeck.exe"; $psi.Arguments = $argline
    $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
    $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
    foreach ($k in $envs.Keys) { $psi.EnvironmentVariables[$k] = $envs[$k] }
    $script:bridge = [System.Diagnostics.Process]::Start($psi); $script:rpc = 0
    try {
      [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
      $r = Tool 'list_sessions'
      [pscustomobject]@{ code = (Code $r); text = $r.text }
    } finally {
      try { $script:bridge.StandardInput.Close(); [void]$script:bridge.WaitForExit(3000) } catch {}
      if (-not $script:bridge.HasExited) { $script:bridge.Kill() }
      $script:bridge = $keep; $script:rpc = 0
    }
  }

  $v = Run-Exe '--version'
  Check '--version: Exit-Code 0 und Versionsnummer' ($v.code -eq 0 -and $v.out -match '^Paneldeck \d+\.\d+\.\d+') "$($v.code) $($v.out)"
  $hl = Run-Exe '--help'
  Check '--help: Exit-Code 0, englisch, alle Optionen' ($hl.code -eq 0 -and $hl.out -match 'Usage:' -and $hl.out -match '--data-dir' -and $hl.out -match '--profile' -and $hl.out -match 'PANELDECK_DATA' -and $hl.out -match '--reset-settings') "$($hl.code)"
  $hd = Run-Exe '-? --lang de'
  Check '-? --lang de: deutsche Hilfe mit Umlauten (UTF-8)' ($hd.code -eq 0 -and $hd.out -match 'Aufruf:' -and $hd.out -match ('Einstellungen zur' + [char]0xFC + 'cksetzen')) "$($hd.code)"
  $u = Run-Exe '--gibts-nicht'
  Check 'unbekannte Option: Exit-Code 2, Meldung auf stderr' ($u.code -eq 2 -and $u.err -match '--gibts-nicht' -and $u.err -match '--help') "$($u.code) $($u.err)"
  Check 'fehlender Wert: Exit-Code 2' ((Run-Exe '--data-dir').code -eq 2)
  Check 'ungueltiger Profilname: Exit-Code 2' ((Run-Exe '--profile "a b"').code -eq 2)
  Check '--lang xx: Exit-Code 2' ((Run-Exe '--lang xx').code -eq 2)
  Check 'mcp mit Start-Option: Exit-Code 2' ((Run-Exe 'mcp --tray').code -eq 2)
  [IO.File]::WriteAllText("$work\blocker", 'x')
  $bad = Run-Exe "--data-dir `"$work\blocker\sub`""
  Check 'unbrauchbares --data-dir: Exit-Code 1, Ordner in der Meldung (kein Rueckfall)' ($bad.code -eq 1 -and $bad.err -match 'blocker') "$($bad.code) $($bad.err)"
  $bb = Run-Exe "--data-dir `"$work\bb`" --backup-dir `"$work\blocker\bk`""
  Check 'unbrauchbares --backup-dir: Exit-Code 1' ($bb.code -eq 1 -and $bb.err -match 'backup') "$($bb.code) $($bb.err)"
  $ue = Run-Exe '--gibts-nicht --lang de'
  Check 'Fehlermeldung beachtet --lang trotz Fehler' ($ue.code -eq 2 -and $ue.err -match 'Unbekannte Option') $ue.err
  $me = Run-Exe 'mcp --tray'
  Check 'mcp-Fehler nur auf stderr (stdout bleibt leer)' ($me.code -eq 2 -and $me.out -eq '' -and $me.err -match '--tray') "$($me.out)|$($me.err)"
  # #460 Teil 4: Werkzeug-Profil der Bruecke (mcp --tools) – nur ein Filter von tools/list, keine Grenze
  $tw = Run-Exe '--tools core'
  Check '--tools ohne mcp: Exit-Code 2 (#460)' ($tw.code -eq 2 -and $tw.err -match '--tools') "$($tw.code) $($tw.err)"
  $tn = Run-Exe 'mcp --tools core,gibts_nicht'
  Check 'mcp --tools mit unbekanntem Werkzeug: Exit-Code 2, nennt es (#460)' ($tn.code -eq 2 -and $tn.err -match 'gibts_nicht' -and $tn.out -eq '') "$($tn.code) $($tn.err)"
  $keepB = $script:bridge
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = "$dir\paneldeck.exe"; $psi.Arguments = 'mcp --tools core'
  $psi.RedirectStandardInput = $true; $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true; $psi.StandardOutputEncoding = [Text.Encoding]::UTF8
  $script:bridge = [System.Diagnostics.Process]::Start($psi); $script:rpc = 0
  try {
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $core = @('overview', 'whoami', 'list_sessions', 'get_session', 'read_terminal', 'wait_for_status', 'wait_for_output', 'send_text', 'send_keys', 'run_command', 'queue_prompt', 'create_session', 'find_tool', 'help')
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    Check 'mcp --tools core: tools/list nur mit Werkzeugen aus core (#460)' ($names.Count -ge 3 -and ($names -contains 'whoami') -and -not ($names | Where-Object { $core -notcontains $_ })) ($names -join ',')
    $hid = Tool 'list_todos'
    Check 'mcp --tools core: ausgeblendetes Werkzeug ist trotzdem aufrufbar (kein unknown_tool) (#460)' ($hid.data.error.reason -ne 'unknown_tool') $hid.text
  } finally {
    try { $script:bridge.StandardInput.Close(); [void]$script:bridge.WaitForExit(3000) } catch {}
    if (-not $script:bridge.HasExited) { $script:bridge.Kill() }
    $script:bridge = $keepB; $script:rpc = 0
  }

  # Standard-Hub (Stufe Aus) + Hub mit --data-dir + Hub mit --profile p1 + Hub mit PANELDECK_DATA, alle gleichzeitig
  Set-Level 'Off'
  $dd = "$work\dd"
  [void](Start-ExtraHub "--data-dir `"$dd`"" $dd)
  Check 'Hub mit --data-dir legt ipc.json im angegebenen Ordner an' (Test-Path "$dd\ipc.json")
  Check 'mcp --data-dir findet diesen Hub' ((Probe-Bridge "mcp --data-dir `"$dd`"").code -eq 'mcp_disabled')
  Check 'PANELDECK_HUB_DATA (Terminal eines Hubs) findet diesen Hub' ((Probe-Bridge 'mcp' @{ PANELDECK_HUB_DATA = $dd; PANELDECK_HUB_BASE = $dd }).code -eq 'mcp_disabled')
  $hpq = Probe-Bridge 'mcp --profile q' @{ PANELDECK_HUB_DATA = $dd; PANELDECK_HUB_BASE = $dd }
  Check 'mcp --profile im Hub-Terminal: Profil unter der Basis dieses Hubs' ($hpq.code -eq 'hub_not_running' -and $hpq.text -match [regex]::Escape("$dd\profiles\q")) $hpq.text
  $nf = Probe-Bridge "mcp --data-dir `"$work\leer`""
  Check 'mcp mit leerem Ordner: hub_not_running nennt den Ordner' ($nf.code -eq 'hub_not_running' -and $nf.text -match [regex]::Escape("$work\leer")) $nf.text
  # #554 Lese-Kommandozeile: Stufe Aus -> mcp_disabled, kein Hub -> hub_not_running; stdout leer, Exit 1
  $tko = Run-Exe "tickets get PAN-1 --data-dir `"$dd`""
  Check '#554 CLI tickets bei Stufe Aus -> mcp_disabled auf stderr, Exit 1' ($tko.code -eq 1 -and $tko.out.Trim() -eq '' -and $tko.err -like '*mcp_disabled*') "$($tko.code) $($tko.err)"
  $tkn = Run-Exe "tickets get PAN-1 --data-dir `"$work\leer`""
  Check '#554 CLI tickets ohne Hub -> hub_not_running auf stderr, Exit 1' ($tkn.code -eq 1 -and $tkn.out.Trim() -eq '' -and $tkn.err -like '*hub_not_running*') "$($tkn.code) $($tkn.err)"
  $p1 = "$data\profiles\p1"
  $hp = Start-ExtraHub '--profile p1' $p1
  Check 'Hub mit --profile p1 laeuft parallel zum Standard-Hub' ((Test-Path "$p1\ipc.json") -and -not $hp.HasExited -and -not $script:hub.HasExited)
  $port0 = ([IO.File]::ReadAllText("$data\ipc.json") | ConvertFrom-Json).port; $port1 = ([IO.File]::ReadAllText("$p1\ipc.json") | ConvertFrom-Json).port
  Check 'Standard-Hub und Profil-Hub haben verschiedene Ports' ($port0 -and $port1 -and $port0 -ne $port1) "$port0 / $port1"
  Check 'mcp --profile p1 findet den Profil-Hub' ((Probe-Bridge 'mcp --profile p1').code -eq 'mcp_disabled')
  Check 'mcp ohne Angabe findet weiter den Standard-Hub' ((Code (Tool 'list_sessions')) -eq 'mcp_disabled')
  $ed = "$work\envdata"
  $env:PANELDECK_DATA = $ed
  try { [void](Start-ExtraHub '' $ed) } finally { Remove-Item Env:PANELDECK_DATA -ErrorAction SilentlyContinue }
  Check 'PANELDECK_DATA: Hub nutzt den Ordner aus der Umgebung' (Test-Path "$ed\ipc.json")
  Check 'PANELDECK_DATA: mcp findet diesen Hub' ((Probe-Bridge 'mcp' @{ PANELDECK_DATA = $ed }).code -eq 'mcp_disabled')
  Check '--data-dir schlaegt PANELDECK_DATA' ((Probe-Bridge "mcp --data-dir `"$work\leer`"" @{ PANELDECK_DATA = $ed }).code -eq 'hub_not_running')

  # --reset-settings: settings.json wird gesichert, Standardwerte, Zustand bleibt
  $rs = "$work\rs"; New-Item -ItemType Directory -Force $rs | Out-Null
  [IO.File]::WriteAllText("$rs\settings.json", '{"language":"De","mcp_level":"Read"}', (New-Object Text.UTF8Encoding $false))
  [IO.File]::WriteAllText("$rs\state.json", '{}', (New-Object Text.UTF8Encoding $false))
  [void](Start-ExtraHub "--data-dir `"$rs`" --reset-settings --no-tray" $rs)
  $bak = @(Get-ChildItem -LiteralPath $rs -Filter 'settings.json.bak-*')
  Check '--reset-settings: Sicherung settings.json.bak-<Zeit> mit altem Inhalt' ($bak.Count -eq 1 -and $bak[0].Name -match '^settings\.json\.bak-\d{8}-\d{6}$' -and ([IO.File]::ReadAllText($bak[0].FullName) -match 'Read')) (($bak | ForEach-Object Name) -join ',')
  Check '--reset-settings: state.json bleibt' (Test-Path "$rs\state.json")
  Check '--reset-settings bei laufendem Hub: Exit-Code 1' ((Run-Exe "--data-dir `"$rs`" --reset-settings").code -eq 1)
  foreach ($h in $script:extra) { if (-not $h.HasExited) { $h.Kill() } }
  Start-Sleep -Milliseconds 800
  $after = if (Test-Path "$rs\settings.json") { [IO.File]::ReadAllText("$rs\settings.json") } else { '' }
  Check '--reset-settings: keine alte Stufe in settings.json' ($after -notmatch '"mcp_level":\s*"Read"') $after

  Write-Host "== Agenten-Schnittstelle, Welle 2 (#461): Ereignisse, Neustart, Fragen, eigene Sitzungen, Prozess-Vorlagen, Hands-off" -ForegroundColor Cyan
  Stop-Hub
  $prev461 = [IO.File]::ReadAllText("$data\state.json")
  $prevSet461 = [IO.File]::ReadAllText("$data\settings.json")
  $prevProc461 = if (Test-Path "$data\processes.json") { [IO.File]::ReadAllText("$data\processes.json") } else { $null }
  $u8n = New-Object Text.UTF8Encoding $false
  $st = [ordered]@{
    sessions = @(
      [ordered]@{ id = 910; name = 'W2-Gesperrt'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; hands_off = $true },
      [ordered]@{ id = 911; name = 'W2-Nutzer'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1 })
    next_id = 912; projects = @([ordered]@{ id = 1; name = 'Standard' }); active_project = 1
  }
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), $u8n)
  $pt = '{"processes":[],"templates":[{"name":"w2-frei","for_agents":true,"process":{"id":0,"name":"w2-frei","command":"echo w2-bereit; Start-Sleep 60","shell":"powershell","ready_pattern":"w2-bereit"}},{"name":"w2-gesperrt","process":{"id":0,"name":"w2-gesperrt","command":"echo nie"}}]}'
  [IO.File]::WriteAllText("$data\processes.json", $pt, $u8n)
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 4
  $n461 = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  $w461 = @('get_events', 'ack_restart', 'restore_report', 'ask_user', 'restart_session', 'claude_action', 'set_session_meta', 'read_claude_transcript', 'create_process')
  Check 'tools/list: die neun Werkzeuge der Welle 2 (#461)' (@($w461 | Where-Object { $n461 -notcontains $_ }).Count -eq 0) ($n461 -join ',')
  # Neustart-Bericht und boot_id
  $rr = Tool 'restore_report'
  Check 'restore_report: boot_id, voriger Start, Sitzungen wiederhergestellt, kein Terminaltext (#461)' (-not $rr.err -and $rr.data.boot_id -match '^[0-9a-f]{8}$' -and @($rr.data.sessions | Where-Object { $_.session -eq 911 -and $_.restored }).Count -eq 1) $rr.text
  $bw = Tool 'rename_session' @{ session = 911; name = 'nie'; boot_id = '00000000' }
  Check 'boot_id eines anderen Starts: restarted, nichts geaendert (#461)' ((Code $bw) -eq 'restarted' -and @((Tool 'list_sessions').data.sessions | Where-Object { $_.name -eq 'nie' }).Count -eq 0) $bw.text
  $ak = Tool 'ack_restart'
  Check 'ack_restart: acknowledged, derselbe Bericht (#461)' (-not $ak.err -and $ak.data.acknowledged -eq $true -and $ak.data.boot_id -eq $rr.data.boot_id) $ak.text
  # Ereignisse
  $e0 = Tool 'get_events'
  Check 'get_events ohne cursor: keine Ereignisse, next_cursor (#461)' (-not $e0.err -and @($e0.data.events).Count -eq 0 -and "$($e0.data.next_cursor)" -ne '') $e0.text
  $cs461 = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'w2-geheimname' }; $ow461 = $cs461.data.id
  $e1 = Tool 'get_events' @{ cursor = $e0.data.next_cursor; wait_secs = 5 }
  Check 'get_events: neue Sitzung mit Kennung, ohne Namen (#461)' (-not $e1.err -and @($e1.data.events | Where-Object { $_.session -eq $ow461 }).Count -ge 1 -and $e1.text -notmatch 'w2-geheimname') $e1.text
  Check 'get_events: Cursor aus anderem Start bzw. Unsinn -> bad_args (#461)' ((Code (Tool 'get_events' @{ cursor = 'xyz' })) -eq 'bad_args')
  # Hands-off: lesen ja, schreiben nie
  Start-Sleep 3
  Check 'Hands-off: read_terminal bleibt, hands_off gemeldet (#461)' (-not (Tool 'read_terminal' @{ session = 910; lines = 3 }).err -and (Tool 'get_session' @{ session = 910 }).text -match 'hands_off')
  foreach ($c in @(@('send_text', @{ session = 910; text = 'x' }), @('send_keys', @{ session = 910; keys = @('esc') }), @('run_command', @{ session = 910; command = 'echo x' }), @('rename_session', @{ session = 910; name = 'x' }), @('close_session', @{ session = 910 }), @('restart_session', @{ session = 910 }), @('set_session_meta', @{ session = 910; notes = 'x' }), @('claude_action', @{ session = 910; action = 'interrupt' }), @('request_ownership', @{ session = 910; timeout_secs = 1 }))) {
    $r = Tool $c[0] $c[1]
    Check "Hands-off: $($c[0]) -> forbidden hands_off (#461)" ((Code $r) -eq 'forbidden' -and $r.text -match 'hands_off') $r.text
  }
  # Fremde Sitzung
  foreach ($c in @(@('restart_session', @{ session = 911 }), @('set_session_meta', @{ session = 911; notes = 'x' }), @('read_claude_transcript', @{ session = 911 }))) {
    $r = Tool $c[0] $c[1]
    Check "Sitzung des Nutzers: $($c[0]) -> forbidden not_owner (#461)" ((Code $r) -eq 'forbidden' -and $r.text -match 'not_owner') $r.text
  }
  # Eigene Sitzung
  $sm = Tool 'set_session_meta' @{ session = $ow461; color = '#3366cc'; tags = @('w2'); notes = 'vom Test' }
  Check 'set_session_meta: Farbe, Tags, Notizen des Agenten (#461)' (-not $sm.err -and @($sm.data.tags) -contains 'w2' -and $sm.data.notes -eq 'vom Test' -and (Tool 'get_session' @{ session = $ow461 }).data.agent_notes -eq 'vom Test') $sm.text
  Check 'set_session_meta: Notizen ueber 4 KB -> too_large (#461)' ((Code (Tool 'set_session_meta' @{ session = $ow461; notes = ('x' * 5000) })) -eq 'too_large')
  Check 'claude_action ohne Claude -> not_claude (#461)' ((Code (Tool 'claude_action' @{ session = $ow461; action = 'interrupt' })) -eq 'not_claude')
  $nt = Tool 'read_claude_transcript' @{ session = $ow461 }
  Check 'read_claude_transcript ohne Claude: Fehler, keine Datei (#461)' ($nt.err) $nt.text
  $p0 = (Tool 'get_session' @{ session = $ow461 }).data.shell.pid
  $re461 = Tool 'restart_session' @{ session = $ow461; force = $true }
  Check 'restart_session: neue Shell-PID (#461)' (-not $re461.err -and $re461.data.pid -gt 0 -and $re461.data.pid -ne $p0) "$p0 -> $($re461.text)"
  # Fragen an den Nutzer
  $aq = @(@{ question = 'Welcher Weg?'; options = @('a', 'b') })
  $a1 = Tool 'ask_user' @{ questions = $aq; timeout_secs = 1 }
  Check 'ask_user: ohne Antwort timeout mit ask_id, Frage bleibt offen (#461)' (-not $a1.err -and $a1.data.status -eq 'timeout' -and $a1.data.ask_id -match '^ask-\d+$' -and $a1.data.question_open -eq $true) $a1.text
  $a2 = Tool 'ask_user' @{ questions = $aq; timeout_secs = 0 }
  Check 'ask_user: zweite offene Frage -> busy question_open (#461)' ((Code $a2) -eq 'busy' -and $a2.text -match 'question_open') $a2.text
  $a3 = Tool 'ask_user' @{ ask_id = $a1.data.ask_id; withdraw = $true }
  Check 'ask_user: withdraw zieht zurueck, danach not_found (#461)' ($a3.data.status -eq 'withdrawn' -and (Code (Tool 'ask_user' @{ ask_id = $a1.data.ask_id; timeout_secs = 0 })) -eq 'not_found') $a3.text
  Check 'ask_user: eine Antwort je Frage reicht nicht -> bad_args (#461)' ((Code (Tool 'ask_user' @{ questions = @(@{ question = 'x'; options = @('a') }) })) -eq 'bad_args')
  # Prozess-Vorlagen und Bereitschaft
  $tp = (Tool 'list_templates').data.process_templates
  Check 'list_templates: process_templates nur freigegebene, ohne Befehl (#461)' (@($tp | Where-Object { $_.name -eq 'w2-frei' }).Count -eq 1 -and ($tp | ConvertTo-Json -Depth 5) -notmatch 'w2-gesperrt|Start-Sleep') ($tp | ConvertTo-Json -Compress -Depth 5)
  Check 'create_process: nicht freigegebene Vorlage -> not_found (#461)' ((Code (Tool 'create_process' @{ template = 'w2-gesperrt'; project = 'Standard' })) -eq 'not_found')
  $cp = Tool 'create_process' @{ template = 'w2-frei'; project = 'Standard' }
  Check 'create_process: angelegt, nicht gestartet (#461)' (-not $cp.err -and $cp.data.process.name -eq 'w2-frei' -and $cp.data.process.status -eq 'stopped') $cp.text
  if (-not $cp.err) {
    $sp = Tool 'start_process' @{ process = $cp.data.process.id; wait_ready_secs = 30 } 45000
    $lp = @((Tool 'list_processes').data.processes) | Where-Object { $_.id -eq $cp.data.process.id }
    Check 'start_process wait_ready_secs: bereit nach der Zeile, ready und ready_at (#461)' (-not $sp.err -and $lp.ready -eq $true -and $lp.ready_at) "$($sp.text) $($lp | ConvertTo-Json -Compress -Depth 5)"
    $rp = Tool 'stop_process' @{ process = $cp.data.process.id; remove = $true }
    $gone = $false; for ($i = 0; $i -lt 20 -and -not $gone; $i++) { Start-Sleep -Milliseconds 500; $gone = @(@((Tool 'list_processes').data.processes) | Where-Object { $_.id -eq $cp.data.process.id }).Count -eq 0 }
    Check 'stop_process remove: eigener Eintrag verschwindet (#461)' (-not $rp.err -and $gone) $rp.text
  }
  # Aufrufprotokoll
  $lg = @(Get-Content -LiteralPath "$data\mcp-log.jsonl" -Encoding UTF8 | Select-Object -Last 80 | ForEach-Object { $_ | ConvertFrom-Json })
  $lm = $lg | Where-Object { $_.tool -eq 'set_session_meta' -and $_.ok } | Select-Object -Last 1
  $lr = $lg | Where-Object { $_.tool -eq 'list_processes' } | Select-Object -Last 1
  Check 'mcp-log.jsonl: agent, boot_id, target, changed (#461)' ($lm.agent -match '^ext-[0-9a-f]{4}$' -and $lm.boot_id -eq $rr.data.boot_id -and $lm.target.kind -eq 'session' -and $lm.target.id -eq $ow461 -and $lm.changed -eq $true -and $lr.changed -eq $false) ($lm | ConvertTo-Json -Compress)
  [void](Tool 'close_session' @{ session = $ow461 })
  Stop-Hub
  [IO.File]::WriteAllText("$data\state.json", $prev461, $u8n)
  [IO.File]::WriteAllText("$data\settings.json", $prevSet461, $u8n)
  if ($null -eq $prevProc461) { Remove-Item -LiteralPath "$data\processes.json" -ErrorAction SilentlyContinue } else { [IO.File]::WriteAllText("$data\processes.json", $prevProc461, $u8n) }

  Write-Host "== Weitere Fenster (#110): Sitzung in Fenster 2, Kind eines Agenten dort" -ForegroundColor Cyan
  Stop-Hub
  $st = [ordered]@{
    sessions = @([ordered]@{ id = 900; name = 'Fenster2-Agent'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; window = 2 })
    next_id = 901; projects = @([ordered]@{ id = 1; name = 'Standard' }); active_project = 1
    extra_windows = @([ordered]@{ id = 2; tab = 'terminals'; project = 1; focused = 900 })
  }
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding $false))
  # Nur fuer diesen Abschnitt: Agenten duerfen Dateien oeffnen (editor_open mit window_id, #574); danach wieder zurueckgesetzt.
  $w3Ed = $null
  $w3Set = { param($ed)
    $f = "$data\settings.json"; $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    if ($null -eq $ed) { $j.PSObject.Properties.Remove('editor') } else { $j | Add-Member -Force editor $ed }
    [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
  }
  if (Test-Path "$data\settings.json") { $w3Ed = ([IO.File]::ReadAllText("$data\settings.json").TrimStart([char]0xFEFF) | ConvertFrom-Json).editor }
  $script:prestart = { & $w3Set ([pscustomobject]@{ agent_open = $true }) }
  Set-Level 'Control' -Tray
  $script:prestart = $null
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 4
  $w2 = ((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq 900 })
  Check 'list_sessions: wiederhergestellte Sitzung in Fenster 2 (window = 2)' ($w2.window -eq 2) ($w2 | ConvertTo-Json -Compress)
  $A = 900
  $kid2 = InA 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Kind-F2' }; $K2 = $kid2.structuredContent.id
  Check 'create_session aus einer Sitzung in Fenster 2 angelegt' ($K2 -gt 0 -and $kid2.structuredContent.parent -eq 900) ($kid2 | ConvertTo-Json -Compress -Depth 5)
  $k2 = ((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $K2 })
  Check 'Kind-Sitzung liegt im Fenster des Eltern-Agenten (window = 2)' ($k2.window -eq 2) ($k2 | ConvertTo-Json -Compress)
  $kx = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Von-aussen-F' }
  Check 'create_session von aussen: Hauptfenster (window = 0)' (((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $kx.data.id }).window -eq 0)
  [void](InA 'close_session' @{ session = $K2 }); [void](Tool 'close_session' @{ session = $kx.data.id })
  # #574: Fensternummern nach aussen ab 1 (gespeichertes Fenster 2 = #3), Ziel ueber window_id, unbekannte Nummer legt nichts an
  $lw = Tool 'list_windows'
  Check 'list_windows: Hauptfenster 1 und wiederhergestelltes Fenster 3 (#574)' ((@($lw.data.windows | ForEach-Object window_id) -join ',') -eq '1,3' -and $lw.data.windows[1].main -eq $false) $lw.text
  Check 'list_sessions: window_id = window + 1 (#574)' ($w2.window_id -eq 3) ($w2 | ConvertTo-Json -Compress)
  $lwA = InA 'list_windows' @{}
  Check 'list_windows aus Fenster 3: yours nur dort (#574)' ((@($lwA.structuredContent.windows | Where-Object yours | ForEach-Object window_id) -join ',') -eq '3') ($lwA | ConvertTo-Json -Compress -Depth 6)
  $wa = InA 'whoami' @{}
  Check 'whoami aus Fenster 3: window_id 3 (#574)' ($wa.structuredContent.window_id -eq 3) ($wa | ConvertTo-Json -Compress -Depth 6)
  $kw = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Von-aussen-W3'; window_id = 3 }
  $kwL = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $kw.data.id }
  Check 'create_session window_id = 3 von aussen: dort angelegt, Projekt wie sonst (#574)' (-not $kw.err -and $kw.data.window_id -eq 3 -and $kwL.window -eq 2 -and $kwL.project -eq 'Standard') $kw.text
  $km = InA 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'A-nach-1'; window_id = 1 }
  Check 'create_session window_id = 1 aus Fenster 3: Hauptfenster, weiter Kind des Agenten (#574)' ($km.structuredContent.window_id -eq 1 -and $km.structuredContent.parent -eq 900) ($km | ConvertTo-Json -Compress -Depth 5)
  [void](InA 'close_session' @{ session = $km.structuredContent.id }); [void](Tool 'close_session' @{ session = $kw.data.id })
  $n0 = @((Tool 'list_sessions').data.sessions).Count
  $uw = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Nirgends'; window_id = 2 }
  Check 'create_session unbekannte window_id -> window_not_found, Hinweis auf list_windows (#574)' ((Code $uw) -eq 'window_not_found' -and $uw.text -match 'list_windows' -and $uw.data.error.reason -eq 'window_not_found') $uw.text
  foreach ($bad in @(0, -1, '3', 1.5)) {
    Check "create_session window_id = $bad ($($bad.GetType().Name)) -> bad_args (#574)" ((Code (Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; window_id = $bad })) -eq 'bad_args')
  }
  Check 'create_session mit falscher window_id legt nichts an (#574)' (@((Tool 'list_sessions').data.sessions).Count -eq $n0)
  # Zuletzt, weil Fenster 3 danach den Editor statt des Terminal Hub zeigt: Datei dort zeigen, Fenster 1 behaelt seinen Reiter.
  $w3File = "$work\fenster3.txt"; [IO.File]::WriteAllText($w3File, "eins`r`n", (New-Object Text.UTF8Encoding $false))
  $tabs0 = @((Tool 'list_windows').data.windows)
  $tab1 = ($tabs0 | Where-Object { $_.window_id -eq 1 }).tab
  Check 'list_windows: Fenster 3 zeigt vorher nicht den Editor (#574)' ($tab1 -and $tab1 -ne 'editor' -and ($tabs0 | Where-Object { $_.window_id -eq 3 }).tab -eq 'terminals') ($tabs0 | ConvertTo-Json -Compress)
  Check 'editor_open unbekannte window_id -> window_not_found (#574)' ((Code (Tool 'editor_open' @{ path = $w3File; show = $true; window_id = 2 })) -eq 'window_not_found')
  $eo3 = Tool 'editor_open' @{ path = $w3File; show = $true; window_id = 3 }
  $tabs1 = @((Tool 'list_windows').data.windows)
  Check 'editor_open window_id = 3, show: Fenster 3 zeigt den Editor, Reiter von Fenster 1 unveraendert (#574)' (-not $eo3.err -and ($tabs1 | Where-Object { $_.window_id -eq 3 }).tab -eq 'editor' -and ($tabs1 | Where-Object { $_.window_id -eq 1 }).tab -eq $tab1) "$($eo3.text) $($tabs1 | ConvertTo-Json -Compress)"
  # Spuren fuer die folgenden Abschnitte entfernen: Schalter zurueck, die offene Datei vergessen.
  Stop-Hub
  & $w3Set $w3Ed
  Remove-Item -LiteralPath "$data\editor-state.json" -ErrorAction SilentlyContinue

  Write-Host "== Chat-Sitzung (#63): Wiederherstellung aus state.json, kind/model, Terminal-Werkzeuge" -ForegroundColor Cyan
  Stop-Hub
  $st = [ordered]@{
    sessions = @(
      [ordered]@{ id = 950; name = 'Smoke-Chat'; custom_name = $true; cwd = "$proj"; project = 1; kind = 'chat'; chat = [ordered]@{ server = 'echo'; model = 'smoke-model' } },
      [ordered]@{ id = 951; name = 'Smoke-Term'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1 },
      [ordered]@{ id = 952; name = 'Smoke-Big'; custom_name = $true; cwd = "$proj"; project = 1; kind = 'chat'; chat = [ordered]@{ server = 'echo'; model = 'smoke-model' } },
      # #533: als Administrator gespeichert - beim Programmstart wartet sie (keine UAC-Abfrage), Agenten steuern sie nie.
      [ordered]@{ id = 953; name = 'Smoke-Admin'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; admin = $true })
    next_id = 954; projects = @([ordered]@{ id = 1; name = 'Standard' }); active_project = 1
  }
  New-Item -ItemType Directory -Force "$data\chats" | Out-Null
  $hist = [ordered]@{ version = 1; messages = @([ordered]@{ role = 'user'; content = 'hi'; ts = 1 }, [ordered]@{ role = 'assistant'; content = 'smoke-answer'; ts = 2 }) }
  [IO.File]::WriteAllText("$data\chats\950.json", ($hist | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding $false))
  # Grosser Verlauf (40 Nachrichten zu je ~1,5 KB) fuer read_chat ueber ein Chat-Modell: die neuesten muessen ankommen.
  $bigMsgs = @(0..39 | ForEach-Object { [ordered]@{ role = $(if ($_ % 2) { 'assistant' } else { 'user' }); content = ("big-{0:D2} " -f $_) + ('w' * 1500); ts = 10 + $_ } })
  [IO.File]::WriteAllText("$data\chats\952.json", ([ordered]@{ version = 1; messages = $bigMsgs } | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding $false))
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), (New-Object Text.UTF8Encoding $false))
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 3
  $ss = @((Tool 'list_sessions').data.sessions)
  $ch = $ss | Where-Object { $_.id -eq 950 }; $te = $ss | Where-Object { $_.id -eq 951 }
  Check 'list_sessions: Chat aus state.json wiederhergestellt (kind = chat, model)' ($ch.kind -eq 'chat' -and $ch.model -eq 'smoke-model') ($ch | ConvertTo-Json -Compress)
  Check 'list_sessions: wiederhergestelltes Terminal hat kind = terminal' ($te.kind -eq 'terminal' -and $null -eq $te.model) ($te | ConvertTo-Json -Compress)
  Check 'read_terminal auf einem Chat -> not_a_terminal' ((Code (Tool 'read_terminal' @{ session = 950 })) -eq 'not_a_terminal')
  Check 'send_text auf einem Chat -> not_a_terminal' ((Code (Tool 'send_text' @{ session = 950; text = 'x' })) -eq 'not_a_terminal')
  $ad = $ss | Where-Object { $_.id -eq 953 }
  Check 'list_sessions: Administrator-Sitzung (#533) admin = true, wartet (kein Start beim Programmstart)' ($ad.admin -eq $true -and $ad.status -eq 'exited' -and $te.admin -eq $false) ($ad | ConvertTo-Json -Compress)
  Check 'send_text auf eine Administrator-Sitzung -> admin_profile (#533)' ((Code (Tool 'send_text' @{ session = 953; text = 'x' })) -eq 'admin_profile')
  Check 'send_keys auf eine Administrator-Sitzung -> admin_profile (#533)' ((Code (Tool 'send_keys' @{ session = 953; keys = @('enter') })) -eq 'admin_profile')
  Check 'close_session auf eine Administrator-Sitzung -> admin_profile (#533)' ((Code (Tool 'close_session' @{ session = 953 })) -eq 'admin_profile')
  Check 'Chatverlauf chats/950.json bleibt beim Start erhalten' ([IO.File]::ReadAllText("$data\chats\950.json") -match 'smoke-answer')

  Write-Host "== Fortsetzen nach Neustart (#302): Programmstart mit Fortsetzen/Aus/Auswaehlen" -ForegroundColor Cyan
  if (-not $script:psClaudeFake) { throw 'SICHERHEIT: claude im PowerShell-Terminal des Hubs nicht als Ersatz bestaetigt - keine Claude-Sitzung' }
  Stop-Hub
  # Stand der Chat-Pruefung oben merken (die folgenden Abschnitte brauchen ihn) und am Ende zurueckschreiben.
  $prevState = [IO.File]::ReadAllText("$data\state.json")
  # Je Sitzung ein eigener Arbeitsordner (die Zeilen in calls.txt unterscheiden sich an cwd=). Konversationen liegen im
  # Schein-Profil unter .claude\projects\<Ordnername> (wie Claude Code: alles ausser a-z A-Z 0-9 wird '-').
  $rsDirs = @{}
  foreach ($n in 'r302-cont', 'r302-empty', 'r302-pick', 'r302-off', 'r535-own', 'r535-gone', 'r535-noid') { $rsDirs[$n] = (New-Item -ItemType Directory -Force "$work\$n").FullName.TrimEnd('\') }
  $slugOf = { param($p) $p -replace '[^A-Za-z0-9]', '-' }
  $u8r = New-Object Text.UTF8Encoding $false
  foreach ($n in 'r302-cont', 'r302-off') {
    $pd = Join-Path "$($script:iso.Profile)\.claude\projects" (& $slugOf $rsDirs[$n])
    New-Item -ItemType Directory -Force $pd | Out-Null
    [IO.File]::WriteAllText((Join-Path $pd "$([guid]::NewGuid()).jsonl"), '{"type":"user","message":{"role":"user","content":"smoke 302"}}' + "`n", $u8r)
  }
  # #535 (Eigene Konversation fortsetzen): A und B teilen sich einen Ordner, in dem eine dritte Konversation die neueste ist;
  # die von R535-Gone ist geloescht (ihr Ordner projects ist lesbar), von R535-NoId ist keine ID bekannt.
  $id535 = @{ A = "$([guid]::NewGuid())"; B = "$([guid]::NewGuid())"; Neu = "$([guid]::NewGuid())"; Gone = "$([guid]::NewGuid())" }
  $file535 = { param($n, $id) Join-Path (Join-Path "$($script:iso.Profile)\.claude\projects" (& $slugOf $rsDirs[$n])) "$id.jsonl" }
  foreach ($x in @(@('r535-own', $id535.A), @('r535-own', $id535.B), @('r535-own', $id535.Neu), @('r535-gone', "$([guid]::NewGuid())"), @('r535-noid', "$([guid]::NewGuid())"))) {
    $f535 = & $file535 $x[0] $x[1]; New-Item -ItemType Directory -Force (Split-Path $f535) | Out-Null
    [IO.File]::WriteAllText($f535, '{"type":"user","message":{"role":"user","content":"smoke 535"}}' + "`n", $u8r)
    if ($x[1] -ne $id535.Neu) { (Get-Item -LiteralPath $f535).LastWriteTime = (Get-Date).AddHours(-1) }
  }
  $own535 = { param($i, $name, $dir, $conv)
    $o = [ordered]@{ id = $i; name = $name; custom_name = $true; shell_id = 'powershell'; cwd = $rsDirs[$dir]; project = 1; claude = $true; claude_resume_mode = 'own' }
    if ($conv) { $o.claude_session = $conv; $o.claude_started = $true; $o.transcript = (& $file535 $dir $conv) }
    $o }
  $st = [ordered]@{
    sessions = @(
      [ordered]@{ id = 970; name = 'R302-Cont'; custom_name = $true; shell_id = 'powershell'; cwd = $rsDirs['r302-cont']; project = 1; claude = $true },
      [ordered]@{ id = 971; name = 'R302-Empty'; custom_name = $true; shell_id = 'powershell'; cwd = $rsDirs['r302-empty']; project = 1; claude = $true },
      [ordered]@{ id = 972; name = 'R302-Pick'; custom_name = $true; shell_id = 'powershell'; cwd = $rsDirs['r302-pick']; project = 1; claude = $true; claude_resume_mode = 'pick' },
      [ordered]@{ id = 973; name = 'R302-Off'; custom_name = $true; shell_id = 'powershell'; cwd = $rsDirs['r302-off']; project = 1; claude = $true; claude_continue = $false; claude_resume_mode = 'off' },
      (& $own535 974 'R535-A' 'r535-own' $id535.A), (& $own535 975 'R535-B' 'r535-own' $id535.B),
      (& $own535 976 'R535-Gone' 'r535-gone' $id535.Gone), (& $own535 977 'R535-NoId' 'r535-noid' ''))
    next_id = 978; projects = @([ordered]@{ id = 1; name = 'Standard' }); active_project = 1
  }
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), $u8r)
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  # Zeile des Ersatz-claude fuer einen Arbeitsordner (die letzte; wartet bis zu 20 s). Starten mehrere Ersatz-claude
  # gleichzeitig, kann ein `>>` von cmd an der gerade offenen calls.txt scheitern: dann zaehlt der Bildschirm der Sitzung
  # (dort steht die eingetippte Befehlszeile samt Ausgabe des Ersatzes).
  $lineOf = {
    param($n, $sid)
    $re = '(?m)^claude\.cmd cwd=' + [regex]::Escape($rsDirs[$n]) + ' .*$'
    $txt = Wait-FakeFile $calls $re 20000
    $l = @(($txt -split "`r?`n") | Where-Object { $_ -match ('^claude\.cmd cwd=' + [regex]::Escape($rsDirs[$n]) + ' ') }) | Select-Object -Last 1
    if ($l) { return $l }
    $scr = (Tool 'read_terminal' @{ session = $sid; lines = 40 }).data.text
    if ($scr -match 'Fake Claude') { return "terminal: $(($scr -split "`r?`n" | Where-Object { $_ -match 'claude' }) -join ' ')" }
    ''
  }
  $lc = & $lineOf 'r302-cont' 970
  Check 'Programmstart, Fortsetzen mit Konversation im Ordner: claude --continue (#302)' ($lc -match '--continue(\s|$)' -and $lc -notmatch '--session-id|--resume') "line='$lc'"
  $le = & $lineOf 'r302-empty' 971
  Check 'Programmstart, Fortsetzen ohne Konversation: neu, ohne --continue/--session-id (#302)' ($le -and $le -notmatch '--cont|--sess|--resu') "line='$le'"
  $lp = & $lineOf 'r302-pick' 972
  Check 'Programmstart, Auswaehlen ohne Konversation: ohne Rueckfrage neu (#302)' ($lp -and $lp -notmatch '--cont|--sess|--resu') "line='$lp'"
  $lo = & $lineOf 'r302-off' 973
  Check 'Programmstart, Aus: neu trotz Konversation im Ordner (#302)' ($lo -and $lo -notmatch '--cont|--sess|--resu') "line='$lo'"
  # #535: die Befehlszeile steht im Terminal der Sitzung (zwei Sitzungen teilen sich den Ordner, cwd= reicht hier nicht).
  $scr535 = { param($sid)
    for ($w = 0; $w -lt 40; $w++) {
      $x = (Tool 'read_terminal' @{ session = $sid; lines = 60 }).data.text -replace '\s+', ''
      if ($x -match 'FakeClaude') { return $x }
      Start-Sleep -Milliseconds 500
    }
    $x }
  $a5 = & $scr535 974; $b5 = & $scr535 975; $g5 = & $scr535 976; $n5 = & $scr535 977
  Check 'Eigene Konversation: A setzt im geteilten Ordner A fort (--resume, nicht --continue) (#535)' ($a5 -match "--resume$($id535.A)" -and $a5 -notmatch '--continue') $a5
  Check 'Eigene Konversation: B setzt im geteilten Ordner B fort (#535)' ($b5 -match "--resume$($id535.B)" -and $b5 -notmatch '--continue') $b5
  Check 'Eigene Konversation geloescht: neu, weder --resume noch --continue (#535)' ($g5 -match 'FakeClaude' -and $g5 -notmatch '--resume|--continue') $g5
  Check 'Eigene Konversation ohne bekannte ID: wie Fortsetzen (--continue) (#535)' ($n5 -match '--continue' -and $n5 -notmatch '--resume') $n5
  # #455: wie die Claude-Sitzungen zurueckkamen (fortgesetzt bzw. neu); geprueft nach dem Beenden unten.
  $rl = @((Tool 'list_sessions').data.sessions)
  $script:r455 = @{ cont = ($rl | Where-Object { $_.id -eq 970 }).restored_as; off = ($rl | Where-Object { $_.id -eq 973 }).restored_as }
  # Die Sitzungen behalten ihren Modus (state.json bleibt lesbar fuer aeltere Versionen: claude_continue)
  Stop-Hub
  $sj = [IO.File]::ReadAllText("$data\state.json").TrimStart([char]0xFEFF) | ConvertFrom-Json
  $sp = $sj.sessions | Where-Object { $_.id -eq 972 }; $so = $sj.sessions | Where-Object { $_.id -eq 973 }; $sc = $sj.sessions | Where-Object { $_.id -eq 970 }
  Check 'state.json: claude_resume_mode bleibt (pick/off), claude_continue fuer aeltere Versionen (#302)' ($sp.claude_resume_mode -eq 'pick' -and $so.claude_resume_mode -eq 'off' -and $so.claude_continue -eq $false -and $null -eq $sc.claude_resume_mode) ($sj.sessions | ConvertTo-Json -Compress -Depth 4)
  $s5 = @{}; foreach ($i in 974, 975) { $s5[$i] = $sj.sessions | Where-Object { $_.id -eq $i } }
  Check 'state.json: Modus own und die IDs von A und B bleiben, claude_continue nicht false (#535)' ($s5[974].claude_resume_mode -eq 'own' -and $s5[974].claude_session -eq $id535.A -and $s5[975].claude_session -eq $id535.B -and $s5[974].claude_continue -ne $false) ($s5[974] | ConvertTo-Json -Compress)
  Check 'list_sessions nach Programmstart (#455): Claude fortgesetzt = restored_as claude_resumed' ($script:r455.cont -eq 'claude_resumed' -and $script:r455.off -eq 'claude_new') "cont=$($script:r455.cont) off=$($script:r455.off)"

  Write-Host "== Herkunft und Wiederherstellung nach Neustart (#450, #455)" -ForegroundColor Cyan
  # Agent in 990 legte 991 an; 992 legte ein externer Agent an; 993 gehoerte einer geschlossenen Sitzung; 994 nennt einen
  # Anleger, den es nicht gibt; 996 hat einen unlesbaren Wert; 995 hat einen eigenen Startbefehl (#422).
  $st = [ordered]@{
    sessions = @(
      [ordered]@{ id = 990; name = 'R450-Agent'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1 },
      [ordered]@{ id = 991; name = 'R450-Kind'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; agent_creator = 990 },
      [ordered]@{ id = 992; name = 'R450-Extern'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; agent_creator = 'external' },
      [ordered]@{ id = 993; name = 'R450-Waise'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; agent_creator = 'closed' },
      [ordered]@{ id = 994; name = 'R450-Fremd'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; agent_creator = 42 },
      [ordered]@{ id = 995; name = 'R455-Start'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; startup = 'echo r455-startbefehl' },
      [ordered]@{ id = 996; name = 'R450-Kaputt'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; agent_creator = 'irgendwer' })
    next_id = 997; projects = @([ordered]@{ id = 1; name = 'Standard' }); active_project = 1
  }
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), $u8r)
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 4
  $ss = @((Tool 'list_sessions').data.sessions); $row = { param($i) $ss | Where-Object { $_.id -eq $i } }
  $k = & $row 991
  Check 'Neustart (#450): Kind behaelt created_by_agent und parent' ($k.created_by_agent -eq $true -and $k.parent -eq 990) ($k | ConvertTo-Json -Compress)
  Check 'Neustart (#450): extern/geschlossen/fehlender Anleger -> vom Agenten, aber ohne parent' (@(992, 993, 994 | Where-Object { (& $row $_).created_by_agent -eq $true -and $null -eq (& $row $_).parent }).Count -eq 3) ((992, 993, 994 | ForEach-Object { & $row $_ }) | ConvertTo-Json -Compress)
  Check 'Neustart (#450): Nutzer-Sitzung und unlesbarer Wert -> nicht vom Agenten' ((& $row 990).created_by_agent -eq $false -and (& $row 996).created_by_agent -eq $false)
  Check 'Neustart (#455): restored = true mit restored_at, Shell ohne Startbefehl = shell' ($k.restored -eq $true -and [long]$k.restored_at -gt 1700000000 -and $k.restored_as -eq 'shell') ($k | ConvertTo-Json -Compress)
  Check 'Neustart (#455): Shell mit eigenem Startbefehl = startup_command' ((& $row 995).restored_as -eq 'startup_command') ((& $row 995) | ConvertTo-Json -Compress)
  Check 'Neustart (#447): Shells haben input_draft = null' (@($ss | Where-Object { $null -ne $_.input_draft }).Count -eq 0)
  $wk = InS 990 'whoami' @{}
  Check 'Neustart (#450): whoami des Agenten in 990 nennt sein Kind wieder (nur dieses)' ((@($wk.structuredContent.children) -join ',') -eq '991') ($wk | ConvertTo-Json -Compress -Depth 5)
  foreach ($i in 991, 993, 994, 996) { Check "Neustart (#450): externer Agent darf $i nicht schliessen" ((Code (Tool 'close_session' @{ session = $i })) -eq 'forbidden') }
  foreach ($i in 993, 994, 992) {
    $c = InS 990 'close_session' @{ session = $i }
    Check "Neustart (#450): Agent in 990 erbt $i nicht (forbidden)" ($c.isError -eq $true -and $c.content[0].text -like 'forbidden*') ($c | ConvertTo-Json -Compress -Depth 5)
  }
  $c = InS 990 'close_session' @{ session = 991 }
  Check 'Neustart (#450): Agent in 990 schliesst sein Kind wieder' ($c.isError -ne $true) ($c | ConvertTo-Json -Compress -Depth 5)
  Check 'Neustart (#450): externer Agent schliesst seine Sitzung 992 wieder' (-not (Tool 'close_session' @{ session = 992 }).err)
  # Neu angelegt (extern) und hart beendet: die Herkunft steht sofort in state.json.
  $nw = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'R450-Neu' }; $N = $nw.data.id
  $nr = (Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $N }
  Check 'Neu angelegt (#455): restored = false' ($nr.restored -eq $false -and $null -eq $nr.restored_at) ($nr | ConvertTo-Json -Compress)
  Stop-Hub
  $sj = [IO.File]::ReadAllText("$data\state.json").TrimStart([char]0xFEFF) | ConvertFrom-Json
  $sn = $sj.sessions | Where-Object { $_.id -eq $N }; $s9 = $sj.sessions | Where-Object { $_.id -eq 990 }; $s4 = $sj.sessions | Where-Object { $_.id -eq 994 }
  Check 'state.json (#450): agent_creator = "external" sofort gespeichert, Nutzer-Sitzung ohne Feld, fehlender Anleger -> "closed"' ($sn.agent_creator -eq 'external' -and -not ($s9.PSObject.Properties.Name -contains 'agent_creator') -and $s4.agent_creator -eq 'closed') ($sj.sessions | ConvertTo-Json -Compress -Depth 4)
  [IO.File]::WriteAllText("$data\state.json", $prevState, $u8r)

  Write-Host "== Chats ueber MCP (#63): Fake-Ollama-Server, create_session kind=chat, send_chat_message, read_chat" -ForegroundColor Cyan
  Stop-Hub
  # Kleiner Ollama-Ersatz auf 127.0.0.1 (TcpListener, eigener Runspace): /api/tags, /api/show, /api/chat (NDJSON).
  # /api/chat: Antwort "pong"; "slow" in der letzten Nutzer-Nachricht -> 3 s Pause; "tools please" mit tools-Liste ->
  # Werkzeugaufruf list_sessions; "proxy please <id>" -> send_text in Sitzung <id>; "chain please <chat> <id>" ->
  # send_chat_message an <chat> mit "proxy please <id>"; "read please <chat>" -> read_chat (last 40);
  # #340: "text call please" -> Aufruf als Text (<tool_call>{...}</tool_call>, list_sessions); "typed call please <chat>"
  # -> read_chat mit Zahlen als Text ("950", "2"); "loop please" -> immer wieder read_terminal mit session "abc" (auch
  # nach Werkzeug-Ergebnissen, fuer den Schleifen-Schutz);
  # nach einer tool-Nachricht -> "done". Jede Anfrage landet in $script:fakeLog.
  $fake = {
    param($listener, $log)
    $enc = New-Object Text.UTF8Encoding $false
    while ($true) {
      # Pending() statt eines blockierenden Accept: nach $listener.Stop() wirft es, und die Schleife endet sofort.
      try { if (-not $listener.Pending()) { Start-Sleep -Milliseconds 50; continue }; $client = $listener.AcceptTcpClient() } catch { break }
      try {
        $st = $client.GetStream(); $st.ReadTimeout = 5000
        $buf = New-Object byte[] 65536; $ms = New-Object IO.MemoryStream; $he = -1
        while ($he -lt 0) {
          $n = $st.Read($buf, 0, $buf.Length); if ($n -le 0) { break }
          $ms.Write($buf, 0, $n); $he = [Text.Encoding]::ASCII.GetString($ms.ToArray()).IndexOf("`r`n`r`n")
        }
        if ($he -lt 0) { $client.Close(); continue }
        $all = $ms.ToArray(); $head = [Text.Encoding]::ASCII.GetString($all, 0, $he)
        $len = 0; if ($head -match '(?im)^content-length:\s*(\d+)') { $len = [int]$Matches[1] }
        while ($all.Length - ($he + 4) -lt $len) { $n = $st.Read($buf, 0, $buf.Length); if ($n -le 0) { break }; $ms.Write($buf, 0, $n); $all = $ms.ToArray() }
        $body = $enc.GetString($all, $he + 4, $all.Length - $he - 4)
        $path = ($head -split ' ')[1]
        [void]$log.Add("$path $body")
        $type = 'application/json'; $status = '200 OK'
        if ($path -eq '/api/tags') { $out = '{"models":[{"name":"fake-model"}]}' }
        elseif ($path -eq '/api/show') { $out = '{"capabilities":["completion","tools"],"model_info":{"general.architecture":"llama","llama.context_length":8192}}' }
        elseif ($path -eq '/api/chat') {
          $j = $null; try { $j = $body | ConvertFrom-Json } catch {}
          $msgs = @(); if ($j) { $msgs = @($j.messages) }
          $lu = -1; for ($i = 0; $i -lt $msgs.Count; $i++) { if ($msgs[$i].role -eq 'user') { $lu = $i } }
          $last = if ($lu -ge 0) { [string]$msgs[$lu].content } else { '' }
          $toolAfter = $false; for ($i = $lu + 1; $i -lt $msgs.Count; $i++) { if ($msgs[$i].role -eq 'tool') { $toolAfter = $true } }
          $hasTools = $j -and $j.PSObject.Properties.Name -contains 'tools' -and @($j.tools).Count -gt 0
          $done = '{"model":"fake-model","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","prompt_eval_count":5,"eval_count":1}'
          if ($hasTools -and $last -match 'loop please') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read_terminal","arguments":{"session":"abc"}}}]},"done":false}' }
          elseif ($toolAfter) { $first = '{"model":"fake-model","message":{"role":"assistant","content":"done"},"done":false}' }
          # #338 Agenten-Werkzeuge: "agent <x> please" -> ein Aufruf des jeweiligen Werkzeugs im Projektordner des Chats.
          elseif ($hasTools -and $last -match 'agent (read|grep|todos|write|edit|outside|env|cmd|bg|ask) please') {
            $call = switch ($Matches[1]) {
              'read' { '{"name":"read_file","arguments":{"path":"notes.txt"}}' }
              'grep' { '{"name":"grep","arguments":{"pattern":"needle","output_mode":"files_with_matches"}}' }
              'todos' { '{"name":"update_todos","arguments":{"todos":[{"content":"Smoke step","status":"in_progress"},{"content":"Done step","status":"done"}]}}' }
              'write' { '{"name":"write_file","arguments":{"path":"out/new.txt","content":"agent-written\n"}}' }
              'edit' { '{"name":"edit_file","arguments":{"path":"notes.txt","old_string":"hello needle","new_string":"hello edited"}}' }
              'outside' { '{"name":"read_file","arguments":{"path":"../outside.txt"}}' }
              'env' { '{"name":"read_file","arguments":{"path":".env"}}' }
              'cmd' { '{"name":"run_command","arguments":{"command":"echo agent-cmd-ok"}}' }
              # #355/#356: Befehl im Hintergrund, Fragen mit Auswahl
              'bg' { '{"name":"run_command","arguments":{"command":"echo agent-bg-ok","background":true}}' }
              'ask' { '{"name":"ask_user","arguments":{"questions":[{"question":"Pick one?","options":[{"label":"A"},{"label":"B","recommended":true}]}]}}' }
            }
            $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":' + $call + '}]},"done":false}'
          }
          elseif ($hasTools -and $last -match 'text call please') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"Let me check.\n<tool_call>\n{\"name\": \"list_sessions\", \"arguments\": {}}\n</tool_call>"},"done":false}' }
          elseif ($hasTools -and $last -match 'typed call please (\d+)') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read_chat","arguments":{"session":"' + $Matches[1] + '","last":"2"}}}]},"done":false}' }
          elseif ($hasTools -and $last -match 'chain please (\d+) (\d+)') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"send_chat_message","arguments":{"session":' + $Matches[1] + ',"text":"proxy please ' + $Matches[2] + '"}}}]},"done":false}' }
          elseif ($hasTools -and $last -match 'read please (\d+)') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read_chat","arguments":{"session":' + $Matches[1] + ',"last":40}}}]},"done":false}' }
          elseif ($hasTools -and $last -match 'spawn please') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"create_session","arguments":{"shell":"powershell","name":"Chat-Kind"}}}]},"done":false}' }
          elseif ($hasTools -and $last -match 'proxy please (\d+)') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"send_text","arguments":{"session":' + $Matches[1] + ',"text":"echo proxy-leak"}}}]},"done":false}' }
          elseif ($hasTools -and $last -match 'tools please') { $first = '{"model":"fake-model","message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"list_sessions","arguments":{}}}]},"done":false}' }
          else {
            if ($last -match 'slow') { Start-Sleep -Seconds 3 }
            $first = '{"model":"fake-model","message":{"role":"assistant","content":"pong"},"done":false}'
          }
          $out = "$first`n$done`n"; $type = 'application/x-ndjson'
        } else { $status = '404 Not Found'; $out = '{"error":"not found"}' }
        $ob = $enc.GetBytes($out)
        $hb = [Text.Encoding]::ASCII.GetBytes("HTTP/1.1 $status`r`nContent-Type: $type`r`nContent-Length: $($ob.Length)`r`nConnection: close`r`n`r`n")
        $st.Write($hb, 0, $hb.Length); $st.Write($ob, 0, $ob.Length); $st.Flush()
      } catch {} finally { $client.Close() }
    }
  }
  $script:fakeListener = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $script:fakeListener.Start()
  $fakePort = $script:fakeListener.LocalEndpoint.Port
  $script:fakeLog = [Collections.ArrayList]::Synchronized((New-Object Collections.ArrayList))
  $script:fakePs = [powershell]::Create(); [void]$script:fakePs.AddScript($fake).AddArgument($script:fakeListener).AddArgument($script:fakeLog)
  $script:fakeAsync = $script:fakePs.BeginInvoke()
  # llama.cpp (#404): zweiter Server vom Typ llamacpp mit dem Ersatz-llama-server als eigenem Programm und einer Modelldatei
  # (nur der Name zaehlt; der Ersatz liest sie nicht). Port: ein freier, damit kein echter Dienst im Weg ist.
  $llamaPart = ''
  if ($FakeLlama) {
    $llDir = New-Item -ItemType Directory -Force "$work\llama"; $llModels = New-Item -ItemType Directory -Force "$work\llama\models"
    Copy-Item $FakeLlama "$llDir\llama-server.exe"
    Copy-Item $FakeLlama "$llDir\llama-fit-params.exe"   # #409: der Ersatz antwortet unter diesem Namen wie llama-fit-params
    [IO.File]::WriteAllBytes("$llModels\Smoke-Llama-8B-Q4_K_M.gguf", [byte[]](0x47, 0x47, 0x55, 0x46, 3, 0, 0, 0))
    $pl = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $pl.Start(); $llPort = $pl.LocalEndpoint.Port; $pl.Stop()
    # Agentenmodus (#328): zweites Modell mit Jinja (Werkzeuge), 3 Plaetzen und 393216 Kontext (= 131072 je Platz).
    [IO.File]::WriteAllBytes("$llModels\Smoke-Agent-8B-Q4_K_M.gguf", [byte[]](0x47, 0x47, 0x55, 0x46, 3, 0, 0, 0))
    $pl = New-Object Net.Sockets.TcpListener([Net.IPAddress]::Loopback, 0); $pl.Start(); $llPortA = $pl.LocalEndpoint.Port; $pl.Stop()
    $jp = { param($x) ([string]$x) -replace '\\', '\\' }
    $llamaPart = ',{"id":"srv-llama","name":"FakeLlama","kind":"llamacpp","url":"","llamacpp":{"program":"' + (& $jp "$llDir\llama-server.exe") + '","model_dirs":["' + (& $jp "$llModels") + '"]},"models":[{"name":"smoke-llama","level":"Read","level_chosen":true,"llamacpp":{"file":"' + (& $jp "$llModels\Smoke-Llama-8B-Q4_K_M.gguf") + '","port":' + $llPort + '}},{"name":"smoke-agent","level":"Control","level_chosen":true,"ask_write":false,"tools":true,"context_length":393216,"llamacpp":{"file":"' + (& $jp "$llModels\Smoke-Agent-8B-Q4_K_M.gguf") + '","port":' + $llPortA + ',"jinja":true,"parallel":3}}]}'
  }
  # Server in settings.json eintragen (vor jedem Start; als Text, damit ConvertTo-Json von PowerShell 5.1 nichts verbiegt).
  $srvJson = '{"id":"srv-smoke","name":"Fake","kind":"ollama","url":"http://127.0.0.1:' + $fakePort + '","models":[{"name":"fake-model","level":"Control","level_chosen":true,"ask_write":false,"tools":true},{"name":"fake-raw","context_length":6000}],"last_models":[{"name":"fake-model","tools":true,"context_length":131072},{"name":"fake-raw","tools":true,"context_length":131072}]}'
  $script:prestart = {
    $f = "$data\settings.json"
    $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    foreach ($p in @('llm_servers', 'last_chat_model')) { if ($j.PSObject.Properties.Name -contains $p) { $j.PSObject.Properties.Remove($p) } }
    # Bildgenerierung (#484): Schalter image_gen.agents nur fuer den Block mit $script:imgAgents
    if ($script:imgAgents) { $j | Add-Member -Force image_gen ([pscustomobject]@{ agents = $true }) } elseif ($j.PSObject.Properties.Name -contains 'image_gen') { $j.PSObject.Properties.Remove('image_gen') }
    $t = ($j | ConvertTo-Json -Depth 10) -replace '^\s*\{', ('{"llm_servers":[' + $srvJson + $llamaPart + '],')
    [IO.File]::WriteAllText($f, $t, (New-Object Text.UTF8Encoding $false))
  }
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'tools/list (Steuern): read_chat, send_chat_message, list_models' ($names -contains 'read_chat' -and $names -contains 'send_chat_message' -and $names -contains 'list_models')
  # Bildgenerierung (#484): vier Werkzeuge; der Schalter image_gen.agents ist standardmaessig aus -> forbidden/switch_off
  Check 'Bilder (Steuern): list_image_models, generate_image, get_image_job, read_image in tools/list (#484)' ($names -contains 'list_image_models' -and $names -contains 'generate_image' -and $names -contains 'get_image_job' -and $names -contains 'read_image') ($names -join ',')
  $gi = Tool 'generate_image' @{ prompt = 'smoke' }
  Check 'Bilder: generate_image ohne Schalter -> forbidden/switch_off (#484)' ((Code $gi) -eq 'forbidden' -and $gi.data.error.reason -eq 'switch_off' -and $gi.text -match 'image_gen.agents') $gi.text
  $li = Tool 'list_image_models'
  Check 'Bilder: list_image_models ohne Schalter -> forbidden/switch_off (#484)' ((Code $li) -eq 'forbidden' -and $li.data.error.reason -eq 'switch_off') $li.text
  $ri = Tool 'read_image' @{ image = 'x' }
  Check 'Bilder: read_image ohne Schalter -> forbidden/switch_off (#484)' ((Code $ri) -eq 'forbidden' -and $ri.data.error.reason -eq 'switch_off') $ri.text
  $gt = Tool 'get_instructions' @{ topic = 'images' }
  Check 'get_instructions: Thema images nennt die Bild-Werkzeuge (#484)' (-not $gt.err -and $gt.text -match 'generate_image' -and $gt.text -match 'switch_off') $gt.text
  $lm = Tool 'list_models'
  $fs = @($lm.data.servers) | Where-Object { $_.id -eq 'srv-smoke' }
  Check 'list_models: Fake-Server mit Modell und Host:Port, ohne Schluessel und Adresse' ($fs.name -eq 'Fake' -and $fs.host -eq "127.0.0.1:$fakePort" -and @($fs.models).Count -eq 2 -and $fs.models[0].name -eq 'fake-model' -and $fs.models[0].level -eq 'Control' -and $fs.models[0].level_chosen -eq $true -and $fs.models[1].level_chosen -eq $false -and $lm.text -notmatch 'http://' -and $lm.text -notmatch 'api_key') $lm.text
  # #305: eine alte eigene Kontextlaenge, die keine Reglerstufe ist (6000), bleibt unveraendert; sonst die vom Server erkannte.
  Check 'list_models: context_length (erkannt 131072, alte eigene 6000 unveraendert)' ($fs.models[0].context_length -eq 131072 -and $fs.models[1].name -eq 'fake-raw' -and $fs.models[1].context_length -eq 6000) $lm.text
  $bad = Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'gibts-nicht' }
  Check 'create_session kind=chat, unbekanntes Modell -> bad_args nennt die Modelle' ((Code $bad) -eq 'bad_args' -and $bad.text -match 'fake-model' -and $bad.text -notmatch 'http://') $bad.text
  $nm = Tool 'create_session' @{ kind = 'chat'; model = 'gibts-nicht' }
  Check 'create_session kind=chat, Modell, das kein Server hat -> bad_args nennt die Server' ((Code $nm) -eq 'bad_args' -and $nm.text -match 'No configured server' -and $nm.text -match 'Fake') $nm.text
  Check 'create_session kind=chat, unbekannter Server -> bad_args' ((Code (Tool 'create_session' @{ kind = 'chat'; server = 'Nirgends' })) -eq 'bad_args')
  Check 'create_session kind=chat mit shell -> bad_args' ((Code (Tool 'create_session' @{ kind = 'chat'; shell = 'powershell' })) -eq 'bad_args')
  $f0 = (Tool 'list_sessions').data.focused
  $cc = Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'fake-model'; name = 'Smoke-LLM'; cwd = "$proj" }
  Check 'create_session kind=chat' (-not $cc.err -and $cc.data.kind -eq 'chat' -and $cc.data.model -eq 'fake-model' -and $cc.data.server -eq 'srv-smoke') $cc.text
  $C = $cc.data.id
  $lsc = Tool 'list_sessions'
  $lc = ($lsc.data.sessions | Where-Object { $_.id -eq $C })
  Check 'create_session kind=chat ist leise: Fokus unveraendert, nicht minimiert' ($lsc.data.focused -eq $f0 -and $lc.minimized -eq $false -and $lc.focused -eq $false) ($lc | ConvertTo-Json -Compress)
  Check 'list_sessions: neuer Chat (kind = chat, model, vom Agenten angelegt, ready)' ($lc.kind -eq 'chat' -and $lc.model -eq 'fake-model' -and $lc.created_by_agent -eq $true -and $lc.status -eq 'ready') ($lc | ConvertTo-Json -Compress)
  $sm = Tool 'send_chat_message' @{ session = $C; text = 'ping' }
  Check 'send_chat_message: ok mit Index der Nachricht' (-not $sm.err -and $sm.data.ok -eq $true -and $sm.data.index -eq 0) $sm.text
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 20 } 30000
  Check 'wait_for_status auf einem Chat: ready' ($w.data.matched -eq $true -and $w.data.status -eq 'ready') $w.text
  $rc = Tool 'read_chat' @{ session = $C }
  $m = @($rc.data.messages)
  Check 'read_chat: Nutzer "ping", Antwort "pong"' ($rc.data.total -eq 2 -and $m[0].role -eq 'user' -and $m[0].content -eq 'ping' -and $m[1].role -eq 'assistant' -and $m[1].content -eq 'pong') $rc.text
  Check 'read_chat: Status ready, Inhalt als nicht vertrauenswuerdig markiert' ($rc.data.status -eq 'ready' -and $rc.data.note -match 'untrusted')
  Check 'send_chat_message: Nachricht als vom Agenten gesendet markiert' ($m[0].note -eq 'Sent by agent external agent') ($m[0] | ConvertTo-Json -Compress)
  Check 'Fake-Server bekam /api/chat mit Systemprompt und "ping"' (@($script:fakeLog | Where-Object { $_ -like '/api/chat *' -and $_ -match '"system"' -and $_ -match 'ping' }).Count -ge 1) (($script:fakeLog | Select-Object -Last 1) -replace '(.{300}).*', '$1')
  $s1 = Tool 'send_chat_message' @{ session = $C; text = 'slow ping' }
  $s2 = Tool 'send_chat_message' @{ session = $C; text = 'zu frueh' }
  Check 'send_chat_message waehrend einer laufenden Antwort -> busy' (-not $s1.err -and (Code $s2) -eq 'busy') "$($s1.text) / $($s2.text)"
  Check 'read_chat waehrend der Antwort: working' ((Tool 'read_chat' @{ session = $C; last = 1 }).data.status -eq 'working')
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 20 } 30000
  $rc = Tool 'read_chat' @{ session = $C; last = 2 }
  Check 'nach dem Warten: Antwort auf "slow ping" da, "zu frueh" nicht gesendet' ($w.data.matched -eq $true -and $rc.data.total -eq 4 -and $rc.data.messages[0].content -eq 'slow ping' -and $rc.data.messages[1].content -eq 'pong' -and $rc.data.more_above -eq $true) $rc.text
  $term = ((Tool 'list_sessions').data.sessions | Where-Object { $_.kind -eq 'terminal' } | Select-Object -First 1).id
  if (-not $term) { $term = (Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'smoke-term-chat' }).data.id; Start-Sleep 3 }
  Check 'read_chat auf einem Terminal -> not_a_chat' ((Code (Tool 'read_chat' @{ session = $term })) -eq 'not_a_chat')
  Check 'send_chat_message an ein Terminal -> not_a_chat' ((Code (Tool 'send_chat_message' @{ session = $term; text = 'x' })) -eq 'not_a_chat')
  Check 'send_chat_message an einen Chat ohne eingerichteten Server -> no_model' ((Code (Tool 'send_chat_message' @{ session = 950; text = 'x' })) -eq 'no_model')
  Check 'read_chat liest den wiederhergestellten Chat' ((Tool 'read_chat' @{ session = 950 }).data.messages[1].content -eq 'smoke-answer')
  Check 'send_chat_message mit leerem Text -> bad_args' ((Code (Tool 'send_chat_message' @{ session = $C; text = '  ' })) -eq 'bad_args')
  # Agentenmodus (#328): Parameter mode, stop_chat und die neuen Felder von read_chat (Fake-Ollama: Werkzeuge, 131072 Kontext).
  Check 'Agentenmodus: tools/list (Steuern) enthaelt stop_chat' (@((Rpc 'tools/list').result.tools | ForEach-Object name) -contains 'stop_chat')
  Check 'Agentenmodus: send_chat_message mit mode "robot" -> bad_args' ((Code (Tool 'send_chat_message' @{ session = $C; text = 'x'; mode = 'robot' })) -eq 'bad_args')
  Check 'Agentenmodus: stop_chat an ein Terminal -> not_a_chat' ((Code (Tool 'stop_chat' @{ session = $term })) -eq 'not_a_chat')
  $sc0 = Tool 'stop_chat' @{ session = $C }
  Check 'Agentenmodus: stop_chat ohne laufende Antwort -> ok, stopped false' (-not $sc0.err -and $sc0.data.ok -eq $true -and $sc0.data.stopped -eq $false) $sc0.text
  $rc = Tool 'read_chat' @{ session = $C; last = 2 }
  Check 'Agentenmodus: read_chat im Chat-Modus -> mode chat, agent null, subagents leer, todos da' (-not $rc.err -and $rc.data.mode -eq 'chat' -and $null -eq $rc.data.agent -and @($rc.data.subagents).Count -eq 0 -and $null -ne $rc.data.PSObject.Properties['todos']) $rc.text
  $am = Tool 'send_chat_message' @{ session = $C; text = 'ping'; mode = 'agent' }
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 30 } 40000
  $rc = Tool 'read_chat' @{ session = $C; last = 4 }
  $lastA = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' })[-1]
  Check 'Agentenmodus: send_chat_message mode agent -> Lauf endet mit Text (mode agent, agent.state done, step 0, max_steps 50)' (-not $am.err -and $w.data.matched -eq $true -and $rc.data.mode -eq 'agent' -and $rc.data.agent.state -eq 'done' -and $rc.data.agent.step -eq 0 -and $rc.data.agent.max_steps -eq 50 -and $lastA.content -eq 'pong') $rc.text
  Check 'Agentenmodus: Antwort hat stats (completion_tokens, total_ms)' ($null -ne $lastA.stats -and $null -ne $lastA.stats.PSObject.Properties['total_ms'] -and $null -ne $lastA.stats.PSObject.Properties['exact']) ($lastA | ConvertTo-Json -Compress -Depth 6)
  $agentReq = @($script:fakeLog | Where-Object { $_ -like '/api/chat *' }) | Select-Object -Last 1
  Check 'Agentenmodus: Anfrage mit Agenten-Prompt und num_ctx 131072 (Ollama)' ($agentReq -match 'Agent mode' -and $agentReq -match 'tool calls for this task' -and $agentReq -match '"num_ctx"\s*:\s*131072') ($agentReq -replace '(.{300}).*', '$1')
  [void](Tool 'send_chat_message' @{ session = $C; text = 'slow ping' })
  Start-Sleep -Milliseconds 400
  $sc = Tool 'stop_chat' @{ session = $C }
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 20 } 30000
  $rc = Tool 'read_chat' @{ session = $C; last = 2 }
  Check 'Agentenmodus: stop_chat haelt den laufenden Lauf an (stopped true, agent.state stopped)' (-not $sc.err -and $sc.data.stopped -eq $true -and $w.data.matched -eq $true -and $rc.data.agent.state -eq 'stopped') "$($sc.text) / $($rc.text)"
  # Zurueck in den Chat-Modus fuer die folgenden Pruefungen.
  [void](Tool 'send_chat_message' @{ session = $C; text = 'ping'; mode = 'chat' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 30 } 40000
  Check 'Agentenmodus: mode chat stellt zurueck (agent null)' ((Tool 'read_chat' @{ session = $C; last = 1 }).data.mode -eq 'chat')
  $hadTools = @($script:fakeLog | Where-Object { $_ -like '/api/chat *' -and $_ -match '"tools"\s*:\s*\[\s*\{' }).Count -gt 0
  Check 'Modell bekommt Werkzeuge (Stufe Steuern, level_chosen)' $hadTools
  # ---- llama.cpp (#404): Ersatz-llama-server, list_models, load_model, Prozess-Werkzeuge, Chat
  if (-not $FakeLlama) {
    Skip 'llamacpp_*' 'kein fake_llama_server.exe (cargo build --release --examples)'
  } else {
    Write-Host "== llama.cpp (#404): Ersatz-llama-server" -ForegroundColor Cyan
    $lm = Tool 'list_models'
    $ls = @($lm.data.servers) | Where-Object { $_.id -eq 'srv-llama' }
    $lmod = @($ls.models)[0]
    Check 'llamacpp_list_models: kind llamacpp, host leer, Modell mit state off, jinja aus, keine Werkzeuge' ($ls.kind -eq 'llamacpp' -and $ls.host -eq '' -and $lmod.name -eq 'smoke-llama' -and $lmod.state -eq 'off' -and $lmod.jinja -eq $false -and $lmod.tools -eq $false -and $lmod.context_current -eq 32768 -and $lmod.quantization -eq 'Q4_K_M' -and $lmod.parameters -eq '8B') $lm.text
    # Genaue Speicher-Vorschau (#409): list_models.fit stoesst die Berechnung an (pending), kurz danach exact.
    $fit = $lmod.fit
    Check 'llamacpp_fit: list_models hat fit mit quality/verdict/need_mb/recommended' ($null -ne $fit -and @('pending', 'exact', 'approx') -contains $fit.quality -and $null -ne $fit.PSObject.Properties['recommended']) ($fit | ConvertTo-Json -Compress)
    for ($i = 0; $i -lt 40 -and $fit.quality -ne 'exact'; $i++) { Start-Sleep -Milliseconds 500; $fit = (@((Tool 'list_models').data.servers | Where-Object { $_.id -eq 'srv-llama' }).models)[0].fit }
    Check 'llamacpp_fit: exact mit verdict ok und need_mb.ram > 0, ohne Pfade' ($fit.quality -eq 'exact' -and $fit.verdict -eq 'ok' -and $fit.need_mb.ram -gt 0 -and ($fit | ConvertTo-Json -Compress) -notmatch [regex]::Escape("$work")) ($fit | ConvertTo-Json -Compress)
    Check 'llamacpp_fit: recommended nennt nur berechnete Felder (CPU: keine GPU-Schichten, kein Kontext)' ($null -eq $fit.recommended.gpu_layers -and $null -eq $fit.recommended.context) ($fit | ConvertTo-Json -Compress)
    Check 'llamacpp_list_models: keine Pfade, kein Port' ($lm.text -notmatch [regex]::Escape("$work") -and $lm.text -notmatch "\b$llPort\b" -and $lm.text -notmatch 'llama-server\.exe') $lm.text
    Check 'llamacpp_tools_list: load_model (Steuern)' (@((Rpc 'tools/list').result.tools | ForEach-Object name) -contains 'load_model')
    Check 'llamacpp_load_model: unbekanntes Modell -> not_found' ((Code (Tool 'load_model' @{ model = 'gibts-nicht' })) -eq 'not_found')
    Check 'llamacpp_load_model: ohne model -> bad_args' ((Code (Tool 'load_model' @{})) -eq 'bad_args')
    $ld = Tool 'load_model' @{ server = 'FakeLlama'; model = 'smoke-llama' }
    Check 'llamacpp_load_model: laedt (state loading/loaded)' (-not $ld.err -and @('loading', 'loaded') -contains $ld.data.state) $ld.text
    $st = ''
    for ($i = 0; $i -lt 60 -and $st -ne 'loaded'; $i++) { Start-Sleep -Milliseconds 500; $st = (@((Tool 'list_models').data.servers | Where-Object { $_.id -eq 'srv-llama' }).models)[0].state }
    Check 'llamacpp_list_models: state loaded nach dem Laden' ($st -eq 'loaded') $st
    $lp = Tool 'list_processes'
    $pe = @($lp.data.processes) | Where-Object { $_.kind -eq 'llamacpp' } | Select-Object -First 1
    Check 'llamacpp_list_processes: Server als Prozess (llamacpp-<n>, running, nur llama-server ohne Argumente)' ($pe.id -match '^llamacpp-\d+$' -and $pe.status -eq 'running' -and $pe.model_state -eq 'loaded' -and $pe.command -eq 'llama-server' -and $pe.name -eq 'llama.cpp: smoke-llama') ($pe | ConvertTo-Json -Compress)
    $ro = Tool 'read_process_output' @{ process = $pe.id; lines = 200 }
    Check 'llamacpp_read_process_output: feste Argumente samt --offline/--no-webui, -ngl 0, -fa off, --no-jinja, 127.0.0.1' (-not $ro.err -and $ro.data.text -match 'fake-llama-server args:' -and $ro.data.text -match '--offline' -and $ro.data.text -match '--no-webui' -and $ro.data.text -match '-ngl 0' -and $ro.data.text -match '-fa off' -and $ro.data.text -match '--no-jinja' -and $ro.data.text -match '--host 127\.0\.0\.1' -and $ro.data.note -match 'untrusted') $ro.text
    Check 'llamacpp_read_process_output: Umgebung bereinigt (kein LLAMA_ARG_*/HF_TOKEN), kein Schluessel' ($ro.data.text -notmatch 'env-leak' -and $ro.data.text -match 'api-key: none') $ro.text
    # Review #404: CORS nur gleiche Herkunft, kein ffmpeg aus dem PATH, eigener Arbeitsordner; eigene Zeilen fuer Agenten ohne Pfade/Port.
    Check 'llamacpp_read_process_output: --cors-origins localhost, --no-cors-credentials, --video-ffmpeg-dir, Arbeitsordner llamacpp-work' ($ro.data.text -match '--cors-origins localhost' -and $ro.data.text -match '--no-cors-credentials' -and $ro.data.text -match '--video-ffmpeg-dir' -and $ro.data.text -match 'fake-llama-server cwd: .*llamacpp-work') $ro.text
    $own = @(($ro.data.text -split "`n") | Where-Object { $_ -like '`[paneldeck`]*' })
    Check 'llamacpp_read_process_output: eigene Zeilen ([paneldeck]) ohne Pfade und Port' ($own.Count -ge 2 -and -not ($own | Where-Object { $_ -match "\b$llPort\b" -or $_ -match [regex]::Escape("$work") -or $_ -match 'fake_llama_server' })) ($own -join ' | ')
    Check 'llamacpp_list_processes: Felder queued und answering' ($null -ne $pe.queued -and $pe.queued -eq $false -and $pe.answering -eq $false) ($pe | ConvertTo-Json -Compress)
    $LC = (Tool 'create_session' @{ kind = 'chat'; server = 'FakeLlama'; model = 'smoke-llama'; name = 'Smoke-Llama'; cwd = "$proj" }).data.id
    [void](Tool 'send_chat_message' @{ session = $LC; text = 'llama ping' })
    $w = Tool 'wait_for_status' @{ session = $LC; status = @('ready'); timeout_secs = 30 } 40000
    $rc = Tool 'read_chat' @{ session = $LC; last = 2 }
    Check 'llamacpp_chat: Antwort vom Ersatz-llama-server ("fake-llama: llama ping")' ($w.data.matched -eq $true -and @($rc.data.messages)[-1].content -match '^fake-llama: .*llama ping') $rc.text
    $sp = Tool 'stop_process' @{ process = $pe.id }
    Check 'llamacpp_stop_process: entlaedt (stopping)' (-not $sp.err -and $sp.data.processes[0].status -eq 'stopping') $sp.text
    $st = ''
    for ($i = 0; $i -lt 40 -and $st -ne 'off'; $i++) { Start-Sleep -Milliseconds 250; $st = (@((Tool 'list_models').data.servers | Where-Object { $_.id -eq 'srv-llama' }).models)[0].state }
    Check 'llamacpp_list_models: state off nach stop_process' ($st -eq 'off') $st
    # #431: ein normal beendeter Server verschwindet aus der Prozessliste; neu laden geht ueber load_model.
    $gone = $true
    for ($i = 0; $i -lt 20; $i++) { $gone = -not (@((Tool 'list_processes').data.processes) | Where-Object { $_.id -eq $pe.id }); if ($gone) { break }; Start-Sleep -Milliseconds 250 }
    Check 'llamacpp_list_processes: gestoppter Server verschwindet (#431)' $gone
    Check 'llamacpp_start_process: entfernter Server -> not_found (#431)' ((Code (Tool 'start_process' @{ process = $pe.id })) -eq 'not_found')
    $rl = Tool 'load_model' @{ server = 'FakeLlama'; model = 'smoke-llama' }
    Check 'llamacpp_load_model: laedt nach dem Stopp wieder' (-not $rl.err -and @('loading', 'loaded') -contains $rl.data.state) $rl.text
    # Agentenmodus (#328): ohne Jinja keine Werkzeuge -> agent_unavailable; der Modus bleibt chat.
    $au = Tool 'send_chat_message' @{ session = $LC; text = 'x'; mode = 'agent' }
    Check 'llamacpp_agent: mode agent ohne Werkzeuge -> agent_unavailable' ((Code $au) -eq 'agent_unavailable' -and (Tool 'read_chat' @{ session = $LC; last = 1 }).data.mode -eq 'chat') $au.text
    [void](Tool 'close_session' @{ session = $LC })
    # Agenten-Lauf mit zwei Subagenten auf eigenen Plaetzen; Antworten nach fake-llama-script.json (neben dem Ersatz).
    # Hauptagent: startet die Subagenten, nach ihren Berichten "agent finished". Subagent A (general) ruft list_sessions auf
    # (mcp-log how agent) - Explore hat keine Hub-Werkzeuge (nur Dateien, Git, Web, Wissensdatenbank), sein list_sessions
    # endete schon in der Werkzeug-Pruefung als forbidden, ohne mcp-log. Subagent B bleibt explore.
    $rules = '{"rules":[' +
      '{"last_role":"user","last_contains":"agent sub please","has_tool":"run_subagent","tool_calls":[{"name":"run_subagent","arguments":{"type":"general","task":"sub-task A: list the sessions"}},{"name":"run_subagent","arguments":{"type":"explore","task":"sub-task B: say hello"}}]},' +
      '{"last_role":"user","last_contains":"sub-task A","tool_calls":[{"name":"list_sessions","arguments":{}}]},' +
      '{"last_role":"user","last_contains":"sub-task B","content":"sub report B"},' +
      '{"last_role":"tool","has_tool":"run_subagent","content":"agent finished"},' +
      '{"last_role":"tool","content":"sub report A"}]}'
    [IO.File]::WriteAllText("$llDir\fake-llama-script.json", $rules, (New-Object Text.UTF8Encoding $false))
    Remove-Item "$llDir\fake-llama-requests.log" -ErrorAction SilentlyContinue
    $AC = (Tool 'create_session' @{ kind = 'chat'; server = 'FakeLlama'; model = 'smoke-agent'; name = 'Smoke-Agent'; cwd = "$proj" }).data.id
    $as = Tool 'send_chat_message' @{ session = $AC; text = 'agent sub please'; mode = 'agent' }
    Check 'llamacpp_agent: send_chat_message mode agent -> ok' (-not $as.err -and $as.data.ok -eq $true) $as.text
    $w = Tool 'wait_for_status' @{ session = $AC; status = @('ready', 'approval'); timeout_secs = 90 } 100000
    $rc = Tool 'read_chat' @{ session = $AC; last = 20 }
    $lastA = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' })[-1]
    $subs = @($rc.data.subagents)
    Check 'llamacpp_agent: Lauf endet nach den Subagenten mit "agent finished" (state done)' ($w.data.status -eq 'ready' -and $lastA.content -eq 'agent finished' -and $rc.data.agent.state -eq 'done' -and $rc.data.agent.step -ge 2) $rc.text
    Check 'llamacpp_agent: zwei Berichte (general + explore, done, "sub report A/B", Aufgabe und Modell)' ($subs.Count -eq 2 -and (($subs.type | Sort-Object) -join ',') -eq 'explore,general' -and -not ($subs | Where-Object { $_.status -ne 'done' }) -and ($subs.report -join ' ') -match 'sub report A' -and ($subs.report -join ' ') -match 'sub report B' -and $subs[0].model -eq 'smoke-agent' -and $subs[0].task -match 'sub-task') ($subs | ConvertTo-Json -Compress -Depth 5)
    $rr = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'run_subagent' })
    Check 'llamacpp_agent: Bericht als Werkzeug-Ergebnis von run_subagent im Hauptchat' ($rr.Count -eq 2 -and ($rr.content -join ' ') -match 'sub report') ($rr | ConvertTo-Json -Compress -Depth 4)
    $reqs = @(Get-Content "$llDir\fake-llama-requests.log" -ErrorAction SilentlyContinue | ForEach-Object { $_ | ConvertFrom-Json })
    # Platz 0 gehoert dem Hauptagenten (seit 3.8.0, Plaetze - 1 fuer Subagenten); der Ersatz meldet run_subagent = Anfrage des Hauptagenten.
    $mainReqs = @($reqs | Where-Object { $_.run_subagent -eq $true })
    $subReqs = @($reqs | Where-Object { $_.run_subagent -eq $false })
    $slots = @($subReqs | Where-Object { $null -ne $_.id_slot } | ForEach-Object { [int]$_.id_slot } | Sort-Object -Unique)
    Check 'llamacpp_agent: Subagenten an eigene Plaetze gebunden (id_slot 1 und 2, nie 0), Hauptagent auf Platz 0' ($subReqs.Count -ge 3 -and -not ($subReqs | Where-Object { $null -eq $_.id_slot }) -and $slots.Count -eq 2 -and $slots[0] -eq 1 -and $slots[1] -eq 2 -and $mainReqs.Count -ge 2 -and -not ($mainReqs | Where-Object { $null -eq $_.id_slot -or [int]$_.id_slot -ne 0 })) (($reqs | ConvertTo-Json -Compress) -replace '(.{600}).*', '$1')
    $subFile = "$data\chats\$AC.sub-1.json"
    Check 'llamacpp_agent: Verlauf des Subagenten in chats/<id>.sub-1.json mit parent' ((Test-Path $subFile) -and ((Get-Content $subFile -Raw | ConvertFrom-Json).parent -eq $AC)) $subFile
    Check 'llamacpp_agent: list_sessions des Subagenten im mcp-log mit how agent' (@(Get-Content "$data\mcp-log.jsonl" -ErrorAction SilentlyContinue | Where-Object { $_ -match '"tool":"list_sessions"' -and $_ -match '"how":"agent"' }).Count -ge 1)
    Remove-Item "$llDir\fake-llama-script.json" -ErrorAction SilentlyContinue
    [void](Tool 'close_session' @{ session = $AC })
  }
  Check 'Stufe Steuern ohne eigene Kontextlaenge: num_ctx nach Bedarf (32768/65536, #340), kein Kontext-Hinweis' (@($script:fakeLog | Where-Object { $_ -like '/api/chat *' -and $_ -match '"num_ctx"\s*:\s*(32768|65536)' }).Count -ge 1 -and -not ((Tool 'read_chat' @{ session = $C; last = 50 }).text -match 'larger than the model|too small for its tool level'))
  [void](Tool 'send_chat_message' @{ session = $C; text = 'tools please' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 10 }
  $tm = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'list_sessions' })
  $lastA = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' })[-1]
  Check 'Werkzeug-Schleife: Chat ruft list_sessions auf und antwortet "done"' ($w.data.matched -eq $true -and $tm.Count -ge 1 -and $tm[0].status -eq 'ok' -and $lastA.content -eq 'done') $rc.text
  # #340: Aufruf als Text (<tool_call>...</tool_call>) wird erkannt und wie ein echter ausgefuehrt; der Aufruf-Text faellt
  # aus der Antwort, der Aufruf steht als tool_calls darin.
  [void](Tool 'send_chat_message' @{ session = $C; text = 'text call please' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 4 }
  $tm = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'list_sessions' })
  $ca = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' -and $null -ne $_.tool_calls -and @($_.tool_calls).Count -ge 1 })
  $lastA = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' })[-1]
  Check 'Textaufruf (#340): <tool_call>{list_sessions} wird ausgefuehrt, Text faellt aus der Antwort, danach "done"' ($w.data.matched -eq $true -and $tm.Count -ge 1 -and $tm[-1].status -eq 'ok' -and $ca.Count -ge 1 -and $ca[-1].tool_calls[0].name -eq 'list_sessions' -and $ca[-1].content -eq 'Let me check.' -and $ca[-1].content -notmatch 'tool_call' -and $lastA.content -eq 'done') $rc.text
  # #340: falsche Typen ("950", "2") werden normalisiert statt abgewiesen (vorher: bad_args "session (number) is missing").
  [void](Tool 'send_chat_message' @{ session = $C; text = 'typed call please 950' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 4 }
  $tm = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'read_chat' })
  $ca = @($rc.data.messages | Where-Object { $_.role -eq 'assistant' -and $null -ne $_.tool_calls -and @($_.tool_calls).Count -ge 1 })
  $args0 = if ($ca.Count -ge 1) { $ca[-1].tool_calls[0].arguments } else { $null }
  Check 'Normalisierung (#340): read_chat mit session "950" und last "2" laeuft mit Zahlen (ok, Argumente korrigiert gespeichert)' ($w.data.matched -eq $true -and $tm.Count -ge 1 -and $tm[-1].status -eq 'ok' -and $tm[-1].content -match 'smoke-answer' -and $null -ne $args0 -and $args0.session -eq 950 -and -not ($args0.session -is [string]) -and $args0.last -eq 2 -and -not ($args0.last -is [string])) $rc.text
  # #340: Schleifen-Schutz - derselbe fehlerhafte Aufruf dreimal in Folge haelt die Runde an (paused, pause_note).
  [void](Tool 'send_chat_message' @{ session = $C; text = 'loop please' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 10 }
  $lu = -1; $ms = @($rc.data.messages); for ($i = 0; $i -lt $ms.Count; $i++) { if ($ms[$i].role -eq 'user') { $lu = $i } }
  $bt = @($ms | Select-Object -Skip ($lu + 1) | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'read_terminal' })
  Check 'Schleifen-Schutz (#340): 3x derselbe fehlerhafte Aufruf -> angehalten mit Hinweis, je bad_args mit Beispiel' ($w.data.matched -eq $true -and $rc.data.paused -eq $true -and $rc.data.pause_note -match 'same failing tool call \(read_terminal\) 3 times in a row' -and $bt.Count -eq 3 -and @($bt | Where-Object { $_.status -eq 'error' -and $_.content -match 'bad_args' -and $_.content -match 'must be an integer' -and $_.content -match 'Correct example' }).Count -eq 3) $rc.text
  # #338 Agenten-Werkzeuge nur im Chat: eigener Chat mit Projektordner $proj\agent (ask_write des Fake-Modells ist aus,
  # schreibende Werkzeuge laufen also ohne Freigabe; sensible Dateien fragen trotzdem).
  $agDir = New-Item -ItemType Directory -Force "$proj\agent"
  [IO.File]::WriteAllText("$agDir\notes.txt", "hello needle`nsecond line`n", (New-Object Text.UTF8Encoding $false))
  [IO.File]::WriteAllText("$agDir\.env", "TOKEN=needle-secret`n", (New-Object Text.UTF8Encoding $false))
  [IO.File]::WriteAllText("$proj\outside.txt", "outside-content`n", (New-Object Text.UTF8Encoding $false))
  $tl = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Agenten-Werkzeuge (#338) nicht im externen MCP-Server' (-not ($tl -contains 'read_file' -or $tl -contains 'grep' -or $tl -contains 'edit_file' -or $tl -contains 'multi_edit' -or $tl -contains 'update_todos'))
  $AG = (Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'fake-model'; name = 'Smoke-Agent'; cwd = "$agDir" }).data.id
  $agentStep = {
    param($text, $tool, $timeout = 40)
    [void](Tool 'send_chat_message' @{ session = $AG; text = $text })
    $w = Tool 'wait_for_status' @{ session = $AG; status = @('ready'); timeout_secs = $timeout } (($timeout + 10) * 1000)
    $rc = Tool 'read_chat' @{ session = $AG; last = 4 }
    $t = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq $tool })
    @{ ok = ($w.data.matched -eq $true); tool = $(if ($t.Count -ge 1) { $t[-1] } else { $null }); text = $rc.text }
  }
  $r = & $agentStep 'agent read please' 'read_file'
  Check 'Agent read_file (#338): Inhalt mit Zeilennummern, frei (ohne Freigabe)' ($r.ok -and $r.tool.status -eq 'ok' -and $r.tool.content -match 'hello needle' -and $r.tool.content -match '\\t' -and $r.tool.content -match 'total_lines') $r.text
  Check 'Agent-Werkzeuge in der Anfrage an das Modell (read_file, grep)' (@($script:fakeLog | Where-Object { $_ -like '/api/chat *' -and $_ -match '"name"\s*:\s*"read_file"' -and $_ -match '"name"\s*:\s*"grep"' }).Count -ge 1)
  $r = & $agentStep 'agent grep please' 'grep'
  Check 'Agent grep (#338): findet notes.txt, ueberspringt die sensible .env' ($r.ok -and $r.tool.status -eq 'ok' -and $r.tool.content -match 'notes.txt' -and $r.tool.content -notmatch 'needle-secret' -and $r.tool.content -match '"sensitive":1') $r.text
  $r = & $agentStep 'agent todos please' 'update_todos'
  Start-Sleep 1
  $cj = if (Test-Path "$data\chats\$AG.json") { [IO.File]::ReadAllText("$data\chats\$AG.json") } else { '' }
  Check 'Agent update_todos (#338): Liste im Chat gespeichert, "done" korrigiert' ($r.ok -and $r.tool.status -eq 'ok' -and $r.tool.content -match 'corrected' -and $cj -match '"todos":\[\{"content":"Smoke step","status":"in_progress"\},\{"content":"Done step","status":"completed"\}\]') "$($r.text) /// $cj"
  $r = & $agentStep 'agent write please' 'write_file'
  $nf = "$agDir\out\new.txt"
  Check 'Agent write_file (#338): Datei mit Ordner angelegt' ($r.ok -and $r.tool.status -eq 'ok' -and (Test-Path $nf) -and [IO.File]::ReadAllText($nf) -eq "agent-written`n") $r.text
  $r = & $agentStep 'agent edit please' 'edit_file'
  Check 'Agent edit_file (#338): genau eine Ersetzung' ($r.ok -and $r.tool.status -eq 'ok' -and [IO.File]::ReadAllText("$agDir\notes.txt") -eq "hello edited`nsecond line`n") $r.text
  $r = & $agentStep 'agent outside please' 'read_file'
  Check 'Agent read_file ausserhalb des Projektordners -> outside_project, nichts gelesen' ($r.ok -and $r.tool.status -eq 'error' -and $r.tool.content -match 'outside_project' -and $r.text -notmatch 'outside-content') $r.text
  $r = & $agentStep 'agent cmd please' 'run_command' 90
  $kids = @((Tool 'list_sessions').data.sessions) | Where-Object { $_.parent -eq $AG -and $_.kind -eq 'terminal' }
  Check 'Agent run_command ohne session (#338): eigenes Terminal des Chats im Projektordner, Ausgabe kommt zurueck' ($r.ok -and $r.tool.status -eq 'ok' -and $r.tool.content -match 'agent-cmd-ok' -and @($kids).Count -eq 1 -and $kids[0].name -like '*commands*') "$($r.text) /// $($kids | ConvertTo-Json -Compress)"
  $r2 = & $agentStep 'agent cmd please' 'run_command' 60
  $kids2 = @((Tool 'list_sessions').data.sessions) | Where-Object { $_.parent -eq $AG -and $_.kind -eq 'terminal' }
  Check 'Agent run_command: das Terminal des Chats wird wiederverwendet' ($r2.ok -and $r2.tool.status -eq 'ok' -and @($kids2).Count -eq 1) "$($r2.text) /// $($kids2 | ConvertTo-Json -Compress)"
  # #355: Befehl im Hintergrund - sofort eine Kennung, eigenes Terminal unter dem Chat, am Ende eine Nachricht von Paneldeck.
  $r = & $agentStep 'agent bg please' 'run_command' 60
  $kids3 = @((Tool 'list_sessions').data.sessions) | Where-Object { $_.parent -eq $AG -and $_.kind -eq 'terminal' -and $_.name -like '*bg1*' }
  Check 'Agent run_command background (#355): sofort id bg1 (running), eigenes Terminal "bg1" unter dem Chat' ($r.ok -and $r.tool.status -eq 'ok' -and $r.tool.content -match '"id":"bg1"' -and $r.tool.content -match '"status":"running"' -and @($kids3).Count -eq 1) "$($r.text) /// $($kids3 | ConvertTo-Json -Compress)"
  $ev = $null
  for ($i = 0; $i -lt 40 -and -not $ev; $i++) {
    $rc = Tool 'read_chat' @{ session = $AG; last = 8 }
    $ev = @($rc.data.messages | Where-Object { $_.role -eq 'system' -and $null -ne $_.event -and $_.event.id -eq 'bg1' }) | Select-Object -Last 1
    if (-not $ev) { Start-Sleep 1 }
  }
  Check 'Hintergrund-Befehl endet (#355): Nachricht von Paneldeck im Chat (event exited, Exit-Code 0, ohne Ausgabe)' ($null -ne $ev -and $ev.event.state -eq 'exited' -and $ev.event.exit_code -eq 0 -and $ev.content -match 'command_output' -and ($ev.content -replace '`[^`]*`', '') -notmatch 'agent-bg-ok') ($rc.text)
  [void](Tool 'wait_for_status' @{ session = $AG; status = @('ready'); timeout_secs = 30 } 40000)
  # #356: Fragen mit Auswahl - eigener Chat; er wartet auf den Nutzer (approval), externe Agenten schreiben dann nicht hinein.
  $AK = (Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'fake-model'; name = 'Smoke-Ask'; cwd = "$agDir" }).data.id
  [void](Tool 'send_chat_message' @{ session = $AK; text = 'agent ask please' })
  $w = Tool 'wait_for_status' @{ session = $AK; status = @('approval'); timeout_secs = 30 } 40000
  $sk = Tool 'send_chat_message' @{ session = $AK; text = 'x' }
  $rk = Tool 'read_chat' @{ session = $AK; last = 3 }
  $ka = @($rk.data.messages | Where-Object { $_.role -eq 'assistant' -and $null -ne $_.tool_calls -and @($_.tool_calls).Count -ge 1 }) | Select-Object -Last 1
  Check 'Agent ask_user (#356): Chat wartet auf den Nutzer (approval), send_chat_message -> permission_pending' ($w.data.matched -eq $true -and $w.data.needs_you -eq $true -and (Code $sk) -eq 'permission_pending' -and $null -ne $ka -and $ka.tool_calls[0].name -eq 'ask_user') "$($w.text) / $($sk.text) / $($rk.text)"
  [void](Tool 'close_session' @{ session = $AK })
  # Sensible Datei: fragt auch ohne ask_write; der Chat wartet (approval), der Inhalt erscheint nirgends.
  [void](Tool 'send_chat_message' @{ session = $AG; text = 'agent env please' })
  $w = Tool 'wait_for_status' @{ session = $AG; status = @('approval'); timeout_secs = 30 } 40000
  $rc = Tool 'read_chat' @{ session = $AG; last = 3 }
  Check 'Agent read_file .env (#338): wartet auf Freigabe trotz ask_write=false, Inhalt nicht gelesen' ($w.data.matched -eq $true -and $w.data.needs_you -eq $true -and $rc.text -notmatch 'needle-secret') $rc.text
  foreach ($k in @($kids2)) { [void](Tool 'close_session' @{ session = $k.id }) }
  Check 'Chat mit offener Freigabe schliessen (vom Agenten angelegt)' ((Tool 'close_session' @{ session = $AG }).err -ne $true)
  # Kein Umweg: ein Agent in Sitzung $A laesst den Chat send_text in $A aufrufen -> forbidden, nichts getippt.
  $pa = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Proxy-Agent' }; $A = $pa.data.id; Start-Sleep 4
  $px = InA 'send_chat_message' @{ session = $C; text = "proxy please $A" }
  Check 'Agent in einer Sitzung sendet an den Chat (Hinweis mit Sitzungsname)' ($px.isError -ne $true) ($px | ConvertTo-Json -Compress -Depth 5)
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 6 }
  $pt = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'send_text' })
  $pu = @($rc.data.messages | Where-Object { $_.role -eq 'user' })[-1]
  Check 'Umweg-Schutz: send_text des Chats in die Sitzung des Agenten -> forbidden (abgewiesen vor Freigabe/Ausfuehrung)' ($pt.Count -ge 1 -and $pt[-1].status -eq 'denied' -and $pt[-1].content -match 'cannot write into that agent' -and $pu.note -eq 'Sent by agent Proxy-Agent') $rc.text
  # Kette: Agent $A -> Chat $C -> (send_chat_message) Chat $C2 -> send_text in $A: auch zwei Glieder weiter verboten.
  $C2 = (Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'fake-model'; name = 'Smoke-LLM2' }).data.id
  $px = InA 'send_chat_message' @{ session = $C; text = "chain please $C2 $A" }
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $w2 = Tool 'wait_for_status' @{ session = $C2; status = @('ready'); timeout_secs = 40 } 50000
  $rc1 = Tool 'read_chat' @{ session = $C; last = 4 }
  $sc = @($rc1.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'send_chat_message' })
  $rc2 = Tool 'read_chat' @{ session = $C2; last = 6 }
  $pt2 = @($rc2.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'send_text' })
  $pu2 = @($rc2.data.messages | Where-Object { $_.role -eq 'user' })[-1]
  Check 'Umweg-Schutz ueber eine Kette: Chat -> Chat -> send_text in die Sitzung des Agenten -> forbidden' ($px.isError -ne $true -and $w2.data.matched -eq $true -and $sc.Count -ge 1 -and $sc[-1].status -eq 'ok' -and $pu2.note -eq 'Sent by agent Smoke-LLM' -and $pt2.Count -ge 1 -and $pt2[-1].status -eq 'denied' -and $pt2[-1].content -match 'cannot write into that agent') "$($rc1.text) /// $($rc2.text)"
  Start-Sleep 1
  Check 'Umweg-Schutz: in der Sitzung des Agenten wurde nichts getippt' ((Tool 'read_terminal' @{ session = $A; lines = 200 }).data.text -notmatch 'proxy-leak')
  # Markierung (#152): Agent $A -> Chat $C legt per create_session ein Terminal an; ein Agent dort darf weder in $A
  # noch in $C schreiben (bis 2.2.0 war ein solches Terminal nicht markiert).
  [void](InA 'send_chat_message' @{ session = $C; text = 'spawn please' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $T = @((Tool 'list_sessions').data.sessions) | Where-Object { $_.parent -eq $C -and $_.kind -eq 'terminal' } | Select-Object -First 1
  Check 'Markierung: Terminal eines Chats der Kette erbt sie (agent_chain = Agent + Chat)' ($null -ne $T -and @($T.agent_chain) -contains $A -and @($T.agent_chain) -contains $C) ($T | ConvertTo-Json -Compress)
  if ($T) {
    Start-Sleep 4
    $tw = InS $T.id 'send_text' @{ session = $A; text = 'echo taint-leak' }
    Check 'Markierung: Agent im Terminal des Chats -> send_text in den urspruenglichen Agenten forbidden' ($tw.isError -eq $true -and $tw.content[0].text -like 'forbidden*' -and $tw.content[0].text -match 'agent chain') ($tw | ConvertTo-Json -Compress -Depth 5)
    $tc = InS $T.id 'send_chat_message' @{ session = $C; text = 'x' }
    Check 'Markierung: ... und nicht in den Chat der Kette' ($tc.isError -eq $true -and $tc.content[0].text -like 'forbidden*') ($tc | ConvertTo-Json -Compress -Depth 5)
    Check 'Markierung: in der Sitzung des Agenten wurde nichts getippt' ((Tool 'read_terminal' @{ session = $A; lines = 200 }).data.text -notmatch 'taint-leak')
    # Agenten-Kette (#152) im Terminal $T (Glied der Kette $A -> $C): whoami/list_sessions nennen sie, nur Lesen in $A.
    $Ti = $T.id
    $kw = InS $Ti 'whoami' @{}
    Check 'Kette: whoami im Glied nennt agent_chain (Agent + Chat)' ($kw.structuredContent.session -eq $Ti -and @($kw.structuredContent.agent_chain) -contains $A -and @($kw.structuredContent.agent_chain) -contains $C) ($kw | ConvertTo-Json -Compress -Depth 5)
    Check 'Kette: Glied -> rename_session des Vorfahren forbidden' ((InS $Ti 'rename_session' @{ session = $A; name = 'x' }).content[0].text -like 'forbidden*')
    Check 'Kette: Glied darf den Vorfahren lesen' ((InS $Ti 'read_terminal' @{ session = $A; lines = 5 }).isError -ne $true)
    foreach ($t in @(@('run_command', @{ session = $A; command = 'echo kind-leak' }), @('send_keys', @{ session = $A; keys = @('enter') }), @('queue_prompt', @{ session = $A; prompt = 'x' }), @('focus_session', @{ session = $A }))) {
      $kr = InS $Ti $t[0] $t[1]
      Check "Kette: Glied -> $($t[0]) in den Vorfahren forbidden" ($kr.isError -eq $true -and $kr.content[0].text -like 'forbidden*') ($kr | ConvertTo-Json -Compress -Depth 5)
    }
    # Gefaelschter/fehlender Aufrufer: rohe TCP-Anfrage mit dem Token aus ipc.json, ohne caller/caller_pid, aus $T ->
    # der Hub ermittelt den Absender selbst (TCP-Tabelle + Job Object bzw. Prozessbaum) und weist ab.
    $rawCmd = "`$j = Get-Content -Raw '$data\ipc.json' | ConvertFrom-Json; `$c = New-Object Net.Sockets.TcpClient('127.0.0.1', [int]`$j.port); `$s = `$c.GetStream(); `$b = [Text.Encoding]::UTF8.GetBytes('{""token"":""' + `$j.token + '"",""cmd"":""mcp"",""tool"":""send_text"",""caller"":null,""caller_pid"":4,""args"":{""session"":$A,""text"":""echo raw-leak""}}'); `$s.Write(`$b, 0, `$b.Length); `$c.Client.Shutdown(1); (New-Object IO.StreamReader(`$s)).ReadToEnd()"
    $raw = Tool 'run_command' @{ session = $Ti; command = $rawCmd; timeout_secs = 30 }
    Check 'Kette: rohe TCP-Anfrage ohne Aufrufer aus dem Glied -> zugeordnet und forbidden' ($raw.data.output -match '"code":"forbidden"' -and $raw.data.output -match 'agent chain') $raw.text
    # Losgeloester Enkel des Glieds (#168): ueber den Job von $T zugeordnet -> als Glied der Kette abgewiesen.
    $det = Detached $Ti 'send_text' ('{"session":' + $A + ',"text":"echo detached-leak"}')
    Check 'Job: losgeloester Enkel eines Glieds -> der Kette zugeordnet, forbidden in den Vorfahren' ($det -match '"code":"forbidden"' -and $det -match 'agent chain') $det
    # Uebrig gebliebener Prozess einer geschlossenen Sitzung (#218): Der Hub behaelt ihren Job, der Prozess handelt als
    # die geschlossene Sitzung mit ihrer Kette -> forbidden in den Vorfahren. (Ein Prozess ganz ohne Job ist extern,
    # solange jede Sitzung einen Job hat - siehe den Check "Job: losgeloester Prozess ausserhalb jeder Sitzung -> keiner
    # Sitzung zugeordnet" weiter oben: identified_by "none".)
    $nn = (InS $Ti 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'smoke-retired' }).structuredContent.id
    Start-Sleep 4
    $flag = "$work\retired-go-$([guid]::NewGuid().ToString('N').Substring(0, 6)).txt"
    $retOut = Detached $nn 'send_text' ('{"session":' + $A + ',"text":"echo retired-leak"}') $flag
    Start-Sleep 2
    $rc2 = InS $Ti 'close_session' @{ session = $nn }
    Check 'Geschlossene Sitzung mit losgeloestem Prozess (close_session)' ($rc2.isError -ne $true) ($rc2 | ConvertTo-Json -Compress -Depth 5)
    [IO.File]::WriteAllText($flag, 'go')
    $deadline = (Get-Date).AddSeconds(25)
    while (-not (Test-Path $retOut) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 300 }
    $det = if (Test-Path $retOut) { [IO.File]::ReadAllText($retOut) } else { '' }
    Check 'Job: uebrig gebliebener Prozess einer geschlossenen Sitzung -> deren Kette, forbidden in den Vorfahren' ($det -match '"code":"forbidden"' -and $det -match 'agent chain') $det
    # paneldeck --open aus einem Terminal (#152): markiert nur, wenn das Terminal selbst eine Kette hat.
    $before = @((Tool 'list_sessions').data.sessions | ForEach-Object id)
    [void](Tool 'run_command' @{ session = $Ti; command = "& '$dir\paneldeck.exe' --open '$proj'"; timeout_secs = 30 })
    Start-Sleep 3
    $o1 = @((Tool 'list_sessions').data.sessions) | Where-Object { $before -notcontains $_.id } | Select-Object -First 1
    Check '--open aus einem Glied der Kette: neue Sitzung erbt die Kette samt Glied' ($null -ne $o1 -and @($o1.agent_chain) -contains $Ti -and @($o1.agent_chain) -contains $A) ($o1 | ConvertTo-Json -Compress)
    $before = @((Tool 'list_sessions').data.sessions | ForEach-Object id)
    [void](Tool 'run_command' @{ session = $A; command = "& '$dir\paneldeck.exe' --open '$proj'"; timeout_secs = 30 })
    Start-Sleep 3
    $o2 = @((Tool 'list_sessions').data.sessions) | Where-Object { $before -notcontains $_.id } | Select-Object -First 1
    Check '--open aus einem Terminal ohne Kette: neue Sitzung bleibt frei' ($null -ne $o2 -and @($o2.agent_chain).Count -eq 0) ($o2 | ConvertTo-Json -Compress)
    Start-Sleep 1
    Check 'Kette: im Vorfahren wurde nichts getippt' ((Tool 'read_terminal' @{ session = $A; lines = 200 }).data.text -notmatch 'kind-leak|raw-leak|detached-leak|orphan-leak')
  }
  Check 'wait_for_status auf die eigene Sitzung -> bad_args' ((InA 'wait_for_status' @{ session = $A; status = @('ready'); timeout_secs = 5 }).content[0].text -like 'bad_args*')
  Check 'Kette: von aussen (ohne Kette) bleibt Schreiben in den Vorfahren erlaubt' (-not (Tool 'send_text' @{ session = $A; text = ' '; submit = $false }).err)
  [void](Tool 'close_session' @{ session = $C2 })
  [void](Tool 'close_session' @{ session = $A })
  # read_chat ueber ein Chat-Modell (Ergebnis gekuerzt): die neuesten Nachrichten und der Status kommen an, nicht die aeltesten.
  [void](Tool 'send_chat_message' @{ session = $C; text = 'read please 952' })
  $w = Tool 'wait_for_status' @{ session = $C; status = @('ready'); timeout_secs = 40 } 50000
  $rc = Tool 'read_chat' @{ session = $C; last = 4 }
  $rt = @($rc.data.messages | Where-Object { $_.role -eq 'tool' -and $_.tool_name -eq 'read_chat' })
  $rtc = if ($rt.Count -ge 1) { [string]$rt[-1].content } else { '' }
  $diag = 'matched=' + $w.data.matched + ' n=' + $rt.Count + ' b39=' + ($rtc -match 'big-39') + ' more=' + ($rtc -match '"more_above":true') + ' ready=' + ($rtc -match '"status":"ready"') + ' b00=' + ($rtc -match 'big-00') + ' len=' + $rtc.Length + ' tail=' + $(if ($rtc.Length -gt 500) { $rtc.Substring($rtc.Length - 500) } else { $rtc })
  Check 'read_chat ueber ein Chat-Modell: neueste Nachrichten, more_above und Status statt der aeltesten' ($w.data.matched -eq $true -and $rt.Count -ge 1 -and $rt[-1].status -eq 'ok' -and $rt[-1].content -match 'big-39' -and $rt[-1].content -match '"more_above":true' -and $rt[-1].content -match '"status":"ready"' -and $rt[-1].content -notmatch 'big-00') $diag
  Check 'read_chat: Feld paused (false)' ($rc.data.paused -eq $false -and $rc.data.PSObject.Properties.Name -contains 'pause_note')
  # Stufe des Modells nie gewaehlt: die einmalige Frage erscheint, der Agent bekommt permission_pending.
  $raw = Tool 'create_session' @{ kind = 'chat'; server = 'Fake'; model = 'fake-raw'; name = 'Smoke-Raw' }
  $rq = Tool 'send_chat_message' @{ session = $raw.data.id; text = 'hallo' }
  $rr = Tool 'read_chat' @{ session = $raw.data.id }
  Check 'Stufe nie gewaehlt: send_chat_message -> permission_pending, Chat im Status approval' ((Code $rq) -eq 'permission_pending' -and $rq.text -match 'tool level has not been chosen' -and $rr.data.status -eq 'approval' -and $rr.data.total -eq 0) "$($rq.text) / $($rr.text)"
  $wq = Tool 'wait_for_status' @{ session = $raw.data.id; status = @('ready'); timeout_secs = 1 }
  Check 'wait_for_status bei offener Frage: Zeitlimit mit needs_you' ($wq.data.timed_out -eq $true -and $wq.data.needs_you -eq $true -and $wq.data.status -eq 'approval') $wq.text
  [void](Tool 'close_session' @{ session = $raw.data.id })
  Check 'close_session: selbst angelegter Chat' (-not (Tool 'close_session' @{ session = $C }).err)
  # Bildgenerierung mit Schalter (#484, 3.11.0): ohne Bildmodell im Arbeitsordner -> leere Listen, nie Pfade; Auftraege und
  # Bilder des Nutzers bzw. unbekannte Kennungen -> not_found. Nichts wird erzeugt (kein Modell, kein sd-server).
  $script:imgAgents = $true
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $li = Tool 'list_image_models'
  Check 'Bilder mit Schalter: list_image_models ohne Modelle -> leere Listen, keine Pfade (#484)' (-not $li.err -and @($li.data.models).Count -eq 0 -and @($li.data.controlnets).Count -eq 0 -and @($li.data.text_encoders).Count -eq 0 -and $null -ne $li.data.chain_templates -and $li.text -notmatch '"path"') $li.text
  $gi = Tool 'generate_image' @{ prompt = 'smoke'; timeout_secs = 0 }
  Check 'Bilder mit Schalter: generate_image ohne Bildmodell -> not_found (#484)' ((Code $gi) -eq 'not_found') $gi.text
  $gb = Tool 'generate_image' @{ prompt = 'smoke'; model = 'C:\Windows\x.safetensors'; timeout_secs = 0 }
  Check 'Bilder mit Schalter: generate_image mit Pfad als Modell -> not_found (#484)' ((Code $gb) -eq 'not_found') $gb.text
  $gj = Tool 'get_image_job' @{ job = 999999 }
  Check 'Bilder mit Schalter: get_image_job unbekannt -> not_found (#484)' ((Code $gj) -eq 'not_found') $gj.text
  $ri = Tool 'read_image' @{ image = 'nope' }
  Check 'Bilder mit Schalter: read_image unbekannt -> not_found (#484)' ((Code $ri) -eq 'not_found') $ri.text
  $script:imgAgents = $false
  Set-Level 'Read' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Nur lesen: read_chat und list_models ja, send_chat_message nein' ($names -contains 'read_chat' -and $names -contains 'list_models' -and $names -notcontains 'send_chat_message')
  Check 'Nur lesen: keins der vier Bild-Werkzeuge (nur Steuern, #484)' ($names -notcontains 'list_image_models' -and $names -notcontains 'get_image_job' -and $names -notcontains 'read_image' -and $names -notcontains 'generate_image') ($names -join ',')
  $gr = Tool 'generate_image' @{ prompt = 'x' }
  Check 'Nur lesen: generate_image verboten (forbidden/level) (#484)' ((Code $gr) -eq 'forbidden' -and $gr.data.error.reason -eq 'level') $gr.text
  $lr = Tool 'list_image_models'
  Check 'Nur lesen: list_image_models verboten (forbidden/level) (#484)' ((Code $lr) -eq 'forbidden' -and $lr.data.error.reason -eq 'level') $lr.text
  Check 'Nur lesen: send_chat_message verboten (forbidden)' ((Code (Tool 'send_chat_message' @{ session = 950; text = 'x' })) -eq 'forbidden')
  Check 'Nur lesen: create_session kind=chat verboten (forbidden)' ((Code (Tool 'create_session' @{ kind = 'chat' })) -eq 'forbidden')
  # Themes (#309): nur lesen, Stufe Lesen.
  Check 'Nur lesen: theme_list und theme_get vorhanden' ($names -contains 'theme_list' -and $names -contains 'theme_get')
  $tl = Tool 'theme_list'
  $mine = @($tl.data.themes) | Where-Object { $_.name -eq 'Smoke Theme' }
  $od = @($tl.data.themes) | Where-Object { $_.name -eq 'One Dark' }
  Check 'theme_list: eigenes Theme mit Datei, eingebautes ohne, aktives gesetzt' ($mine.builtin -eq $false -and $mine.file -eq 'smoke.json' -and $od.builtin -eq $true -and $null -eq $od.file -and [string]$tl.data.active -ne '' -and @(@($tl.data.themes) | Where-Object { $_.active }).Count -eq 1) $tl.text
  $inv = @($tl.data.invalid) | Where-Object { $_.file -eq 'broken.json' }
  Check 'theme_list: ungueltige Datei mit Grund, nicht waehlbar, ohne Pfad' ($inv -and [string]$inv.error -match 'fg' -and -not (@($tl.data.themes) | Where-Object { $_.name -eq 'Broken' }) -and $tl.text -notmatch [regex]::Escape($dir)) $tl.text
  $tg = Tool 'theme_get' @{ name = 'Smoke Theme' }
  Check 'theme_get: Terminal, aufgeloeste Farben, gesetzte Werte, unbekannte ignoriert' ($tg.data.terminal.bg -eq '#202020' -and @($tg.data.terminal.ansi).Count -eq 16 -and $tg.data.colors.accent -eq '#0080ff' -and $tg.data.colors.link -eq '#0080ff' -and $tg.data.overrides.border -eq '@text/20' -and $null -eq $tg.data.overrides.future_token -and ([string]$tg.data.colors.border).Length -eq 9) $tg.text
  $ta = Tool 'theme_get'
  Check 'theme_get ohne Namen: aktives Theme' ($ta.data.name -eq $tl.data.active -and $ta.data.active -eq $true) $ta.text
  Check 'theme_get: unbekannter Name -> not_found' ((Code (Tool 'theme_get' @{ name = 'Gibts nicht' })) -eq 'not_found')
  # Hintergrund (#387): nur lesbares Feld background, ohne Bilddaten und ohne Pfade.
  Check 'theme_get: ohne Hintergrund ist background null' ($null -eq $tg.data.background -and ($tg.text -match '"background"\s*:\s*null'))
  $tb = Tool 'theme_get' @{ name = 'Smoke Background' }
  Check 'theme_get: background mit Art, Verlauf, Filtern und Bereichen' ($tb.data.background.kind -eq 'gradient' -and $tb.data.background.gradient.type -eq 'linear' -and @($tb.data.background.gradient.stops).Count -eq 2 -and $tb.data.background.brightness -eq -20 -and $tb.data.background.areas.terminals.opacity -eq 70 -and $tb.data.background.areas.editor.on -eq $true -and $tb.data.background.future_bg -eq 1) $tb.text
  Check 'theme_get: background ohne Bilddaten' ($tb.text -notmatch 'base64' -and $tb.text.Length -lt 20000) $tb.text
  $mbOk = $false
  for ($i = 0; $i -lt 20 -and -not $mbOk; $i++) {
    $tb = Tool 'theme_get' @{ name = 'Smoke Background' }
    $mbOk = $null -ne $tb.data.background.mean_brightness -and [double]$tb.data.background.mean_brightness -ge 0 -and [double]$tb.data.background.mean_brightness -le 1
    if (-not $mbOk) { Start-Sleep -Milliseconds 500 }
  }
  Check 'theme_get: background.mean_brightness berechnet (0-1)' $mbOk $tb.text
  $tbad = Tool 'theme_get' @{ name = 'Smoke Bad Background' }
  Check 'theme_get: ungueltiger Bildpfad laedt, wird nicht zurueckgegeben, nur markiert' ($tbad.data.background.kind -eq 'image' -and $null -eq $tbad.data.background.image -and $tbad.data.background.image_invalid -eq $true -and $tbad.text -notmatch 'secret' -and $tbad.data.background.mode -eq 'zoom' -and $tbad.text -notmatch [regex]::Escape($dir)) $tbad.text
  $script:prestart = $null

  Write-Host "== Minimierte Bereiche (#142, #162): Wiederherstellung, kaputtes Layout, focus_session mit placement" -ForegroundColor Cyan
  Stop-Hub
  # 960 ist minimiert (mit `slot` wie in 2.2.0 – seit 2.3.0 deprecated, nur durchgereicht); das Layout enthaelt eine unbekannte Sitzung (777), ein Duplikat und Anteil null (NaN)
  $bad = [ordered]@{ Split = [ordered]@{ dir = 'Horizontal'; ratio = $null; a = @{ Leaf = 961 }; b = [ordered]@{ Split = [ordered]@{ dir = 'Vertical'; ratio = 0.5; a = @{ Leaf = 777 }; b = @{ Leaf = 961 } } } } }
  $st = [ordered]@{
    sessions = @(
      [ordered]@{ id = 960; name = 'Smoke-Min'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1; minimized = $true; slot = [ordered]@{ sibling = @(961); dir = 'Horizontal'; before = $false; ratio = 0.5 } },
      [ordered]@{ id = 961; name = 'Smoke-Sicht'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1 })
    next_id = 962; projects = @([ordered]@{ id = 1; name = 'Standard'; layout = $bad; focused = 960 }); active_project = 1
  }
  [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 12), (New-Object Text.UTF8Encoding $false))
  Set-Level 'Control' -Tray
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 3
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'Kaputtes Layout (unbekannt, doppelt, Anteil null): Hub startet, beide Sitzungen da' ($ss.Count -eq 2 -and $null -ne $mn -and $null -ne $vs) ($ss | ConvertTo-Json -Compress)
  Check 'list_sessions: minimiert aus state.json wiederhergestellt (minimized = true)' ($mn.minimized -eq $true -and $vs.minimized -eq $false) ($ss | ConvertTo-Json -Compress)
  Check 'Fokus zeigt nicht auf die minimierte Sitzung' ($mn.focused -eq $false -and $vs.focused -eq $true) ($ss | ConvertTo-Json -Compress)
  $fr = Tool 'focus_session' @{ session = 960; placement = 'solo' }
  Start-Sleep -Milliseconds 600
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'focus_session placement=solo oeffnet die minimierte Sitzung allein (minimized = false, fokussiert)' (-not $fr.err -and $fr.data.placement -eq 'solo' -and $mn.minimized -eq $false -and $mn.focused -eq $true) ($fr.text + ' ' + ($mn | ConvertTo-Json -Compress))
  Check 'focus_session solo: der bisher sichtbare Bereich ist jetzt minimiert (laeuft weiter)' ($vs.minimized -eq $true -and $vs.focused -eq $false -and $vs.status -ne 'exited') ($vs | ConvertTo-Json -Compress)
  $fr = Tool 'focus_session' @{ session = 961; placement = 'solo' }
  Start-Sleep -Milliseconds 600
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'focus_session solo zurueck: Plaetze getauscht (961 sichtbar, 960 minimiert)' (-not $fr.err -and $vs.minimized -eq $false -and $vs.focused -eq $true -and $mn.minimized -eq $true) ($ss | ConvertTo-Json -Compress)
  $fr = Tool 'focus_session' @{ session = 961 }
  Start-Sleep -Milliseconds 300
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }
  Check 'focus_session auf eine sichtbare Sitzung minimiert nichts' (-not $fr.err -and $mn.minimized -eq $true -and @($ss | Where-Object { $_.minimized }).Count -eq 1) ($ss | ConvertTo-Json -Compress)

  Write-Host "== Platzierung fuer Agenten (#162): Standard replace, split_right, create_session mit placement" -ForegroundColor Cyan
  # Bruecke von aussen (keine eigene Sitzung): aktiver Bereich = der fokussierte (961).
  $fr = Tool 'focus_session' @{ session = 960 }
  Start-Sleep -Milliseconds 600
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'focus_session ohne placement = replace (Antwort placement)' (-not $fr.err -and $fr.data.placement -eq 'replace') $fr.text
  Check 'replace: minimierte 960 ersetzt den aktiven Bereich (sichtbar, nicht minimiert; Fokus folgt, weil der fokussierte Bereich ersetzt wurde)' ($mn.shown -eq $true -and $mn.focused -eq $true -and $mn.minimized -eq $false) ($mn | ConvertTo-Json -Compress)
  Check 'replace: der ersetzte Bereich 961 ist jetzt minimiert (laeuft weiter); sonst nichts minimiert' ($vs.shown -eq $false -and $vs.minimized -eq $true -and @($ss | Where-Object { $_.minimized }).Count -eq 1 -and $vs.status -ne 'exited') ($ss | ConvertTo-Json -Compress)
  $fr = Tool 'focus_session' @{ session = 961; placement = 'split_right' }
  Start-Sleep -Milliseconds 600
  $ss = @((Tool 'list_sessions').data.sessions)
  $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'split_right: aktiver Bereich geteilt, beide sichtbar, nichts minimiert' (-not $fr.err -and $fr.data.placement -eq 'split_right' -and $mn.shown -eq $true -and $vs.shown -eq $true -and @($ss | Where-Object { $_.minimized }).Count -eq 0) ($ss | ConvertTo-Json -Compress)
  Check 'split_right: Tastaturfokus des Nutzers bleibt (960), 961 nicht fokussiert' ($mn.focused -eq $true -and $vs.focused -eq $false) ($ss | ConvertTo-Json -Compress)
  $fr = Tool 'focus_session' @{ session = 960; placement = 'split_down' }
  Start-Sleep -Milliseconds 300
  $ss = @((Tool 'list_sessions').data.sessions)
  Check 'split_* auf eine schon sichtbare Sitzung: Layout und Fokus bleiben (beide sichtbar)' (-not $fr.err -and @($ss | Where-Object { $_.shown }).Count -eq 2 -and ($ss | Where-Object { $_.id -eq 960 }).focused -eq $true) ($ss | ConvertTo-Json -Compress)
  Check 'focus_session mit unbekanntem placement: bad_args' ((Code (Tool 'focus_session' @{ session = 960; placement = 'left' })) -eq 'bad_args')
  $n0 = @((Tool 'list_sessions').data.sessions).Count
  Check 'create_session mit unbekanntem placement: bad_args, nichts angelegt' ((Code (Tool 'create_session' @{ shell = 'powershell'; placement = 'everywhere' })) -eq 'bad_args' -and @((Tool 'list_sessions').data.sessions).Count -eq $n0)
  # 960 fokussiert (links), 961 rechts: replace mit einer neuen Sitzung ersetzt nur 960
  $c = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Smoke-Place'; placement = 'replace' }
  Start-Sleep -Milliseconds 800
  $ss = @((Tool 'list_sessions').data.sessions)
  $nw = $ss | Where-Object { $_.id -eq $c.data.id }; $mn = $ss | Where-Object { $_.id -eq 960 }; $vs = $ss | Where-Object { $_.id -eq 961 }
  Check 'create_session placement=replace: neue Sitzung sichtbar und fokussiert, ersetzt nur den aktiven Bereich' (-not $c.err -and $c.data.placement -eq 'replace' -and $nw.shown -eq $true -and $nw.focused -eq $true -and $mn.shown -eq $false -and $vs.shown -eq $true) ($c.text + ' ' + ($ss | ConvertTo-Json -Compress))
  $q = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Smoke-Quiet' }
  Start-Sleep -Milliseconds 500
  $ss = @((Tool 'list_sessions').data.sessions)
  $qq = $ss | Where-Object { $_.id -eq $q.data.id }
  Check 'create_session ohne placement bleibt leise (nicht sichtbar, Fokus unveraendert)' (-not $q.err -and $null -eq $q.data.placement -and $qq.shown -eq $false -and ($ss | Where-Object { $_.id -eq $c.data.id }).focused -eq $true) ($q.text + ' ' + ($qq | ConvertTo-Json -Compress))

  Write-Host "== Umgebung der Terminals (#175): Registry (Standard) und 'Umgebung von Paneldeck erben'" -ForegroundColor Cyan
  # Eine Variable nur im Prozess des Hubs und eine Benutzervariable aus HKCU\Environment (nicht vom Isolationsprofil
  # gesetzt), die im Prozess des Hubs einen eigenen Wert bekommt: Standard = portable-pty frischt sie aus der Registry auf,
  # mit inherit_env bleibt der Wert des Prozesses.
  $profVars = @(($ptyEnv -split "`n") | ForEach-Object { ($_ -split '=', 2)[0].ToUpper() })
  $regVar = $null
  $hk = Get-Item -LiteralPath 'HKCU:\Environment' -ErrorAction SilentlyContinue
  if ($hk) { $regVar = @($hk.GetValueNames() | Where-Object { $_ -match '^[A-Za-z_][A-Za-z0-9_]*$' -and $profVars -notcontains $_.ToUpper() -and $_ -notmatch '^(PATH|PATHEXT|PSModulePath|TEMP|TMP|PANELDECK_.*)$' -and "$($hk.GetValue($_))" -ne '' }) | Select-Object -First 1 }
  $ownVal = 'aus-dem-prozess-statt-registry'
  # Vorherigen Wert merken und nach der Schleife wiederherstellen (die folgenden Abschnitte laufen mit der Standardeinstellung).
  $sj = [IO.File]::ReadAllText("$data\settings.json").TrimStart([char]0xFEFF) | ConvertFrom-Json
  $prevInherit = if ($sj.PSObject.Properties.Name -contains 'inherit_env') { $sj.inherit_env } else { $null }
  foreach ($inherit in @($false, $true)) {
    Stop-Hub
    $f = "$data\settings.json"
    $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    if ($j.PSObject.Properties.Name -contains 'inherit_env') { $j.inherit_env = $inherit } else { $j | Add-Member inherit_env $inherit }
    [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
    $oldVal = if ($regVar) { [Environment]::GetEnvironmentVariable($regVar) } else { $null }
    if ($regVar) { [Environment]::SetEnvironmentVariable($regVar, $ownVal) }
    $env:PD_SMOKE_INHERIT = 'aus-dem-prozess'
    try { Set-Level 'Control' -Tray } finally { if ($regVar) { [Environment]::SetEnvironmentVariable($regVar, $oldVal) }; Remove-Item Env:PD_SMOKE_INHERIT -ErrorAction SilentlyContinue }
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    $c = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = "Smoke-Env-$inherit" }
    # Auf den Prompt warten (sichtbarer Bildschirm zeigt "PS ...>"), statt eine feste Zeit zu schlafen.
    $t0 = Get-Date
    do { Start-Sleep -Milliseconds 300; $scr = "$((Tool 'read_terminal' @{ session = $c.data.id; screen = $true }).data.text)" } while ($scr -notmatch 'PS [^\r\n]*>' -and ((Get-Date) - $t0).TotalSeconds -lt 30)
    if ($scr -notmatch 'PS [^\r\n]*>') { Write-Host "  info  inherit_env: kein Prompt nach 30 s" -ForegroundColor Yellow }
    $rv = if ($regVar) { "`$env:$regVar" } else { "''" }
    # Ein Wert je Zeile (mit Marke davor): eine einzige lange Zeile, die genau am Zeilenende umbricht, liefert bei run_command
    # leere Ausgabe (Befund, siehe Bericht zu #175) - das soll diese Pruefung nicht verdecken, aber auch nicht ausloesen.
    $probe = '"v0=$env:PD_SMOKE_INHERIT"; "v1=$(' + $rv + ')"; "v2=$env:PANELDECK_SESSION"; "v3=$env:USERPROFILE"; "v4=" + (@(Get-Command claude -All -CommandType Application,ExternalScript | ForEach-Object Source) -join '','')'
    # Bis zu drei Versuche; jeder leere Versuch wird mit quality und dem sichtbaren Bildschirm protokolliert (keine stille
    # Wiederholung: ein leeres Ergebnis trotz Prompt ist ein Befund von run_command, kein Fehler dieser Pruefung).
    for ($try = 1; $try -le 3; $try++) {
      $r = Tool 'run_command' @{ session = $c.data.id; command = $probe; timeout_secs = 25 }
      if ("$($r.data.output)".Trim()) { break }
      $scr = "$((Tool 'read_terminal' @{ session = $c.data.id; screen = $true }).data.text)".Trim() -replace '\s+', ' '
      if ($scr.Length -gt 300) { $scr = $scr.Substring($scr.Length - 300) }
      Write-Host "  info  inherit_env: Versuch $try ohne Ausgabe (quality=$($r.data.quality), finished=$($r.data.finished), timed_out=$($r.data.timed_out), duration_ms=$($r.data.duration_ms)); Bildschirm: $scr" -ForegroundColor Yellow
      Start-Sleep 2
    }
    $o = "$($r.data.output)".Trim()
    $parts = @(0..4 | ForEach-Object { $k = "v$_="; $l = @($o -split "`r?`n" | Where-Object { $_.StartsWith($k) }) | Select-Object -First 1; if ($l) { $l.Substring($k.Length).Trim() } else { $null } })
    if (-not $o) { $o = "(leer) create: $($c.text) | run_command: $($r.text)" }
    $label = if ($inherit) { 'an' } else { 'aus' }
    Check "inherit_env $($label): Paneldecks Variable PANELDECK_SESSION = eigene Sitzung" (-not $c.err -and $parts.Count -ge 5 -and $parts[2] -eq "$($c.data.id)") $o
    Check "inherit_env $($label): Isolation haelt (Schein-Profil, claude nur der Ersatz)" ($parts.Count -ge 5 -and $parts[3] -eq $script:iso.Profile -and (Only-Fake ($parts[4] -replace ',', "`n"))) $o
    Check "inherit_env $($label): Variable nur im Prozess kommt an" ($parts[0] -eq 'aus-dem-prozess') $o
    if (-not $regVar) { Skip "inherit_env $($label): Benutzervariable aus Registry vs. Prozess" 'keine geeignete Variable in HKCU\Environment' }
    elseif ($inherit) { Check "inherit_env an: Wert des Prozesses bleibt ($regVar, nicht aus der Registry)" ($parts[1] -eq $ownVal) $o }
    else { Check "inherit_env aus: Wert frisch aus der Registry ($regVar, nicht der des Prozesses)" ($parts[1] -ne $ownVal -and $parts[1] -ne '') $o }
    # Git Bash bekommt dieselbe Umgebung: Shell-Integration (PROMPT_COMMAND/PS0) muss auch mit geerbter Umgebung laden.
    if (Test-Path "$env:ProgramFiles\Git\bin\bash.exe") {
      $g = Tool 'create_session' @{ shell = 'gitbash'; cwd = "$proj"; name = "Smoke-Env-Bash-$inherit" }
      $t0 = Get-Date
      do { Start-Sleep -Milliseconds 500; $r = Tool 'run_command' @{ session = $g.data.id; command = 'echo env-bash-ok'; timeout_secs = 20 } } while ((Code $r) -eq 'no_shell_integration' -and ((Get-Date) - $t0).TotalSeconds -lt 30)
      $info = "$([int]((Get-Date) - $t0).TotalSeconds) s: $($r.text)"
      if (-not ($r.data.finished -and "$($r.data.output)".Trim() -eq 'env-bash-ok')) {
        $info += ' | Bildschirm: ' + "$((Tool 'read_terminal' @{ session = $g.data.id; screen = $true }).data.text)".Trim()
      }
      Check "inherit_env $($label): run_command gitbash (Shell-Integration geladen)" (-not $g.err -and $r.data.finished -and "$($r.data.output)".Trim() -eq 'env-bash-ok') $info
    }
  }
  # Einstellung wie vorher (Standard aus) - die folgenden Abschnitte pruefen nicht #175.
  Stop-Hub
  $sj = [IO.File]::ReadAllText("$data\settings.json").TrimStart([char]0xFEFF) | ConvertFrom-Json
  if ($null -eq $prevInherit) { $sj.PSObject.Properties.Remove('inherit_env') } else { $sj.inherit_env = $prevInherit }
  [IO.File]::WriteAllText("$data\settings.json", ($sj | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))

  Write-Host "== Konsolen-Host und DLL-Suche (#183)" -ForegroundColor Cyan
  # Eine ladbare conpty.dll im Arbeitsordner des Hubs (wie "In Paneldeck oeffnen" auf einem fremden Ordner) darf nie
  # geladen werden: DLLs nur aus dem Programmordner und System32, die mitgelieferte ConPTY nur per vollem Pfad.
  $plant = New-Item -ItemType Directory -Force "$work\plant"
  function Start-ConPtyHub {
    $script:hubCwd = "$plant"
    Set-Level 'Control' -Empty
    $script:hubCwd = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  }
  function Get-HubConPty {
    $all = @((Get-Process -Id $script:hub.Id).Modules | ForEach-Object { $_.FileName })
    [pscustomobject]@{
      All  = $all
      Dlls = @($all | Where-Object { (Split-Path -Leaf $_) -eq 'conpty.dll' })
      Kids = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($script:hub.Id)" | Where-Object { $_.Name -eq 'OpenConsole.exe' })
    }
  }
  if ($hasConPty) {
    Copy-Item "$dir\conpty.dll" "$plant\conpty.dll"
    # A: ohne mitgelieferte Dateien neben der .exe (aeltere Installation). Frueher lud portable-pty "conpty.dll" per Name
    #    ueber die Suchreihenfolge - mit dem Arbeitsordner darin.
    Rename-Item "$dir\conpty.dll" 'conpty.dll.off'; Rename-Item "$dir\OpenConsole.exe" 'OpenConsole.exe.off'
    try {
      Start-ConPtyHub
      $c = Tool 'create_session' @{ shell = 'cmd'; cwd = "$plant"; name = 'smoke-plant' }
      Check 'DLL-Suche: create_session im Ordner mit fremder conpty.dll' (-not $c.err) $c.text
      if (-not $c.err) {
        Start-Sleep 3
        $me = @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $c.data.id })
        Check 'DLL-Suche: ohne mitgelieferte Dateien console_host = system' ($me.Count -eq 1 -and $me[0].console_host -eq 'system') ($me | ConvertTo-Json -Compress)
        $r = Tool 'run_command' @{ session = $c.data.id; command = 'echo plant-ok'; timeout_secs = 25 }
        Check 'DLL-Suche: Sitzung laeuft (ConPTY von Windows)' ($r.data.finished -and $r.data.output.Trim() -eq 'plant-ok') $r.text
      }
      $h = Get-HubConPty
      Check 'DLL-Suche: conpty.dll aus dem Arbeitsordner nicht geladen (keine conpty.dll, kein OpenConsole.exe)' ($h.Dlls.Count -eq 0 -and $h.Kids.Count -eq 0) "dlls=$($h.Dlls -join ', ') kids=$($h.Kids.Count)"
      Stop-Hub
    } finally {
      Rename-Item "$dir\conpty.dll.off" 'conpty.dll'; Rename-Item "$dir\OpenConsole.exe.off" 'OpenConsole.exe'
    }
    # B: mit mitgelieferten Dateien; Einstellung je nach -ConPty.
    Start-ConPtyHub
    foreach ($sh in @('cmd', 'powershell')) {
      $c = Tool 'create_session' @{ shell = $sh; cwd = "$plant"; name = "smoke-conpty-$sh" }
      Check "ConPTY: create_session $sh" (-not $c.err) $c.text
      if ($c.err) { continue }
      Start-Sleep 3
      $want = if ($useBundled) { 'bundled' } else { 'system' }
      $me = @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $c.data.id })
      Check "ConPTY: list_sessions console_host = $want ($sh)" ($me.Count -eq 1 -and $me[0].console_host -eq $want) ($me | ConvertTo-Json -Compress)
      $r = Tool 'run_command' @{ session = $c.data.id; command = 'echo conpty-ok'; timeout_secs = 25 }
      Check "ConPTY: run_command $sh (Ausgabe)" ($r.data.finished -and $r.data.output.Trim() -eq 'conpty-ok') "out='$($r.data.output)' q=$($r.data.quality) $($r.text)"
      $r = Tool 'run_command' @{ session = $c.data.id; command = 'cmd /c exit 4'; timeout_secs = 25 }
      if ($sh -eq 'cmd') { Check 'ConPTY: run_command cmd (Befehl beendet)' ($r.data.finished) $r.text }
      else { Check 'ConPTY: run_command powershell (Exit-Code 4)' ($r.data.exit_code -eq 4) $r.text; Test-WrapWidth $c.data.id $sh 'ConPTY: ' }
      if ($sh -eq 'powershell') {
        # Fortschritt (OSC 9;4, #183): list_sessions meldet ihn, der naechste Prompt entfernt ihn wieder. Mit ST statt BEL
        # beendet, damit keine Glocke (Benachrichtigung) ausgeloest wird.
        $sid = $c.data.id
        $me = @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $sid })
        Check 'OSC 9;4: list_sessions hat das Feld progress (null ohne Fortschritt)' ($me.Count -eq 1 -and ($me[0].PSObject.Properties.Name -contains 'progress') -and $null -eq $me[0].progress) ($me | ConvertTo-Json -Compress)
        [void](Tool 'send_text' @{ session = $sid; text = '[Console]::Write("$([char]27)]9;4;1;42$([char]27)\"); Start-Sleep 6'; submit = $true })
        $pg = $null
        for ($i = 0; $i -lt 40 -and -not $pg; $i++) { Start-Sleep -Milliseconds 150; $pg = @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $sid })[0].progress }
        if ($useBundled -or $pg) {
          Check "OSC 9;4: list_sessions progress = normal/42 ($want)" ($pg.state -eq 'normal' -and $pg.percent -eq 42) ($pg | ConvertTo-Json -Compress)
          $gone = $false
          for ($i = 0; $i -lt 60 -and -not $gone; $i++) { Start-Sleep -Milliseconds 200; $gone = $null -eq @((Tool 'list_sessions').data.sessions | Where-Object { $_.id -eq $sid })[0].progress }
          Check 'OSC 9;4: Fortschritt nach dem naechsten Prompt entfernt' $gone
        } else { Skip 'OSC 9;4: list_sessions progress' 'ConPTY von Windows reicht OSC 9;4 nicht durch' }
      }
    }
    # Git Bash und Vollbildprogramme (alternativer Bildschirm) ueber die gewaehlte ConPTY.
    if (Test-Path "$env:ProgramFiles\Git\bin\bash.exe") {
      $g = Tool 'create_session' @{ shell = 'gitbash'; cwd = "$plant"; name = 'smoke-conpty-bash' }
      Check 'ConPTY: create_session gitbash' (-not $g.err) $g.text
      if (-not $g.err) {
        $gid = $g.data.id
        # Git Bash (Login-Shell, Git-Prompt) braucht unter Last mehrere Sekunden bis zum ersten Prompt und fuer jeden
        # weiteren: auf Zustaende warten statt fester Pausen (sonst landen Eingaben vor dem Prompt bzw. im falschen Programm).
        $t0 = Get-Date
        do { Start-Sleep -Milliseconds 500; $r = Tool 'run_command' @{ session = $gid; command = 'echo bash-ok'; timeout_secs = 25 } } while ((Code $r) -eq 'no_shell_integration' -and ((Get-Date) - $t0).TotalSeconds -lt 30)
        Check 'ConPTY: run_command gitbash (Ausgabe)' ($r.data.finished -and $r.data.output.Trim() -eq 'bash-ok') $r.text
        $r = Tool 'run_command' @{ session = $gid; command = 'false'; timeout_secs = 25 }
        Check 'ConPTY: run_command gitbash (Exit 1)' ($r.data.exit_code -eq 1) $r.text
        Test-ConhostWrap $gid 'ConPTY: '
        # Sichtbarer Bildschirm, bis $pattern passt (oder Zeitlimit). Prompt der Bash = letzte Zeile "$".
        function Wait-Screen([string]$pattern, [int]$secs = 20) {
          $t = Get-Date
          do { Start-Sleep -Milliseconds 300; $s = "$((Tool 'read_terminal' @{ session = $gid; screen = $true }).data.text)" } while ($s -notmatch $pattern -and ((Get-Date) - $t).TotalSeconds -lt $secs)
          $s
        }
        $bashPrompt = '(?s)\$\s*$'
        [void](Wait-Screen $bashPrompt)
        [IO.File]::WriteAllLines("$plant\zeilen.txt", [string[]](1..300 | ForEach-Object { "zeile-$_" }))
        [void](Tool 'send_text' @{ session = $gid; text = 'less zeilen.txt' })
        $scr = Wait-Screen '(?m)^zeile-1\b'
        Check 'ConPTY: less im alternativen Bildschirm zeigt die Datei' ($scr -match '(?m)^zeile-1\b' -and $scr -notmatch 'bash-ok') $scr
        [void](Tool 'send_text' @{ session = $gid; text = 'q'; submit = $false })
        [void](Wait-Screen $bashPrompt)
        $r = Tool 'run_command' @{ session = $gid; command = 'echo nach-less'; timeout_secs = 15 }
        Check 'ConPTY: nach less zurueck in der Shell' ($r.data.finished -and $r.data.output.Trim() -eq 'nach-less') $r.text
        if (Test-Path "$env:ProgramFiles\Git\usr\bin\vim.exe") {
          # vim beendet sich selbst (send_text ist ein Einfuegen und landete in vim als Text).
          [void](Wait-Screen $bashPrompt)
          [void](Tool 'send_text' @{ session = $gid; text = 'vim -u NONE -c redraw -c "sleep 4" -c "qa!" zeilen.txt' })
          $scr = Wait-Screen '(?m)^zeile-1\b'
          Check 'ConPTY: vim zeigt die Datei' ($scr -match '(?m)^zeile-1\b') $scr
          [void](Wait-Screen $bashPrompt 25)
          $r = Tool 'run_command' @{ session = $gid; command = 'echo nach-vim'; timeout_secs = 15 }
          Check 'ConPTY: nach vim zurueck in der Shell' ($r.data.finished -and $r.data.output.Trim() -eq 'nach-vim') $r.text
        }
      }
    }
    # WSL (falls eine Distribution eingerichtet ist; docker-desktop-Distributionen haben keine Shell).
    # Ohne WSL meldet wsl.exe das auf stderr (bricht mit ErrorActionPreference Stop ab) und stdout (kein Distributionsname).
    $eap = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    try { $distros = @(& wsl.exe -l -q 2>$null | ForEach-Object { "$_".Replace("`0", '').Trim() }); if ($LASTEXITCODE) { $distros = @() } } catch { $distros = @() } finally { $ErrorActionPreference = $eap }
    $distro = $distros | Where-Object { $_ -and $_ -notmatch '\s' -and $_ -notlike 'docker-desktop*' } | Select-Object -First 1
    if ($distro) {
      $w = Tool 'create_session' @{ shell = "wsl:$distro"; cwd = "$plant"; name = 'smoke-conpty-wsl' }
      Check "ConPTY: create_session wsl:$distro" (-not $w.err) $w.text
      if (-not $w.err) {
        # Ein kalter WSL-Start kann dauern: warten, bis die Shell-Integration da ist.
        $t0 = Get-Date
        do {
          Start-Sleep 3
          $r = Tool 'run_command' @{ session = $w.data.id; command = 'echo wsl-ok'; timeout_secs = 40 }
        } while ((Code $r) -eq 'no_shell_integration' -and ((Get-Date) - $t0).TotalSeconds -lt 60)
        Check 'ConPTY: run_command wsl (Ausgabe)' ($r.data.finished -and $r.data.output.Trim() -eq 'wsl-ok') $r.text
      }
    } else { Skip 'ConPTY: WSL' 'keine WSL-Distribution' }
    $h = Get-HubConPty
    # Zur Diagnose der eingeschraenkten DLL-Suche: Module ausserhalb von System32/WinSxS (Grafiktreiber, Erweiterungen).
    $foreign = @($h.All | Where-Object { $_ -notlike "$env:SystemRoot\System32\*" -and $_ -notlike "$env:SystemRoot\WinSxS\*" })
    Write-Host "      Module ausserhalb System32 ($($h.All.Count) gesamt): $($foreign -join '; ')" -ForegroundColor DarkGray
    Check 'DLL-Suche: OpenGL geladen (Darstellung laeuft)' ([bool]($h.All | Where-Object { $_ -like '*\opengl32.dll' }))
    Check 'DLL-Suche: conpty.dll aus dem Arbeitsordner nicht geladen' (-not ($h.Dlls | Where-Object { $_ -like "$plant\*" })) ($h.Dlls -join ', ')
    if ($useBundled) {
      Check 'Mitgelieferte conpty.dll aus dem Programmordner geladen' ($h.Dlls -contains "$dir\conpty.dll") ($h.Dlls -join ', ')
      Check 'OpenConsole.exe aus dem Programmordner ist Konsolen-Host der Sitzungen' ($h.Kids.Count -ge 2 -and -not ($h.Kids | Where-Object { $_.ExecutablePath -ne "$dir\OpenConsole.exe" })) (($h.Kids | ForEach-Object ExecutablePath) -join ', ')
    } else {
      Check 'Einstellung aus: keine conpty.dll geladen, kein OpenConsole.exe' ($h.Dlls.Count -eq 0 -and $h.Kids.Count -eq 0) "dlls=$($h.Dlls -join ', ') kids=$($h.Kids.Count)"
    }
  } else {
    Skip 'Konsolen-Host und DLL-Suche' 'keine conpty.dll/OpenConsole.exe neben der .exe (tools\fetch-conpty.ps1)'
  }

  Write-Host "== PDF-Werkzeuge (#524): pdf_tool (Stufe Steuern, nur neue Dateien)" -ForegroundColor Cyan
  Set-Level 'Read' -Empty
  Check 'pdf_tool: fehlt in tools/list bei Lesen' (@((Rpc 'tools/list').result.tools | ForEach-Object name) -notcontains 'pdf_tool')
  Set-Level 'Control' -Empty
  Check 'pdf_tool: in tools/list bei Steuern' (@((Rpc 'tools/list').result.tools | ForEach-Object name) -contains 'pdf_tool')
  $pdfDir = New-Item -ItemType Directory -Force "$work\pdf"
  $md = "$pdfDir\notiz.md"
  [IO.File]::WriteAllText($md, "# Titel Smoke`n`nAbsatz mit **fett** und einem [Link](https://example.org).`n`n- eins`n- zwei`n", (New-Object Text.UTF8Encoding $false))
  $r = Tool 'pdf_tool' @{ tool = 'text_to_pdf'; files = @($md) } 120000
  $out = if ($r.data) { @($r.data.files)[0].outputs } else { @() }
  Check 'pdf_tool text_to_pdf: neue Datei notiz.pdf' (-not $r.err -and $r.data.ok -eq 1 -and @($out).Count -eq 1 -and (Test-Path -LiteralPath @($out)[0]) -and @($out)[0] -like '*notiz.pdf') $r.text
  $pdf = "$pdfDir\notiz.pdf"
  $r = Tool 'pdf_tool' @{ tool = 'pdf_to_text'; files = @($pdf) } 120000
  $txt = if ($r.data) { @(@($r.data.files)[0].outputs)[0] } else { '' }
  Check 'pdf_tool pdf_to_text: Text mit Titel' (-not $r.err -and $txt -and (Test-Path -LiteralPath $txt) -and ([IO.File]::ReadAllText($txt) -match 'Titel Smoke')) $r.text
  $r = Tool 'pdf_tool' @{ tool = 'text_to_pdf'; files = @($md) } 120000
  $out2 = if ($r.data) { @(@($r.data.files)[0].outputs)[0] } else { '' }
  Check 'pdf_tool: zweiter Lauf ueberschreibt nicht (notiz (2).pdf)' (-not $r.err -and $out2 -like '*notiz (2).pdf' -and (Test-Path -LiteralPath $pdf)) $r.text
  foreach ($t in 'protect', 'unlock', 'redact', 'sign') {
    Check "pdf_tool: $t -> forbidden" ((Code (Tool 'pdf_tool' @{ tool = $t; files = @($pdf) })) -eq 'forbidden')
  }
  Check 'pdf_tool: Passwort-Argument abgelehnt' (@('forbidden', 'bad_args') -contains (Code (Tool 'pdf_tool' @{ tool = 'compress'; files = @($pdf); password = 'geheim' })))
  Check 'pdf_tool: text_to_pdf auf ipc.json -> bad_args (Endung)' ((Code (Tool 'pdf_tool' @{ tool = 'text_to_pdf'; files = @("$data\ipc.json") })) -eq 'bad_args')
  Copy-Item -LiteralPath $pdf "$data\smoke-x.pdf" -Force
  Check 'pdf_tool: PDF im Datenordner -> forbidden' ((Code (Tool 'pdf_tool' @{ tool = 'compress'; files = @("$data\smoke-x.pdf") })) -eq 'forbidden')
  Remove-Item -LiteralPath "$data\smoke-x.pdf" -Force -ErrorAction SilentlyContinue
  Check 'pdf_tool: fehlende Datei -> not_found' ((Code (Tool 'pdf_tool' @{ tool = 'compress'; files = @("$pdfDir\fehlt.pdf") })) -eq 'not_found')
  Check 'pdf_tool: compare mit einer Datei -> bad_args' ((Code (Tool 'pdf_tool' @{ tool = 'compare'; files = @($pdf) })) -eq 'bad_args')
  # Zusammenfuegen (#524): dieselbe Datei zweimal erlaubt, Ergebnis neben der ersten Datei, nie ueberschreiben
  $r = Tool 'pdf_tool' @{ tool = 'merge'; files = @($pdf, $pdf) } 120000
  $mrg = if ($r.data) { @(@($r.data.files)[0].outputs)[0] } else { '' }
  Check 'pdf_tool merge: neue Datei notiz-merged/-zusammengefuegt.pdf' (-not $r.err -and $r.data.ok -eq 1 -and $mrg -and (Test-Path -LiteralPath $mrg) -and (Split-Path -Leaf $mrg) -like 'notiz-*.pdf' -and (Split-Path -Parent $mrg) -eq $pdfDir.FullName) $r.text
  $r = Tool 'pdf_tool' @{ tool = 'pdf_to_text'; files = @($mrg) } 120000
  $mtxt = if ($r.data) { @(@($r.data.files)[0].outputs)[0] } else { '' }
  Check 'pdf_tool merge: Text zweimal enthalten' (-not $r.err -and $mtxt -and (Test-Path -LiteralPath $mtxt) -and ([regex]::Matches([IO.File]::ReadAllText($mtxt), 'Titel Smoke').Count -eq 2)) $r.text
  $r = Tool 'pdf_tool' @{ tool = 'merge'; files = @($pdf, $pdf); bookmarks = $false } 120000
  $mrg2 = if ($r.data) { @(@($r.data.files)[0].outputs)[0] } else { '' }
  Check 'pdf_tool merge: zweiter Lauf ueberschreibt nicht ( (2).pdf)' (-not $r.err -and $mrg2 -like '* (2).pdf' -and (Test-Path -LiteralPath $mrg)) $r.text
  Check 'pdf_tool merge: eine Datei -> bad_args' ((Code (Tool 'pdf_tool' @{ tool = 'merge'; files = @($pdf) })) -eq 'bad_args')
  $kaputt = "$pdfDir\kaputt.pdf"
  [IO.File]::WriteAllText($kaputt, "%PDF-1.4`nkaputt`n%%EOF")
  $before = @(Get-ChildItem -LiteralPath $pdfDir).Count
  $r = Tool 'pdf_tool' @{ tool = 'merge'; files = @($pdf, $kaputt) } 120000
  Check 'pdf_tool merge: defekte Datei -> Fehler je Datei, keine Ausgabe' (-not $r.err -and $r.data.ok -eq 0 -and $r.data.failed -eq 1 -and @($r.data.files)[0].input -eq $kaputt -and @(Get-ChildItem -LiteralPath $pdfDir).Count -eq $before) $r.text
  Copy-Item -LiteralPath $pdf "$data\smoke-m.pdf" -Force
  Check 'pdf_tool merge: PDF im Datenordner -> forbidden' ((Code (Tool 'pdf_tool' @{ tool = 'merge'; files = @($pdf, "$data\smoke-m.pdf") })) -eq 'forbidden')
  Remove-Item -LiteralPath "$data\smoke-m.pdf" -Force -ErrorAction SilentlyContinue

  Write-Host "== Aufraeumen (#307): cleanup_sizes und vorgemerkter Lauf im Test-Datenordner" -ForegroundColor Cyan
  Set-Level 'Read' -Empty
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'cleanup_sizes: in tools/list (Lesen), kein Werkzeug zum Loeschen' ($names -contains 'cleanup_sizes' -and -not ($names | Where-Object { $_ -match 'clean|delete|purge|reset' -and $_ -ne 'cleanup_sizes' })) ($names -join ',')
  New-Item -ItemType Directory -Force "$data\clipboard", "$data\scrollback", "$data\chats" | Out-Null
  [IO.File]::WriteAllBytes("$data\clipboard\clip-1-0.png", (New-Object byte[] 2048))
  [IO.File]::WriteAllText("$data\crash.log", 'smoke')
  [IO.File]::WriteAllText("$data\state.json.bak-20250101-000000", '{}')
  [IO.File]::WriteAllText("$data\scrollback\99999.txt", 'alt')
  [IO.File]::WriteAllText("$data\chats\99998.json", '{}')
  $r = Tool 'cleanup_sizes'
  $it = @{}; foreach ($x in @($r.data.items)) { $it[$x.id] = $x }
  Check 'cleanup_sizes: Antwort mit Bereichen und Gruppen' (-not $r.err -and $it.Count -ge 10 -and $it['database'].group -eq 'content' -and $it['factory_reset'].needs_typing) $r.text
  Check 'cleanup_sizes: Zwischenablage 2048 B, 1 Datei, vorausgewaehlt' ($it['clipboard_images'].bytes -eq 2048 -and $it['clipboard_images'].files -eq 1 -and $it['clipboard_images'].preselected) ($it['clipboard_images'] | ConvertTo-Json -Compress)
  Check 'cleanup_sizes: verwaister Verlauf gezaehlt' ($it['scrollback_orphaned'].files -ge 1 -and $it['chats_orphaned'].files -ge 1)
  Check 'cleanup_sizes: Datenordner-Summe und Profile' ($r.data.data_folder.bytes -gt 0 -and $null -ne $r.data.profiles.count)
  Check 'cleanup_sizes: keine Pfade in der Antwort' ($r.text -notmatch [regex]::Escape($data) -and $r.text -notmatch [regex]::Escape($data.Replace('\', '\\')))
  # Vorgemerkter Lauf (wie nach "Loeschen" mit Neustart): wird beim naechsten Start vor dem Laden ausgefuehrt. Integration
  # (autostart) wird aus der Vormerkung nie ausgefuehrt - Registry bleibt unberuehrt.
  Stop-Hub
  $hadDb = Test-Path -LiteralPath "$data\paneldeck.db"
  $pending = @{ version = 1; items = @('clipboard_images', 'crash_log', 'old_backup_files', 'scrollback_orphaned', 'chats_orphaned', 'database', 'autostart'); opts = @{ keep_backups = 3; backup_db = $true } } | ConvertTo-Json -Depth 5
  [IO.File]::WriteAllText("$data\cleanup-pending.json", $pending, (New-Object Text.UTF8Encoding $false))
  Set-Level 'Read' -Empty
  Check 'Aufraeumen beim Start: Vormerkung verbraucht' (-not (Test-Path -LiteralPath "$data\cleanup-pending.json"))
  Check 'Aufraeumen beim Start: Dateien geloescht' (-not (Test-Path "$data\clipboard\clip-1-0.png") -and -not (Test-Path "$data\crash.log") -and -not (Test-Path "$data\state.json.bak-20250101-000000") -and -not (Test-Path "$data\scrollback\99999.txt") -and -not (Test-Path "$data\chats\99998.json"))
  if ($hadDb) {
    $pre = @(Get-ChildItem -LiteralPath "$data\backups" -Filter 'pre-cleanup-*.db' -ErrorAction SilentlyContinue)
    Check 'Aufraeumen beim Start: Datenbank vorher gesichert (pre-cleanup-*.db)' ($pre.Count -ge 1) ($pre.Name -join ',')
  } else { Skip 'Aufraeumen: Datenbank-Sicherung' 'keine paneldeck.db im Test-Datenordner' }
  $r = Tool 'cleanup_sizes'
  $it = @{}; foreach ($x in @($r.data.items)) { $it[$x.id] = $x }
  Check 'Aufraeumen beim Start: Hub laeuft, Zwischenablage leer' (-not $r.err -and $it['clipboard_images'].files -eq 0) $r.text
  Write-Host "== Prozessliste (#243)" -ForegroundColor Cyan
  # Eintraege von Hand in processes.json (Agenten koennen keine anlegen). Der Wert der Umgebungsvariable per DPAPI (aktueller
  # Benutzer) wie in Paneldeck; harmlose Programme: ping, ein TCP-Listener auf 127.0.0.1, exit 3, ein unbekannter Befehl.
  Add-Type -AssemblyName System.Security
  $secret = 'geheim-smoke-42'
  $blob = [Convert]::ToBase64String([Security.Cryptography.ProtectedData]::Protect([Text.Encoding]::UTF8.GetBytes($secret), $null, 'CurrentUser'))
  $pdefs = @(
    @{ id = 1; name = 'Ping'; command = 'ping -n 30 127.0.0.1'; group = 'G'; order = 2 },
    @{ id = 2; name = 'Http'; command = '$l=[Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0); $l.Start(); Write-Output ("Listening on http://127.0.0.1:" + $l.LocalEndpoint.Port + "/"); Write-Output "ERROR: smoke-fehlerzeile"; Start-Sleep 60'; group = 'G'; order = 1 },
    @{ id = 3; name = 'Crash'; command = 'Write-Output vor-dem-absturz; exit 3'; project = 4242 },
    @{ id = 4; name = 'Missing'; command = 'gibtsnicht-pd-smoke-xyz' },
    @{ id = 5; name = 'Env'; command = 'Write-Output ("env=" + $env:PD_SMOKE_SECRET); Start-Sleep 30'; env = @(@{ name = 'PD_SMOKE_SECRET'; value_protected = $blob }) },
    @{ id = 6; name = 'Zaeh'; command = 'Start-Process ping -ArgumentList ''-n'',''117'',''127.0.0.1'' -WindowStyle Hidden; [Console]::TreatControlCAsInput=$true; Write-Output zaeh-laeuft; while($true){ Start-Sleep 1 }' },
    @{ id = 7; name = 'Cmd'; command = 'echo "a b" && exit 4'; shell = 'cmd' },
    @{ id = 8; name = 'Auto'; command = 'Write-Output auto-gestartet; Start-Sleep 60'; autostart = 'paneldeck' }
  )
  New-Item -ItemType Directory -Force $data | Out-Null
  [IO.File]::WriteAllText("$data\processes.json", (@{ version = 1; processes = $pdefs } | ConvertTo-Json -Depth 6), (New-Object Text.UTF8Encoding $false))
  function Get-Proc([string]$n) { (Tool 'list_processes').data.processes | Where-Object name -eq $n }
  function Wait-Proc([string]$n, [string[]]$want, [int]$sec = 15) {
    $t0 = Get-Date
    do { $p = Get-Proc $n; if ($p -and $want -contains $p.status) { return $p }; Start-Sleep -Milliseconds 300 } while (((Get-Date) - $t0).TotalSeconds -lt $sec)
    $p
  }
  function Wait-Output([string]$n, [string]$pattern, [int]$sec = 15) {
    $t0 = Get-Date
    do { $o = Tool 'read_process_output' @{ process = $n; lines = 200 }; if ("$($o.data.text)" -match $pattern) { return $o }; Start-Sleep -Milliseconds 300 } while (((Get-Date) - $t0).TotalSeconds -lt $sec)
    $o
  }
  # Kind mit eigener (verborgener) Konsole: bekommt kein Strg+C, endet nur mit dem Job Object.
  function Get-Marker { @(Get-CimInstance Win32_Process -Filter "Name='PING.EXE'" | Where-Object { $_.CommandLine -like '*-n 117 127.0.0.1*' }) }

  Set-Level 'Read' -Empty
  $l = Tool 'list_processes'
  # #449: 'Crash' zeigt auf ein Projekt, das es nicht gibt (wie nach einem frischen Start) und muss trotzdem erscheinen.
  Check 'Prozesse (Lesen): list_processes liefert alle Eintraege, nach dem Start gestoppt' (-not $l.err -and @($l.data.processes).Count -eq 8 -and -not (@($l.data.processes) | Where-Object { $_.status -ne 'stopped' -and $_.name -ne 'Auto' })) $l.text
  $p = Wait-Proc 'Auto' @('running') 5
  Check 'Prozesse: Autostart "Mit Paneldeck" laeuft' ($p.status -eq 'running' -and $p.autostart -eq 'paneldeck') ($p | ConvertTo-Json -Compress)
  Check 'Prozesse: Gruppe G gemeldet' (@($l.data.groups) -contains 'G') ($l.data.groups -join ',')
  $e = @($l.data.processes) | Where-Object name -eq 'Env'
  Check 'Prozesse: env_names ohne Werte (kein Klartext, kein Blob)' (@($e.env_names) -contains 'PD_SMOKE_SECRET' -and $l.text -notmatch [regex]::Escape($secret) -and $l.text -notmatch [regex]::Escape($blob.Substring(0, 20))) $l.text
  Check 'Prozesse: Hinweis nicht vertrauenswuerdig' ($l.data.note -match 'untrusted|vertrauensw') $l.data.note
  Check 'Prozesse (Lesen): start_process -> forbidden' ((Code (Tool 'start_process' @{ process = 'Ping' })) -eq 'forbidden')

  Set-Level 'Control' -Empty
  Check 'Prozesse: start_process ohne process/group -> bad_args' ((Code (Tool 'start_process' @{})) -eq 'bad_args')
  Check 'Prozesse: start_process mit process und group -> bad_args' ((Code (Tool 'start_process' @{ process = 'Ping'; group = 'G' })) -eq 'bad_args')
  Check 'Prozesse: unbekannter Prozess -> not_found' ((Code (Tool 'start_process' @{ process = 'gibtsnicht' })) -eq 'not_found')
  Check 'Prozesse: unbekannte Gruppe -> not_found' ((Code (Tool 'stop_process' @{ group = 'gibtsnicht' })) -eq 'not_found')
  Check 'Prozesse: read_process_output vor dem Start (leer, gestoppt)' ((Tool 'read_process_output' @{ process = 1 }).data.status -eq 'stopped')

  $s = Tool 'start_process' @{ process = 'Ping' }
  Check 'Prozesse: start_process Ping -> running' (-not $s.err -and $s.data.processes[0].status -eq 'running') $s.text
  $o = Wait-Output 'Ping' '127\.0\.0\.1'
  Check 'Prozesse: Ausgabe von ping lesbar (read_process_output)' ("$($o.data.text)" -match '127\.0\.0\.1' -and $o.data.note -match 'untrusted|vertrauensw') "$($o.data.text)"
  Check 'Prozesse: started_at gesetzt' ((Get-Proc 'Ping').started_at -gt 0)
  $s = Tool 'stop_process' @{ process = 'Ping' }
  Check 'Prozesse: stop_process -> stopping' (-not $s.err -and $s.data.processes[0].status -in @('stopping', 'stopped')) $s.text
  $p = Wait-Proc 'Ping' @('stopped') 10
  Check 'Prozesse: Strg+C stoppt ping (Status stopped, nicht crashed)' ($p.status -eq 'stopped') ($p | ConvertTo-Json -Compress)

  [void](Tool 'start_process' @{ process = 'Crash' })
  $p = Wait-Proc 'Crash' @('crashed', 'exited', 'failed') 15
  Check 'Prozesse: exit 3 -> crashed, exit_code 3' ($p.status -eq 'crashed' -and $p.exit_code -eq 3) ($p | ConvertTo-Json -Compress)
  $o = Tool 'read_process_output' @{ process = 3 }
  Check 'Prozesse: Ausgabe nach dem Ende weiter lesbar' ("$($o.data.text)" -match 'vor-dem-absturz') "$($o.data.text)"
  [void](Tool 'start_process' @{ process = 'Missing' })
  $p = Wait-Proc 'Missing' @('crashed', 'exited', 'failed') 15
  Check 'Prozesse: unbekannter Befehl -> failed ohne exit_code' ($p.status -eq 'failed' -and $null -eq $p.exit_code) ($p | ConvertTo-Json -Compress)
  [void](Tool 'start_process' @{ process = 'Cmd' })
  $p = Wait-Proc 'Cmd' @('crashed', 'exited', 'failed') 15
  $o = Tool 'read_process_output' @{ process = 'Cmd' }
  Check 'Prozesse: cmd mit && und Anfuehrungszeichen, exit 4 -> crashed 4' ($p.status -eq 'crashed' -and $p.exit_code -eq 4 -and "$($o.data.text)" -match '"a b"') "$($p.status)/$($p.exit_code): $($o.data.text)"

  $s = Tool 'start_process' @{ group = 'G' }
  Check 'Prozesse: start_process group -> Reihenfolge Http, Ping' (-not $s.err -and ($s.data.processes.name -join ',') -eq 'Http,Ping') $s.text
  $p = Wait-Proc 'Http' @('running') 5
  $t0 = Get-Date
  # Adresse und Fehlerzeile kommen als zwei Ausgabezeilen (evtl. in getrennten Bloecken): auf beide warten, sonst ist
  # error_lines je nach Zeitpunkt noch 0 (wackelte in einem von zwei Laeufen)
  while ((-not @($p.urls).Count -or -not ($p.error_lines -ge 1)) -and ((Get-Date) - $t0).TotalSeconds -lt 15) { Start-Sleep -Milliseconds 400; $p = Get-Proc 'Http' }
  $url = @($p.urls) | Select-Object -First 1
  Check 'Prozesse: lokale Adresse erkannt (urls)' ($url -match '^http://127\.0\.0\.1:\d+/$') ($p | ConvertTo-Json -Compress)
  Check 'Prozesse: Fehlerzeile gezaehlt (error_lines)' ($p.error_lines -ge 1) "error_lines=$($p.error_lines)"
  $port = if ($url -match ':(\d+)/') { [int]$Matches[1] } else { 0 }
  $ok = $false; if ($port) { try { $c = [Net.Sockets.TcpClient]::new('127.0.0.1', $port); $ok = $c.Connected; $c.Close() } catch {} }
  Check 'Prozesse: Listener des Prozesses erreichbar' $ok "port=$port"
  $s = Tool 'stop_process' @{ group = 'G' }
  Check 'Prozesse: stop_process group in umgekehrter Reihenfolge' (-not $s.err -and ($s.data.processes.name -join ',') -eq 'Ping,Http') $s.text
  $a = Wait-Proc 'Http' @('stopped') 12; $b = Wait-Proc 'Ping' @('stopped') 12
  Check 'Prozesse: Gruppe gestoppt' ($a.status -eq 'stopped' -and $b.status -eq 'stopped') "$($a.status)/$($b.status)"

  [void](Tool 'start_process' @{ process = 'Env' })
  $o = Wait-Output 'Env' 'env='
  Check 'Prozesse: verschluesselte Umgebungsvariable kommt an' ("$($o.data.text)" -match "env=$secret") "$($o.data.text)"
  $l = Tool 'list_processes'
  Check 'Prozesse: Wert nie in list_processes' ($l.text -notmatch [regex]::Escape($secret))
  $r = Tool 'restart_process' @{ process = 'Env' }
  $p = Wait-Proc 'Env' @('running') 12
  Check 'Prozesse: restart_process -> wieder running' (-not $r.err -and $p.status -eq 'running') ($p | ConvertTo-Json -Compress)
  [void](Tool 'stop_process' @{ process = 'Env' })

  [void](Tool 'start_process' @{ process = 'Zaeh' })
  [void](Wait-Output 'Zaeh' 'zaeh-laeuft')
  $t0 = Get-Date; while (-not @(Get-Marker).Count -and ((Get-Date) - $t0).TotalSeconds -lt 10) { Start-Sleep -Milliseconds 300 }
  Check 'Prozesse: Kindprozess (eigene Konsole, ohne Strg+C) laeuft' (@(Get-Marker).Count -ge 1)
  [void](Tool 'stop_process' @{ process = 'Zaeh' })
  Start-Sleep 2
  Check 'Prozesse: ignoriert Strg+C -> nach 2 s noch stopping' ((Get-Proc 'Zaeh').status -eq 'stopping') (Get-Proc 'Zaeh').status
  $p = Wait-Proc 'Zaeh' @('stopped') 12
  Check 'Prozesse: nach 5 s ganzer Baum beendet (stopped)' ($p.status -eq 'stopped') $p.status
  Start-Sleep 1
  Check 'Prozesse: Kindprozess mit beendet (Job Object)' (@(Get-Marker).Count -eq 0) "$(@(Get-Marker).Count) uebrig"

  [void](Tool 'start_process' @{ process = 'Zaeh' })
  $t0 = Get-Date; while (-not @(Get-Marker).Count -and ((Get-Date) - $t0).TotalSeconds -lt 10) { Start-Sleep -Milliseconds 300 }
  Stop-Hub
  Start-Sleep 2
  Check 'Prozesse: Hub beendet (kill) -> Programme enden mit (KILL_ON_JOB_CLOSE)' (@(Get-Marker).Count -eq 0) "$(@(Get-Marker).Count) uebrig"
  Get-Marker | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
  Remove-Item -LiteralPath "$data\processes.json" -ErrorAction SilentlyContinue

  Write-Host "== Editor (#54): editor_* ueber MCP (Stufen, Schalter, Pfadregeln, Speichern, grosse Datei), --edit" -ForegroundColor Cyan
  # Testdateien im Arbeitsordner; die grosse Datei entsteht erst hier (ueber der Schwelle large_file_mb = 1).
  $edDir = Join-Path $work 'editor'
  New-Item -ItemType Directory -Force $edDir | Out-Null
  $utf8 = New-Object Text.UTF8Encoding $false
  $edA = Join-Path $edDir 'notes.txt'; [IO.File]::WriteAllText($edA, "alpha`r`nbeta`r`ngamma`r`n", $utf8)
  $edB = Join-Path $edDir 'gone.txt'; [IO.File]::WriteAllText($edB, "will be deleted`n", $utf8)
  $edC = Join-Path $edDir 'changed.txt'; [IO.File]::WriteAllText($edC, "one`n", $utf8)
  $edD = Join-Path $edDir 'from-cli.txt'; [IO.File]::WriteAllText($edD, "opened with --edit`n", $utf8)
  # Formatieren (#381): kompaktes JSON, JSONC mit Kommentar, ungueltiges JSON, XML.
  $edJ = Join-Path $edDir 'data.json'; [IO.File]::WriteAllText($edJ, "{`"b`":1,`"a`":[1,2]}`n", $utf8)
  $edJc = Join-Path $edDir 'tsconfig.json'; [IO.File]::WriteAllText($edJc, "{`n  // keep me`n  `"x`": 1,`n}`n", $utf8)
  $edBad = Join-Path $edDir 'bad.json'; [IO.File]::WriteAllText($edBad, "{`"a`": 1,,}`n", $utf8)
  $edX = Join-Path $edDir 'doc.xml'; [IO.File]::WriteAllText($edX, "<a><b>1</b><!-- c --></a>`n", $utf8)
  # PDF (#523): eine Seite mit einem Textfeld "name", Querverweistabelle mit echten Offsets.
  $edP = Join-Path $edDir 'form.pdf'
  $pdfObjs = @(
    '<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [4 0 R] >> >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Annots [4 0 R] >>',
    '<< /Type /Annot /Subtype /Widget /FT /Tx /T (name) /Rect [100 700 300 720] /P 3 0 R /F 4 >>'
  )
  $pdfSb = New-Object Text.StringBuilder
  [void]$pdfSb.Append("%PDF-1.7`n")
  $pdfOff = @()
  for ($i = 0; $i -lt $pdfObjs.Count; $i++) { $pdfOff += $pdfSb.Length; [void]$pdfSb.Append("$($i + 1) 0 obj`n$($pdfObjs[$i])`nendobj`n") }
  $pdfX = $pdfSb.Length
  [void]$pdfSb.Append("xref`n0 $($pdfObjs.Count + 1)`n0000000000 65535 f `n")
  foreach ($o in $pdfOff) { [void]$pdfSb.Append(("{0:D10} 00000 n `n" -f $o)) }
  [void]$pdfSb.Append("trailer`n<< /Size $($pdfObjs.Count + 1) /Root 1 0 R >>`nstartxref`n$pdfX`n%%EOF`n")
  [IO.File]::WriteAllText($edP, $pdfSb.ToString(), [Text.Encoding]::ASCII)
  $edPBytes = [IO.File]::ReadAllBytes($edP)
  $edBig = Join-Path $edDir 'big.log'
  $sw = New-Object IO.StreamWriter($edBig, $false, $utf8)
  for ($i = 1; $i -le 40000; $i++) { $sw.WriteLine("line $i of a large file generated at runtime for the editor smoke test") }
  $sw.Close()
  # Schalter der Editor-Einstellungen vor jedem Start setzen (settings.json -> editor).
  $script:edSw = @{ open = $false; edit = $false; save = $false; format = $false }
  $script:prestart = {
    $f = "$data\settings.json"; $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
    $ed = [pscustomobject]@{ large_file_mb = 1; agent_open = $script:edSw.open; agent_edit = $script:edSw.edit; agent_save = $script:edSw.save; agent_format = [bool]$script:edSw.format }
    $j | Add-Member -Force editor $ed
    [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
  }
  # Stufe Lesen: lesen ja, schreiben nein (auch mit eingeschalteten Schaltern).
  $script:edSw = @{ open = $true; edit = $true; save = $true; format = $true }
  Set-Level 'Read' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Editor, Nur lesen: editor_list/editor_read ja, open/edit/save nein' ($names -contains 'editor_list' -and $names -contains 'editor_read' -and $names -notcontains 'editor_open' -and $names -notcontains 'editor_edit' -and $names -notcontains 'editor_save') ($names -join ',')
  $el = Tool 'editor_list'
  Check 'Editor, Nur lesen: editor_list ohne offene Dokumente, Schalter gemeldet' (-not $el.err -and @($el.data.docs).Count -eq 0 -and $el.data.agents.open -eq $true) $el.text
  Check 'Editor, Nur lesen: editor_open verboten (Stufe)' ((Code (Tool 'editor_open' @{ path = $edA })) -eq 'forbidden')
  Check 'PDF, Nur lesen: pdf_read in tools/list, pdf_fill/pdf_annotate nicht (#523)' ($names -contains 'pdf_read' -and $names -notcontains 'pdf_fill' -and $names -notcontains 'pdf_annotate') ($names -join ',')
  Check 'PDF, Nur lesen: pdf_fill verboten (Stufe)' ((Code (Tool 'pdf_fill' @{ doc = 1; fields = @{ name = 'x' } })) -eq 'forbidden')
  # format_file (#381): validate ab Lesen, alles andere erst bei Steuern.
  Check 'Format, Nur lesen: format_file in tools/list' ($names -contains 'format_file') ($names -join ',')
  Check 'Format, Nur lesen: format_file op=format verboten (Stufe)' ((Code (Tool 'format_file' @{ path = $edJ; op = 'format' })) -eq 'forbidden')
  Check 'Format, Nur lesen: format_file op=validate erlaubt (Datei nicht offen -> not_found)' ((Code (Tool 'format_file' @{ path = $edJ; op = 'validate' })) -eq 'not_found')
  # Smart-Modus fuer Agenten (#397): get_diagnostics ab Lesen, fix_all erst bei Steuern.
  Check 'Diagnosen, Nur lesen: get_diagnostics in tools/list, fix_all nicht' ($names -contains 'get_diagnostics' -and $names -notcontains 'fix_all') ($names -join ',')
  $gd0 = Tool 'get_diagnostics'
  Check 'Diagnosen, Nur lesen: get_diagnostics ohne offene Dokumente -> leere Liste' (-not $gd0.err -and @($gd0.data.docs).Count -eq 0 -and $gd0.data.note -match 'untrusted|vertrauensw') $gd0.text
  Check 'Diagnosen, Nur lesen: fix_all verboten (Stufe)' ((Code (Tool 'fix_all' @{ path = $edA })) -eq 'forbidden')
  # Stufe Steuern, Schalter aus: forbidden mit Hinweis auf den Schalter.
  $script:edSw = @{ open = $false; edit = $false; save = $false; format = $false }
  Set-Level 'Control' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Editor, Steuern: alle fuenf editor_* in tools/list' (@('editor_list', 'editor_read', 'editor_open', 'editor_edit', 'editor_save' | Where-Object { $names -contains $_ }).Count -eq 5) ($names -join ',')
  $eo = Tool 'editor_open' @{ path = $edA }
  Check 'Editor, Schalter aus: editor_open forbidden mit Hinweis auf den Schalter' ((Code $eo) -eq 'forbidden' -and $eo.text -match 'Agents may open files|Agenten d') $eo.text
  Check 'Editor, Schalter aus: editor_edit forbidden' ((Code (Tool 'editor_edit' @{ doc = 1; old_text = 'a'; new_text = 'b' })) -eq 'forbidden')
  Check 'Editor, Schalter aus: editor_save forbidden' ((Code (Tool 'editor_save' @{ doc = 1 })) -eq 'forbidden')
  $pf0 = Tool 'pdf_fill' @{ doc = 1; fields = @{ name = 'x' } }
  Check 'PDF, Schalter aus: pdf_fill forbidden mit Hinweis auf den Schalter (#523)' ((Code $pf0) -eq 'forbidden' -and $pf0.text -match 'Agents may edit open files|Agenten d') $pf0.text
  Check 'PDF, Schalter aus: pdf_annotate forbidden' ((Code (Tool 'pdf_annotate' @{ doc = 1; page = 1; type = 'note'; rect = @(10, 10, 30, 30) })) -eq 'forbidden')
  $ff = Tool 'format_file' @{ path = $edJ; op = 'format' }
  Check 'Format, Schalter aus: format_file op=format forbidden mit Hinweis auf den Schalter' ((Code $ff) -eq 'forbidden' -and $ff.text -match 'Agents may format|Agenten d') $ff.text
  Check 'Format: format_file ohne op -> bad_args' ((Code (Tool 'format_file' @{ path = $edJ })) -eq 'bad_args')
  Check 'Diagnosen, Steuern: get_diagnostics und fix_all in tools/list' ($names -contains 'get_diagnostics' -and $names -contains 'fix_all') ($names -join ',')
  $fa0 = Tool 'fix_all' @{ path = $edA }
  Check 'Diagnosen, Schalter aus: fix_all forbidden mit Hinweis auf den Schalter' ((Code $fa0) -eq 'forbidden' -and $fa0.text -match 'Agents may format|Agenten d') $fa0.text
  # 3.4.0: ohne save-actions.json ist der Hauptschalter der Aktionen beim Speichern aus.
  $lsa = Tool 'list_save_actions'
  Check 'list_save_actions: Hauptschalter standardmaessig aus (3.4.0), keine Regeln' (-not $lsa.err -and $lsa.data.enabled -eq $false -and @($lsa.data.rules).Count -eq 0) $lsa.text
  Check 'Editor, Schalter aus: Datei unveraendert' ([IO.File]::ReadAllText($edA) -eq "alpha`r`nbeta`r`ngamma`r`n")
  # Steuern, alle Schalter an.
  $script:edSw = @{ open = $true; edit = $true; save = $true; format = $true }
  Set-Level 'Control' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  foreach ($bad in @('\\localhost\c$\Windows\win.ini', '\\wsl.localhost\Ubuntu\etc\hosts', '\\.\PhysicalDrive0', '\\?\C:\Windows\win.ini', 'C:\NUL', "$edDir\con.txt")) {
    Check "Editor: editor_open lehnt $bad ab (forbidden)" ((Code (Tool 'editor_open' @{ path = $bad })) -eq 'forbidden')
  }
  Check 'Editor: editor_open mit relativem Pfad -> bad_args' ((Code (Tool 'editor_open' @{ path = 'notes.txt' })) -eq 'bad_args')
  Check 'Editor: editor_open mit Ordner -> bad_args' ((Code (Tool 'editor_open' @{ path = $edDir })) -eq 'bad_args')
  Check 'Editor: editor_open fehlende Datei -> not_found' ((Code (Tool 'editor_open' @{ path = (Join-Path $edDir 'fehlt.txt') })) -eq 'not_found')
  $oa = Tool 'editor_open' @{ path = $edA }
  $A = $oa.data.doc
  Check 'Editor: editor_open oeffnet die Datei in einem neuen Tab' (-not $oa.err -and $A -and $oa.data.already_open -eq $false -and $oa.data.opened_by_agent -eq $true -and $oa.data.eol -eq 'crlf') $oa.text
  # #574: window_id wird vor dem Oeffnen geprueft (auch ohne show); mit show wechselt der Reiter des genannten Fensters
  $edW = Join-Path $edDir 'fenster574.txt'; [IO.File]::WriteAllText($edW, 'w')
  foreach ($sh574 in @($false, $true)) {
    Check "Editor: editor_open unbekannte window_id -> window_not_found (show = $sh574, #574)" ((Code (Tool 'editor_open' @{ path = $edW; window_id = 9; show = $sh574 })) -eq 'window_not_found')
  }
  Check 'Editor: editor_open window_id = 0 -> bad_args (#574)' ((Code (Tool 'editor_open' @{ path = $edW; window_id = 0 })) -eq 'bad_args')
  Check 'Editor: nach window_not_found ist nichts offen (#574)' (@((Tool 'editor_list').data.docs | Where-Object { $_.path -match 'fenster574' }).Count -eq 0)
  $oa2 = Tool 'editor_open' @{ path = $edA.ToUpper() }
  Check 'Editor: zweites editor_open (andere Schreibweise) -> derselbe Tab, already_open' ($oa2.data.doc -eq $A -and $oa2.data.already_open -eq $true) $oa2.text
  $rd = Tool 'editor_read' @{ doc = $A }
  Check 'Editor: editor_read liefert Zeilen mit \n und Hinweis untrusted' ($rd.data.text -eq "alpha`nbeta`ngamma`n" -and $rd.data.start_line -eq 1 -and $rd.data.note -match 'untrusted|vertrauensw') $rd.text
  $rp = Tool 'editor_read' @{ doc = $edA; offset = 2; limit = 1 }
  Check 'Editor: editor_read ueber den Pfad mit offset/limit' ($rp.data.text -eq 'beta' -and $rp.data.more_below -eq $true) $rp.text
  Check 'Editor: editor_edit mehrdeutig -> bad_args' ((Code (Tool 'editor_edit' @{ doc = $A; old_text = 'a'; new_text = 'x' })) -eq 'bad_args')
  Check 'Editor: editor_edit nicht gefunden -> not_found' ((Code (Tool 'editor_edit' @{ doc = $A; old_text = 'delta'; new_text = 'x' })) -eq 'not_found')
  $ed1 = Tool 'editor_edit' @{ doc = $A; old_text = 'beta'; new_text = 'BETA' }
  Check 'Editor: editor_edit ungespeichert, vom Agenten markiert' (-not $ed1.err -and $ed1.data.dirty -eq $true -and $ed1.data.agent_edited -eq $true -and $ed1.data.replaced -eq 1) $ed1.text
  Check 'Editor: Datei auf der Platte noch unveraendert' ([IO.File]::ReadAllText($edA) -eq "alpha`r`nbeta`r`ngamma`r`n")
  $ed2 = Tool 'editor_edit' @{ doc = $A; start_line = 1; end_line = 0; text = 'top' }
  Check 'Editor: editor_edit mit Zeilen (einfuegen)' (-not $ed2.err -and (Tool 'editor_read' @{ doc = $A; limit = 2 }).data.text -eq "top`nalpha") $ed2.text
  $sv = Tool 'editor_save' @{ doc = $A }
  Check 'Editor: editor_save speichert die offene Datei' (-not $sv.err -and $sv.data.saved -eq $true) $sv.text
  Check 'Editor: gespeichert mit den Zeilenenden der Datei (CRLF)' ([IO.File]::ReadAllText($edA) -eq "top`r`nalpha`r`nBETA`r`ngamma`r`n") ([IO.File]::ReadAllText($edA))
  Check 'Editor: editor_save ohne Aenderungen -> saved false' ((Tool 'editor_save' @{ doc = $A }).data.saved -eq $false)
  # Unbenannter Tab: anlegen ja, speichern nur der Nutzer.
  $un = Tool 'editor_open' @{ untitled = $true; text = "draft`r`ntext" }
  Check 'Editor: unbenannter Tab mit Text' (-not $un.err -and $un.data.untitled -eq $true -and $null -eq $un.data.path) $un.text
  # Text "draft", Zeilenumbruch, "text": 10 Bytes, 2 Zeilen, utf-8, lf - die Antwort zaehlt NACH dem Einfuegen (#451)
  Check 'Editor: editor_open untitled meldet bytes/lines/encoding/eol nach dem Einfuegen (#451)' ($un.data.bytes -eq 10 -and $un.data.lines -eq 2 -and $un.data.encoding -eq 'utf-8' -and $un.data.eol -eq 'lf') $un.text
  Check 'Editor: unbenannter Tab nicht speicherbar (forbidden)' ((Code (Tool 'editor_save' @{ doc = $un.data.doc })) -eq 'forbidden')
  # App-Befehle Editor (#527): Reiterliste, Optionen, Teilen, Sprache/Modus (nie Smart), Schliessen nur eigener Dokumente ohne
  # ungespeicherte Aenderungen. Eigene Datei, damit $A fuer die folgenden Pruefungen offen bleibt.
  $etl = Tool 'run_app_command' @{ command = 'editor.tab.list' }
  $etA = @($etl.data.splits | ForEach-Object { $_.tabs } | Where-Object { $_.doc -eq $A })
  Check 'App-Befehle Editor: editor.tab.list nennt Reiter mit opened_by_agent (#527)' (-not $etl.err -and $etA.Count -ge 1 -and $etA[0].opened_by_agent -eq $true -and $etA[0].kind -eq 'file' -and $etl.data.note) $etl.text
  $eop = Tool 'run_app_command' @{ command = 'editor.options.get' }
  Check 'App-Befehle Editor: editor.options.get liefert Schalter und Sprachen (#527)' (-not $eop.err -and $eop.data.agent_switches.open -eq $true -and @($eop.data.languages | Where-Object id -eq 'python').Count -eq 1) $eop.text
  $edK = Join-Path $edDir 'cmds.txt'; [IO.File]::WriteAllText($edK, "one`n", $utf8)
  $K = (Tool 'editor_open' @{ path = $edK }).data.doc
  $nSplits = @($etl.data.splits).Count
  $focBefore = @((Tool 'run_app_command' @{ command = 'editor.tab.list' }).data.splits | Where-Object { $_.focused }) | ForEach-Object { $_.group }
  $esp = Tool 'run_app_command' @{ command = 'editor.tab.split'; args = @{ doc = $K; direction = 'down' } }
  Check 'App-Befehle Editor: editor.tab.split legt eine Teilung an (#527)' (-not $esp.err -and $esp.data.doc -eq $K -and @((Tool 'run_app_command' @{ command = 'editor.tab.list' }).data.splits).Count -eq ($nSplits + 1)) $esp.text
  $etl2 = Tool 'run_app_command' @{ command = 'editor.tab.list' }
  Check 'App-Befehle Editor: Teilen behaelt den Fokus, eigenes Dokument opened_by_you (#527)' ((@($etl2.data.splits | Where-Object { $_.focused }) | ForEach-Object { $_.group }) -eq $focBefore -and @($etl2.data.splits | ForEach-Object { $_.tabs } | Where-Object { $_.doc -eq $K -and $_.opened_by_you -eq $true }).Count -ge 2) $etl2.text
  Check 'App-Befehle Editor: editor.tab.split mit falscher Richtung -> bad_args (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.tab.split'; args = @{ doc = $K; direction = 'up' } })) -eq 'bad_args')
  $esl = Tool 'run_app_command' @{ command = 'editor.doc.set_language'; args = @{ doc = $K; language = 'python' } }
  $eslU = @($esl.data.undo)
  Check 'App-Befehle Editor: editor.doc.set_language mit undo (#527)' (-not $esl.err -and $esl.data.language -eq 'python' -and $eslU.Count -eq 1 -and $eslU[0].command -eq 'editor.doc.set_language' -and $null -eq $eslU[0].args.language) $esl.text
  if ($eslU.Count -eq 1) { Check 'App-Befehle Editor: undo von set_language laeuft (#527)' (-not (Tool 'run_app_command' @{ command = $eslU[0].command; args = @{ doc = $K; language = $null } }).err) }
  Check 'App-Befehle Editor: set_language ohne language -> bad_args (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.doc.set_language'; args = @{ doc = $K } })) -eq 'bad_args')
  Check 'App-Befehle Editor: unbekannte Sprache -> bad_args (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.doc.set_language'; args = @{ doc = $K; language = 'klingon' } })) -eq 'bad_args')
  Check 'App-Befehle Editor: set_mode syntax geht (#527)' (-not (Tool 'run_app_command' @{ command = 'editor.doc.set_mode'; args = @{ doc = $K; mode = 'syntax' } }).err)
  Check 'App-Befehle Editor: set_mode smart -> forbidden (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.doc.set_mode'; args = @{ doc = $K; mode = 'smart' } })) -eq 'forbidden')
  $ecx = Tool 'run_app_command' @{ command = 'editor.tab.close'; args = @{ doc = 987654 } }
  Check 'App-Befehle Editor: unbekanntes Dokument -> not_found (#527)' ((Code $ecx) -eq 'not_found') $ecx.text
  Check 'App-Befehle Editor: doc 0 bzw. negativ -> bad_args (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.tab.close'; args = @{ doc = 0 } })) -eq 'bad_args' -and (Code (Tool 'run_app_command' @{ command = 'editor.doc.set_mode'; args = @{ doc = -3; mode = 'text' } })) -eq 'bad_args')
  Check 'App-Befehle Editor: ungespeicherter Tab wird nie geschlossen -> forbidden (#527)' ((Code (Tool 'run_app_command' @{ command = 'editor.tab.close'; args = @{ doc = $un.data.doc } })) -eq 'forbidden')
  $ecl = Tool 'run_app_command' @{ command = 'editor.tab.close'; args = @{ doc = $K } }
  Check 'App-Befehle Editor: editor.tab.close schliesst alle Reiter des eigenen Dokuments (#527)' (-not $ecl.err -and $ecl.data.tabs_closed -ge 2 -and @((Tool 'editor_list').data.docs | Where-Object { $_.id -eq $K }).Count -eq 0 -and [IO.File]::ReadAllText($edK) -eq "one`n") $ecl.text
  Check 'App-Befehle Editor: Einstellungen und Regeln beim Speichern nie (#527)' ((Tool 'run_app_command' @{ command = 'editor.settings.set' }).data.error.reason -eq 'never_for_agents' -and (Tool 'run_app_command' @{ command = 'editor.save_rule.enable' }).data.error.reason -eq 'unknown_command')
  # Auf der Platte geloescht: nicht speichern.
  $ob = Tool 'editor_open' @{ path = $edB }
  [void](Tool 'editor_edit' @{ doc = $ob.data.doc; old_text = 'deleted'; new_text = 'kept' })
  Remove-Item -LiteralPath $edB -Force
  Start-Sleep 4
  Check 'Editor: geloeschte Datei nicht speicherbar (forbidden), nicht neu angelegt' ((Code (Tool 'editor_save' @{ doc = $ob.data.doc })) -eq 'forbidden' -and -not (Test-Path -LiteralPath $edB))
  # Auf der Platte geaendert + ungespeichert: conflict, der Nutzer entscheidet.
  $oc = Tool 'editor_open' @{ path = $edC }
  [void](Tool 'editor_edit' @{ doc = $oc.data.doc; old_text = 'one'; new_text = 'mine' })
  [IO.File]::WriteAllText($edC, "theirs`n", $utf8)
  Start-Sleep 4
  $lc = @((Tool 'editor_list').data.docs) | Where-Object { $_.id -eq $oc.data.doc }
  Check 'Editor: Plattenaenderung erkannt (disk = changed)' ($lc.disk -eq 'changed') ($lc | ConvertTo-Json -Compress)
  Check 'Editor: Speichern bei Plattenaenderung -> conflict, Datei bleibt' ((Code (Tool 'editor_save' @{ doc = $oc.data.doc })) -eq 'conflict' -and [IO.File]::ReadAllText($edC) -eq "theirs`n")
  # format_file (#381): offene JSON/XML-Dokumente, Ergebnis ungespeichert und vom Agenten markiert.
  $oj = Tool 'editor_open' @{ path = $edJ }
  $J = $oj.data.doc
  $fv = Tool 'format_file' @{ path = $edJ; op = 'validate' }
  Check 'Format: validate -> valid, nichts geaendert' (-not $fv.err -and $fv.data.valid -eq $true -and $fv.data.changed -eq $false -and $fv.data.kind -eq 'json' -and $fv.data.dirty -eq $false) $fv.text
  $fm = Tool 'format_file' @{ doc = $J; op = 'format' }
  Check 'Format: format -> geaendert, ungespeichert, vom Agenten markiert' (-not $fm.err -and $fm.data.changed -eq $true -and $fm.data.dirty -eq $true -and $fm.data.agent_edited -eq $true -and $fm.data.lines -gt 2) $fm.text
  Check 'Format: JSON ohne Smart-Modus -> engine builtin (#397)' ($fm.data.engine -eq 'builtin') $fm.text
  # Smart-Modus fuer Agenten (#397): Dokumente im Textmodus sind nicht im Smart-Modus.
  $gdA = Tool 'get_diagnostics' @{ path = $edA }
  Check 'Diagnosen: Textdatei -> state not_smart mit reason off' (-not $gdA.err -and @($gdA.data.docs).Count -eq 1 -and $gdA.data.docs[0].state -eq 'not_smart' -and $gdA.data.docs[0].reason -eq 'off' -and $gdA.data.docs[0].message) $gdA.text
  $gdAll = Tool 'get_diagnostics' @{ min_severity = 'warning'; limit = 50 }
  Check 'Diagnosen: ohne Ziel nur Smart-Dokumente, die uebrigen in not_smart' (-not $gdAll.err -and @($gdAll.data.docs).Count -eq 0 -and $gdAll.data.not_smart -ge 1 -and $gdAll.data.truncated -eq $false) $gdAll.text
  Check 'Diagnosen: path und doc zugleich -> bad_args' ((Code (Tool 'get_diagnostics' @{ path = $edA; doc = $A })) -eq 'bad_args')
  Check 'Diagnosen: unbekannte min_severity -> bad_args' ((Code (Tool 'get_diagnostics' @{ min_severity = 'fatal' })) -eq 'bad_args')
  Check 'Diagnosen: unbekanntes Feld -> bad_args' ((Code (Tool 'get_diagnostics' @{ severity = 'error' })) -eq 'bad_args')
  $faA = Tool 'fix_all' @{ path = $edA }
  Check 'Diagnosen: fix_all auf Textdatei -> not_smart, nichts geaendert' ((Code $faA) -eq 'not_smart' -and $faA.text -match 'off') $faA.text
  Check 'Diagnosen: fix_all ohne Ziel -> bad_args' ((Code (Tool 'fix_all')) -eq 'bad_args')
  Check 'Diagnosen: fix_all auf nicht offene Datei -> not_found' ((Code (Tool 'fix_all' @{ path = (Join-Path $edDir 'fehlt.rs') })) -eq 'not_found')
  Check 'Format: Datei auf der Platte unveraendert' ([IO.File]::ReadAllText($edJ) -eq "{`"b`":1,`"a`":[1,2]}`n")
  $fs = Tool 'format_file' @{ doc = $J; op = 'sort_keys' }
  $tj = (Tool 'editor_read' @{ doc = $J }).data.text
  Check 'Format: sort_keys sortiert die Schluessel' (-not $fs.err -and $tj.IndexOf('"a"') -lt $tj.IndexOf('"b"')) $tj
  $fn = Tool 'format_file' @{ doc = $J; op = 'minify' }
  Check 'Format: minify -> eine Zeile' (-not $fn.err -and ((Tool 'editor_read' @{ doc = $J }).data.text.Trim() -notmatch "`n")) $fn.text
  [void](Tool 'editor_open' @{ path = $edBad })
  $fb = Tool 'format_file' @{ path = $edBad; op = 'format' }
  Check 'Format: ungueltig -> valid false mit Zeile/Spalte, nichts geaendert' (-not $fb.err -and $fb.data.valid -eq $false -and $fb.data.changed -eq $false -and $fb.data.error.line -eq 1 -and $fb.data.error.column -ge 1 -and $fb.data.dirty -eq $false) $fb.text
  [void](Tool 'editor_open' @{ path = $edJc })
  Check 'Format: JSONC minify ohne remove_comments -> bad_args' ((Code (Tool 'format_file' @{ path = $edJc; op = 'minify' })) -eq 'bad_args')
  $fc = Tool 'format_file' @{ path = $edJc; op = 'format' }
  Check 'Format: JSONC format behaelt den Kommentar' (-not $fc.err -and $fc.data.kind -eq 'jsonc' -and (Tool 'editor_read' @{ doc = $edJc }).data.text -match 'keep me') $fc.text
  $fcm = Tool 'format_file' @{ path = $edJc; op = 'minify'; remove_comments = $true }
  Check 'Format: JSONC minify mit remove_comments entfernt ihn' (-not $fcm.err -and (Tool 'editor_read' @{ doc = $edJc }).data.text -notmatch 'keep me') $fcm.text
  [void](Tool 'editor_open' @{ path = $edX })
  $fx = Tool 'format_file' @{ path = $edX; op = 'format' }
  Check 'Format: XML format behaelt den Kommentar' (-not $fx.err -and $fx.data.kind -eq 'xml' -and (Tool 'editor_read' @{ doc = $edX }).data.text -match '<!-- c -->') $fx.text
  Check 'Format: XML sort_keys -> bad_args' ((Code (Tool 'format_file' @{ path = $edX; op = 'sort_keys' })) -eq 'bad_args')
  Check 'Format: Text ist weder JSON noch XML -> not_supported' ((Code (Tool 'format_file' @{ path = $edA; op = 'validate' })) -eq 'not_supported')
  # PDF (#523): lesen, ausfuellen, Anmerkung - ungespeichert; Text-Werkzeuge lehnen PDFs ab, speichern nur der Nutzer.
  $op = Tool 'editor_open' @{ path = $edP }
  $P = $op.data.doc
  Check 'PDF: editor_open oeffnet das PDF (kind = pdf)' (-not $op.err -and $op.data.kind -eq 'pdf') $op.text
  Check 'PDF: editor_read auf PDF -> not_supported mit Hinweis auf pdf_read' ((Code (Tool 'editor_read' @{ doc = $P })) -eq 'not_supported')
  Check 'PDF: pdf_read auf Textdatei -> not_supported' ((Code (Tool 'pdf_read' @{ doc = $A })) -eq 'not_supported')
  $pr = Tool 'pdf_read' @{ doc = $P; text = $false }
  Check 'PDF: pdf_read liefert Seiten, Feld und Hinweis untrusted' (-not $pr.err -and $pr.data.pages -eq 1 -and @($pr.data.fields | Where-Object { $_.name -eq 'name' -and $_.type -eq 'text' }).Count -eq 1 -and $pr.data.page_info[0].width -eq 595 -and $pr.data.note -match 'untrusted|vertrauensw') $pr.text
  $prt = Tool 'pdf_read' @{ doc = $P }
  Check 'PDF: pdf_read mit Text -> text oder text_error (ohne PDF-Engine)' (-not $prt.err -and ($null -ne $prt.data.text -or $prt.data.text_error)) $prt.text
  Check 'PDF: pdf_fill unbekanntes Feld -> not_found' ((Code (Tool 'pdf_fill' @{ doc = $P; fields = @{ nope = 'x' } })) -eq 'not_found')
  $pf = Tool 'pdf_fill' @{ doc = $P; fields = @{ name = 'SmokeValue42' } }
  Check 'PDF: pdf_fill ungespeichert, vom Agenten markiert' (-not $pf.err -and $pf.data.dirty -eq $true -and $pf.data.agent_edited -eq $true) $pf.text
  Check 'PDF: pdf_read zeigt den neuen Wert' (@((Tool 'pdf_read' @{ doc = $P; text = $false }).data.fields | Where-Object { $_.name -eq 'name' })[0].value[0] -eq 'SmokeValue42')
  $pa = Tool 'pdf_annotate' @{ doc = $P; page = 1; type = 'note'; rect = @(500, 760, 520, 780); contents = 'smoke note' }
  Check 'PDF: pdf_annotate setzt eine Notiz' (-not $pa.err -and $pa.data.annotations_on_page -eq 1 -and $pa.data.page -eq 1) $pa.text
  Check 'PDF: pdf_annotate type link -> bad_args' ((Code (Tool 'pdf_annotate' @{ doc = $P; page = 1; type = 'link'; rect = @(0, 0, 10, 10) })) -eq 'bad_args')
  Check 'PDF: editor_save auf PDF -> not_supported (nur der Nutzer speichert)' ((Code (Tool 'editor_save' @{ doc = $P })) -eq 'not_supported')
  Check 'PDF: Datei auf der Platte unveraendert' ([Convert]::ToBase64String([IO.File]::ReadAllBytes($edP)) -eq [Convert]::ToBase64String($edPBytes))
  # Grosse Datei (zur Laufzeit erzeugt): lesen ja (gedeckelt), bearbeiten nein.
  $og = Tool 'editor_open' @{ path = $edBig }
  Check 'Editor: grosse Datei geoeffnet (large)' (-not $og.err -and $og.data.large -eq $true -and $og.data.lines -ge 40000) $og.text
  $rg = Tool 'editor_read' @{ doc = $og.data.doc; offset = 39995; limit = 10 }
  Check 'Editor: grosse Datei, Ende lesbar' ($rg.data.text -match 'line 40000 of' -and $rg.data.more_below -eq $false) $rg.text
  $rm = Tool 'editor_read' @{ doc = $og.data.doc; limit = 5000 }
  Check 'Editor: editor_read hoechstens 2000 Zeilen / 128 KB' ((($rm.data.end_line - $rm.data.start_line + 1) -le 2000) -and $rm.data.text.Length -le 131072 -and $rm.data.more_below -eq $true) "$($rm.data.start_line)-$($rm.data.end_line)"
  Check 'Editor: grosse Datei nicht bearbeitbar (too_large)' ((Code (Tool 'editor_edit' @{ doc = $og.data.doc; old_text = 'line 1 of'; new_text = 'x' })) -eq 'too_large')
  Check 'Format: grosse Datei nicht formatierbar (too_large)' ((Code (Tool 'format_file' @{ doc = $og.data.doc; op = 'format' })) -eq 'too_large')
  # --edit aus einer zweiten Instanz: Datei erscheint als Tab (nicht vom Agenten geoeffnet).
  $second = Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle Hidden -ArgumentList '--edit', "`"$edD`""
  [void]$second.WaitForExit(10000)
  Start-Sleep 2
  $ld = @((Tool 'editor_list').data.docs) | Where-Object { $_.path -and $_.path -ieq $edD }
  Check 'Editor: paneldeck --edit oeffnet die Datei im laufenden Hub' ($ld -and $ld.opened_by_agent -eq $false) ((@((Tool 'editor_list').data.docs) | ForEach-Object path) -join ',')
  Check 'Editor: zweite Instanz hat sich beendet (Weiterleitung)' ($second.HasExited) ''
  # Protokoll ohne Dateiinhalt
  $log = if (Test-Path "$data\mcp-log.jsonl") { [IO.File]::ReadAllText("$data\mcp-log.jsonl") } else { '' }
  Check 'Editor: mcp-log.jsonl nennt editor_*, aber keinen Dateiinhalt' ($log -match 'editor_edit' -and $log -notmatch 'BETA' -and $log -notmatch 'draft') ''
  Check 'Format: mcp-log.jsonl nennt format_file, aber keinen Dateiinhalt' ($log -match 'format_file' -and $log -notmatch 'keep me') ''
  Check 'Diagnosen: mcp-log.jsonl nennt get_diagnostics und fix_all' ($log -match 'get_diagnostics' -and $log -match 'fix_all') ''
  Check 'PDF: mcp-log.jsonl nennt pdf_fill, aber keinen Feldwert' ($log -match 'pdf_fill' -and $log -notmatch 'SmokeValue42' -and $log -notmatch 'smoke note') ''
  $script:prestart = $null

  Write-Host "== Reiter Zeit (#164): Wecker, Timer, Stoppuhren, Weltuhren, Geburtstage ueber MCP" -ForegroundColor Cyan
  Set-Level 'Read'
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  $readT = @('list_alarms', 'list_timers', 'list_stopwatches', 'list_clocks', 'list_birthdays')
  $ctlT = @('create_alarm', 'update_alarm', 'create_timer', 'update_timer', 'create_stopwatch', 'control_stopwatch')
  Check 'Zeit, Stufe Lesen: Lese-Werkzeuge da, Steuer-Werkzeuge nicht' ((@($readT | Where-Object { $names -notcontains $_ }).Count -eq 0) -and (@($ctlT | Where-Object { $names -contains $_ }).Count -eq 0)) ($names -join ',')
  Check 'Zeit: kein Werkzeug zum Loeschen, keins zum Aendern von Weltuhren/Geburtstagen' (-not ($names | Where-Object { $_ -match '^(delete|remove)_(alarm|timer|stopwatch|clock|birthday)' -or $_ -match '^(create|update)_(clock|birthday)' })) ''
  $la = Tool 'list_alarms'
  Check 'Zeit: list_alarms liefert eine (leere) Liste' (-not $la.err -and $null -ne $la.data.alarms) $la.text
  Check 'Zeit, Stufe Lesen: create_alarm verboten (forbidden)' ((Code (Tool 'create_alarm' @{ time = '07:00' })) -eq 'forbidden')
  Set-Level 'Control'
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Zeit, Stufe Steuern: alle elf Werkzeuge da' ((@(($readT + $ctlT) | Where-Object { $names -notcontains $_ }).Count -eq 0)) ($names -join ',')
  $ca = Tool 'create_alarm' @{ time = '07:30'; name = 'Smoke-Wecker'; days = @('mon', 'fri'); sound = 'bell' }
  Check 'create_alarm: Wecker mit Tagen, Klang und naechstem Termin' (-not $ca.err -and $ca.data.alarm.time -eq '07:30' -and $ca.data.alarm.once -eq $false -and $ca.data.alarm.sound -eq 'bell' -and $null -ne $ca.data.alarm.next) $ca.text
  Check 'create_alarm: falsche Uhrzeit -> bad_args' ((Code (Tool 'create_alarm' @{ time = '25:00' })) -eq 'bad_args')
  Check 'create_alarm: eigene Klangdatei nicht erlaubt -> bad_args' ((Code (Tool 'create_alarm' @{ time = '07:00'; sound = 'file:C:\x.wav' })) -eq 'bad_args')
  $ua = Tool 'update_alarm' @{ alarm = $ca.data.alarm.id; enabled = $false }
  Check 'update_alarm: ausschalten, kein naechster Termin' (-not $ua.err -and $ua.data.alarm.enabled -eq $false -and $null -eq $ua.data.alarm.next) $ua.text
  Check 'update_alarm: unbekannte Kennung -> not_found' ((Code (Tool 'update_alarm' @{ alarm = 99999 })) -eq 'not_found')
  $ct = Tool 'create_timer' @{ duration = '4m'; name = 'Smoke-Tee' }
  Check 'create_timer: laeuft mit 240 s' (-not $ct.err -and $ct.data.timer.state -eq 'running' -and $ct.data.timer.duration_seconds -eq 240 -and $ct.data.timer.remaining_seconds -le 240) $ct.text
  $ut = Tool 'update_timer' @{ timer = $ct.data.timer.id; action = 'pause' }
  Check 'update_timer: pause' (-not $ut.err -and $ut.data.timer.state -eq 'paused') $ut.text
  $short = Tool 'create_timer' @{ duration = 1; name = 'Smoke-Kurz' }
  Start-Sleep 3
  $lt = Tool 'list_timers'
  $k = @($lt.data.timers) | Where-Object { $_.id -eq $short.data.timer.id }
  Check 'Timer laeuft ab: expired mit expired_at, klingelt' ($k.state -eq 'expired' -and [string]$k.expired_at -ne '' -and $k.ringing -eq $true) ($k | ConvertTo-Json -Compress)
  $rs = Tool 'update_timer' @{ timer = $short.data.timer.id; action = 'reset' }
  Check 'update_timer reset: bereit, klingelt nicht mehr' (-not $rs.err -and $rs.data.timer.state -eq 'idle' -and $rs.data.timer.ringing -eq $false) $rs.text
  $cs = Tool 'create_stopwatch' @{ name = 'Smoke-Uhr' }
  Start-Sleep 1
  $lp = Tool 'control_stopwatch' @{ stopwatch = $cs.data.stopwatch.id; action = 'lap' }
  $st = Tool 'control_stopwatch' @{ stopwatch = $cs.data.stopwatch.id; action = 'stop' }
  Check 'Stoppuhr: Runde und Stopp' (-not $lp.err -and @($lp.data.stopwatch.laps).Count -eq 1 -and $st.data.stopwatch.running -eq $false -and $st.data.stopwatch.elapsed_ms -ge 900) $st.text
  Check 'Stoppuhr steht: Runde -> not_running' ((Code (Tool 'control_stopwatch' @{ stopwatch = $cs.data.stopwatch.id; action = 'lap' })) -eq 'not_running')
  $lc = Tool 'list_clocks'; $lb = Tool 'list_birthdays'
  Check 'list_clocks und list_birthdays lesbar' (-not $lc.err -and -not $lb.err -and $null -ne $lc.data.clocks -and $null -ne $lb.data.birthdays) "$($lc.text) / $($lb.text)"
  # #412: additives Feld abbreviation (Kuerzel wie PST/CEST oder null, nie numerisch wie +03); Agenten legen keine Weltuhren an,
  # darum pruefen wir die Werkzeugbeschreibung immer und das Feld je vorhandener Uhr
  $lcDesc = [string](@((Rpc 'tools/list').result.tools | Where-Object { $_.name -eq 'list_clocks' })[0].description)
  $badAbbr = @(@($lc.data.clocks) | Where-Object { $null -ne $_ -and (-not ($_.PSObject.Properties.Name -contains 'abbreviation') -or ($null -ne $_.abbreviation -and [string]$_.abbreviation -notmatch '^[A-Za-z]{2,5}$')) })
  Check 'list_clocks (#412): Feld abbreviation beschrieben, je Uhr Kuerzel oder null (nie numerisch)' ($lcDesc -match 'abbreviation' -and $badAbbr.Count -eq 0) "$lcDesc / $($lc.text)"
  $log = if (Test-Path "$data\mcp-log.jsonl") { [IO.File]::ReadAllText("$data\mcp-log.jsonl") } else { '' }
  Check 'Zeit: Aufrufe im Agenten-Protokoll' ($log -match 'create_timer' -and $log -match 'control_stopwatch') ''
  $script:prestart = $null
  Write-Host "== Kalender (#164): list/create/update_calendar_event" -ForegroundColor Cyan
  # Testwoche relativ zu heute (frueher ein festes Datum, das mit der Zeit veraltete): naechster Montag ab morgen, damit alle 10 Termine
  # der Serie in der Zukunft liegen (5 naechste Termine). Liegt ein 13. in der Woche, eine Woche weiter: Der ODER-Fall
  # (13. oder Freitag) traefe sonst zweimal, und sein Termin um 00:00 stuende vor der Serie.
  $calD = (Get-Date).Date.AddDays(1)
  while ($calD.DayOfWeek -ne [DayOfWeek]::Monday) { $calD = $calD.AddDays(1) }
  while (@(0..6 | Where-Object { $calD.AddDays($_).Day -eq 13 }).Count -gt 0) { $calD = $calD.AddDays(7) }
  $calInv = [Globalization.CultureInfo]::InvariantCulture
  $calMon = $calD.ToString('yyyy-MM-dd', $calInv)
  $calTue = $calD.AddDays(1).ToString('yyyy-MM-dd', $calInv)
  $calWed = $calD.AddDays(2).ToString('yyyy-MM-dd', $calInv)
  $calSun = $calD.AddDays(6).ToString('yyyy-MM-dd', $calInv)
  Set-Level 'Read' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Kalender, Nur lesen: list_calendar_events ja, create/update nein' ($names -contains 'list_calendar_events' -and $names -notcontains 'create_calendar_event' -and $names -notcontains 'update_calendar_event') ($names -join ',')
  $cl = Tool 'list_calendar_events' @{ from = $calMon; to = $calSun }
  Check 'Kalender, Nur lesen: leere Woche, Zeitzone gemeldet' (-not $cl.err -and $cl.data.total -eq 0 -and [string]$cl.data.timezone -ne '') $cl.text
  Check 'Kalender, Nur lesen: create_calendar_event verboten' ((Code (Tool 'create_calendar_event' @{ title = 'x'; start = "${calMon}T09:00" })) -eq 'forbidden')
  Set-Level 'Control' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Kalender, Steuern: alle drei Werkzeuge, kein Loeschen' (@('list_calendar_events', 'create_calendar_event', 'update_calendar_event' | Where-Object { $names -contains $_ }).Count -eq 3 -and -not ($names | Where-Object { $_ -match 'delete.*calendar' })) ($names -join ',')
  $cc = Tool 'create_calendar_event' @{ title = 'Smoke-Standup'; start = "${calMon}T09:00"; duration_minutes = 15; cron = '0 9 * * MON-FRI'; count = 10; note = 'geheime Notiz' }
  Check 'create_calendar_event: Serie mit 5 naechsten Terminen' (-not $cc.err -and $cc.data.event.recurrence.cron -eq '0 9 * * MON-FRI' -and @($cc.data.next_occurrences).Count -eq 5 -and $cc.data.event.origin -eq 'agent') $cc.text
  $cid = $cc.data.event.event_id
  $co = Tool 'create_calendar_event' @{ title = 'Smoke-Odd'; start = '2026-11-13T00:00'; cron = '0 0 13 * FRI' }
  Check 'create_calendar_event: ODER-Fall mit warning' (-not $co.err -and [string]$co.data.warning -ne '') $co.text
  $ca = Tool 'create_calendar_event' @{ title = 'Smoke-Trip'; start = $calWed; days = 3 }
  Check 'create_calendar_event: ganztaegig ueber mehrere Tage' ($ca.data.event.all_day -eq $true -and $ca.data.event.duration_minutes -eq 4320) $ca.text
  $cl = Tool 'list_calendar_events' @{ from = $calMon; to = $calSun; limit = 3 }
  Check 'list_calendar_events: Woche mit Serie, Reise und ODER-Fall, seitenweise' ($cl.data.total -eq 7 -and @($cl.data.items).Count -eq 3 -and $cl.data.more -eq $true -and $cl.data.items[0].event_id -eq $cid) $cl.text
  $cu = Tool 'update_calendar_event' @{ event = $cid; title = 'Smoke-Daily'; exceptions = @($calTue) }
  Check 'update_calendar_event: Titel und Ausnahme, Rest unveraendert' (-not $cu.err -and $cu.data.event.title -eq 'Smoke-Daily' -and $cu.data.event.duration_minutes -eq 15 -and @($cu.data.event.recurrence.exceptions)[0] -eq $calTue) $cu.text
  Check 'update_calendar_event: unbekannte Kennung -> not_found' ((Code (Tool 'update_calendar_event' @{ event = 99999; title = 'x' })) -eq 'not_found')
  Check 'create_calendar_event: kaputter Ausdruck -> bad_args' ((Code (Tool 'create_calendar_event' @{ title = 'x'; start = "${calMon}T09:00"; cron = '61 * * * *' })) -eq 'bad_args')
  Check 'list_calendar_events: mehr als 366 Tage -> bad_args' ((Code (Tool 'list_calendar_events' @{ from = '2026-01-01'; to = '2027-06-01' })) -eq 'bad_args')
  $log = if (Test-Path "$data\mcp-log.jsonl") { [IO.File]::ReadAllText("$data\mcp-log.jsonl") } else { '' }
  Check 'Kalender: mcp-log.jsonl nennt die Werkzeuge, aber keine Notiz' ($log -match 'create_calendar_event' -and $log -notmatch 'geheime Notiz') ''

  Write-Host "== Zugriff je Projekt (#386): gesperrtes Projekt, Fuer alle, private Karte, Papierkorb" -ForegroundColor Cyan
  # Die Bruecke dieses Skripts ist ein externer Agent (keine Sitzung): Sie erreicht nur Bereiche mit "Fuer alle".
  # Projekt 1 "Standard" = wie global + fuer alle (Stand nach dem Update), 2 "Gesperrt" = aus, 3 "Freigegeben" = nur lesen + fuer alle.
  if (-not $py) {
    Skip 'Zugriff je Projekt (#386)' 'kein python fuer die Praeparierung der Datenbank'
  } else {
    $u8a = New-Object Text.UTF8Encoding $false
    function Set-SmokeSetting([string]$name, $value) {
      $f = "$data\settings.json"
      $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
      $j | Add-Member -Force -NotePropertyName $name -NotePropertyValue $value
      [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), $u8a)
    }
    $seedA = @'
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
mode = sys.argv[2]
if mode == 'simple':
    now = '2026-01-01T00:00:00'
    pos = (c.execute('SELECT COALESCE(MAX(position), 0) FROM todo_items').fetchone()[0] or 0) + 1
    c.execute("INSERT INTO todo_items (title, body, position, created_at, updated_at, private) VALUES ('Smoke-Oeffentlich-386', '', ?, ?, ?, 0)", (pos, now, now))
    c.execute("INSERT INTO todo_items (title, body, position, created_at, updated_at, private) VALUES ('Smoke-Privat-386', '', ?, ?, ?, 1)", (pos + 1, now, now))
    print(c.execute('SELECT last_insert_rowid()').fetchone()[0])
c.execute("INSERT INTO meta (key,value) VALUES ('expert_mode', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", ('0' if mode == 'simple' else '1',))
c.commit()
c.close()
'@
    $seedAFile = "$work\seed-access.py"; [IO.File]::WriteAllText($seedAFile, $seedA, $u8a)
    Stop-Hub
    $st = [ordered]@{
      sessions = @(
        [ordered]@{ id = 970; name = 'Smoke-Offen'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 1 },
        [ordered]@{ id = 971; name = 'Smoke-Gesperrt'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 2 },
        [ordered]@{ id = 972; name = 'Smoke-Lesen'; custom_name = $true; shell_id = 'powershell'; cwd = "$proj"; project = 3 })
      next_id = 973
      projects = @(
        [ordered]@{ id = 1; name = 'Standard'; agent_access = [ordered]@{ level = 'global'; for_all = $true } },
        [ordered]@{ id = 2; name = 'Gesperrt'; agent_access = [ordered]@{ level = 'off'; for_all = $false } },
        [ordered]@{ id = 3; name = 'Freigegeben'; agent_access = [ordered]@{ level = 'read'; for_all = $true } })
      active_project = 1
    }
    [IO.File]::WriteAllText("$data\state.json", ($st | ConvertTo-Json -Depth 8), $u8a)
    Set-SmokeSetting 'agent_delete' $false
    Set-SmokeSetting 'agent_create_projects' $false
    # (a)-(c) im einfachen Modus: eine oeffentliche und eine private Karte (ohne Projekt = "Allgemein").
    $script:privId = $null
    $script:prestart = { $env:PYTHONUTF8 = '1'; $script:privId = (& python -I $seedAFile "$data\paneldeck.db" simple | Select-Object -Last 1); if ($LASTEXITCODE -ne 0) { throw 'seed-access.py fehlgeschlagen' } }
    Set-Level 'Control' -Tray
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    Start-Sleep 4
    $wa = Tool 'whoami'
    $acc = $wa.data.access
    $accIds = @($acc.projects | ForEach-Object { $_.id })
    Check 'whoami (#386): Feld access nennt nur erreichbare Projekte (Standard, Freigegeben), nicht das gesperrte' (-not $wa.err -and $accIds -contains 1 -and $accIds -contains 3 -and $accIds -notcontains 2) ($acc | ConvertTo-Json -Compress -Depth 5)
    Check 'whoami (#386): Stufe je Projekt (Freigegeben = read) und general = control' ((@($acc.projects | Where-Object { $_.id -eq 3 })[0].level -eq 'read') -and $acc.general -eq 'control' -and -not (@($acc.projects | Where-Object { $_.home }).Count)) ($acc | ConvertTo-Json -Compress -Depth 5)
    $lsIds = @((Tool 'list_sessions').data.sessions | ForEach-Object { $_.id })
    Check 'list_sessions (#386): Sitzung des gesperrten Projekts fehlt, Fuer-alle-Projekte sind da' ($lsIds -contains 970 -and $lsIds -contains 972 -and $lsIds -notcontains 971) ($lsIds -join ',')
    $lk = Tool 'read_terminal' @{ session = 971; lines = 5 }
    Check 'read_terminal auf Sitzung des gesperrten Projekts -> project_locked (Projekt nicht genannt)' ((Code $lk) -eq 'project_locked' -and $lk.text -notmatch 'Gesperrt') $lk.text
    Check 'read_terminal im Fuer-alle-Projekt mit Stufe Nur lesen geht' (-not (Tool 'read_terminal' @{ session = 972; lines = 5 }).err)
    Check 'rename_session im Projekt mit Stufe Nur lesen -> forbidden' ((Code (Tool 'rename_session' @{ session = 972; name = 'x' })) -eq 'forbidden')
    Check 'create_session mit project = gesperrtes Projekt -> project_locked' ((Code (Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; project = 'Gesperrt' })) -eq 'project_locked')
    Check 'create_session mit project = Nur-lesen-Projekt -> forbidden' ((Code (Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; project = 3 })) -eq 'forbidden')
    $cp = Tool 'create_session' @{ shell = 'powershell'; cwd = "$proj"; name = 'Smoke-Projekt-1'; project = 'Standard' }
    Check 'create_session mit project = Standard (Steuern) legt die Sitzung an' (-not $cp.err -and $cp.data.id -gt 0) $cp.text
    if (-not $cp.err) { [void](Tool 'close_session' @{ session = $cp.data.id }) }
    Check 'screenshot ohne session bei gesperrtem Bereich -> project_locked' ((Code (Tool 'screenshot' @{})) -eq 'project_locked')
    $tdl = Tool 'list_todos' @{ state = 'all'; limit = 200 }
    $tdTitles = @($tdl.data.todos | ForEach-Object { $_.title })
    Check 'list_todos (#386): oeffentliche Karte da, private Karte fehlt' (-not $tdl.err -and $tdTitles -contains 'Smoke-Oeffentlich-386' -and $tdTitles -notcontains 'Smoke-Privat-386') ($tdTitles -join ',')
    Check 'list_todos (#386): Karten haben origin' (@($tdl.data.todos | Where-Object { $_.title -eq 'Smoke-Oeffentlich-386' -and $_.origin -eq 'user' }).Count -eq 1) ($tdl.data.todos | ConvertTo-Json -Compress -Depth 4)
    if ($script:privId -match '^\d+$') {
      Check 'set_todo_done auf private Karte -> not_found' ((Code (Tool 'set_todo_done' @{ id = [int]$script:privId })) -eq 'not_found')
    } else {
      Check 'seed-access.py: Kennung der privaten Karte' $false "'$($script:privId)'"
    }
    $logA = if (Test-Path "$data\mcp-log.jsonl") { [IO.File]::ReadAllText("$data\mcp-log.jsonl") } else { '' }
    Check 'mcp-log.jsonl (#386): Feld project bei Aufrufen auf eine Sitzung' ($logA -match '"project":"(Freigegeben|Standard)"') ''

    # (d) Expertenmodus: Papierkorb nur mit dem Schalter "Agenten duerfen Tickets/Kommentare loeschen".
    $script:prestart = { $env:PYTHONUTF8 = '1'; & python -I $seedAFile "$data\paneldeck.db" expert | Out-Null; if ($LASTEXITCODE -ne 0) { throw 'seed-access.py fehlgeschlagen' } }
    Set-Level 'Control' -Tray
    $script:prestart = $null
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
    Start-Sleep 3
    $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
    Check 'Expertenmodus (#386): create_project, delete_ticket, update_comment, delete_comment in tools/list' (@('create_project', 'delete_ticket', 'update_comment', 'delete_comment' | Where-Object { $names -contains $_ }).Count -eq 4) ($names -join ',')
    $pan = @((Tool 'list_projects').data.projects | Where-Object { $_.key -eq 'PAN' })
    if (-not $pan.Count) {
      Skip 'Papierkorb (#386)' 'Projekt PAN fehlt (Ticket-Teil nicht gelaufen)'
    } else {
      Check 'list_projects (#386): agent_level und created_by_agent' ($pan[0].agent_level -eq 'control' -and $pan[0].created_by_agent -eq $false) ($pan[0] | ConvertTo-Json -Compress -Depth 4)
      $td = Tool 'create_ticket' @{ project = 'PAN'; type = 'Note'; title = 'Smoke-Papierkorb-386'; fields = @{} }
      $tc = Tool 'create_ticket' @{ project = 'PAN'; type = 'Note'; title = 'Smoke-Kommentar-386'; fields = @{} }
      $tdk = $td.data.ticket.key; $tck = $tc.data.ticket.key
      Check 'create_ticket (#386): Herkunft agent' (-not $td.err -and -not $tc.err -and $td.data.ticket.origin -eq 'agent') $td.text
      [void](Tool 'add_comment' @{ ticket = $tck; body = 'Smoke-Agenten-Kommentar' })
      $gc = Tool 'get_ticket' @{ ticket = $tck }
      $cm = @($gc.data.comments | Where-Object { $_.origin -eq 'agent' })
      Check 'get_ticket (#386): Kommentar mit origin agent' ($cm.Count -eq 1) $gc.text
      if ($cm.Count) {
        $uc = Tool 'update_comment' @{ comment = $cm[0].id; body = 'Smoke-Agenten-Kommentar (korrigiert)' }
        Check 'update_comment: Agenten-Kommentar geaendert (ohne Schalter)' (-not $uc.err -and $uc.data.changed -eq $true) $uc.text
        Check 'delete_comment ohne Schalter -> forbidden' ((Code (Tool 'delete_comment' @{ comment = $cm[0].id })) -eq 'forbidden')
      }
      Check 'delete_ticket ohne Schalter -> forbidden' ((Code (Tool 'delete_ticket' @{ ticket = $tdk })) -eq 'forbidden')
      Check 'create_project ohne Schalter -> forbidden' ((Code (Tool 'create_project' @{ key = 'SMK'; name = 'Smoke' })) -eq 'forbidden')
      Check 'delete_ticket ohne Schalter: Ticket bleibt' (-not (Tool 'get_ticket' @{ ticket = $tdk }).err)
      Set-SmokeSetting 'agent_delete' $true
      Set-SmokeSetting 'agent_create_projects' $true
      Set-Level 'Control' -Tray
      [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
      Start-Sleep 3
      $dt = Tool 'delete_ticket' @{ ticket = $tdk }
      Check 'delete_ticket mit Schalter: in den Papierkorb' (-not $dt.err -and $dt.data.trashed -eq $true) $dt.text
      Check 'Ticket im Papierkorb: get_ticket -> not_found' ((Code (Tool 'get_ticket' @{ ticket = $tdk })) -eq 'not_found')
      Check 'Ticket im Papierkorb: search_tickets findet es nicht' ((Tool 'search_tickets' @{ project = 'PAN'; text = 'Smoke-Papierkorb-386' }).data.total -eq 0)
      if ($cm.Count) {
        $dc = Tool 'delete_comment' @{ comment = $cm[0].id }
        Check 'delete_comment mit Schalter: Agenten-Kommentar in den Papierkorb' (-not $dc.err -and $dc.data.trashed -eq $true -and (Tool 'get_ticket' @{ ticket = $tck }).data.comments_total -eq 0) $dc.text
      }
      Check 'create_project von aussen (ohne Heimatprojekt) auch mit Schalter -> forbidden' ((Code (Tool 'create_project' @{ key = 'SMK'; name = 'Smoke' })) -eq 'forbidden')
    }
    # Zurueck auf die Standards (Schalter aus); state.json mit dem gesperrten Projekt entfernt der naechste Abschnitt (-Empty).
    Stop-Hub
    Set-SmokeSetting 'agent_delete' $false
    Set-SmokeSetting 'agent_create_projects' $false
  }

  Write-Host "== Shell-Integration: Hilfsdateien beim Beenden geloescht (#57)" -ForegroundColor Cyan
  # Eigener Hub ohne Sitzungen (keine Rueckfrage beim Schliessen); Fenster normal schliessen statt Prozess beenden.
  Set-Level 'Control' -Empty
  if ($script:hub -and -not $script:hub.HasExited) {
    $si = "$data\shell-integration"
    New-Item -ItemType Directory -Force "$si\zsh" | Out-Null
    [IO.File]::WriteAllText("$si\zsh\.zshenv", '# smoke')
    [void]$script:hub.CloseMainWindow()
    if ($script:hub.WaitForExit(15000)) {
      Check 'Beenden: Ordner shell-integration im Datenordner entfernt' (-not (Test-Path -LiteralPath $si)) $si
    } else {
      Skip 'Beenden: Hilfsdateien entfernt' 'Hub hat sich nicht ohne Rueckfrage beendet (wird abgebrochen)'
    }
  } else {
    Skip 'Beenden: Hilfsdateien entfernt' 'kein laufender Hub'
  }

  # ---------------------------------------------------------------- Tutorial (#143, nur mit dem Test-Build)
  # Die Release-.exe darf die Test-Schnittstelle nie enthalten (Feature tutorial-test, siehe tools/release.sh).
  $relBytes = [IO.File]::ReadAllBytes($Exe)
  $hookName = [Text.Encoding]::ASCII.GetString($relBytes) -match 'PANELDECK_TUTORIAL_TEST'
  Check 'Tutorial: gepruefte .exe ohne Test-Schnittstelle (kein PANELDECK_TUTORIAL_TEST)' (-not $hookName)
  if (-not $TutorialExe) {
    Skip 'Tutorial (#143): Touren, Ziele, Erkennung, Aufraeumen' 'kein -TutorialExe (Test-Build: cargo build --release --features tutorial-test)'
  } else {
    Write-Host "== Tutorial (#143): Test-Build $TutorialExe" -ForegroundColor Cyan
    Stop-Hub
    $TutorialExe = (Resolve-Path $TutorialExe).Path
    $u8 = New-Object Text.UTF8Encoding $false
    $mainDir = $dir; $mainData = $data
    $dir = New-Item -ItemType Directory -Force "$work\tut"
    Copy-Item $TutorialExe "$dir\paneldeck.exe"
    if ($hasConPty) { Copy-Item "$exeDir\conpty.dll", "$exeDir\OpenConsole.exe" $dir }
    $data = "$dir\paneldeck-data"
    New-Item -ItemType Directory -Force $data | Out-Null
    $hook = "$dir\hook"
    New-Item -ItemType Directory -Force $hook | Out-Null
    # Steuern fuer die MCP-Pruefungen; Profil 1 = Schein-Umgebung fuer jedes Terminal (das Projekt "Tutorial" erbt das
    # Standardprofil des aktiven Projekts).
    $ts = [pscustomobject]@{ mcp_level = 'Control'; scrollback_lines = 1000; profiles = @([pscustomobject]@{ id = 1; name = 'Smoke-Isolation'; env = $ptyEnv }) }
    if ($ConPty -eq 'system') { $ts | Add-Member -Force bundled_conpty $false }
    [IO.File]::WriteAllText("$data\settings.json", ($ts | ConvertTo-Json -Depth 10), $u8)
    [IO.File]::WriteAllText("$data\state.json", '{"projects":[{"id":1,"name":"Standard","profile":1}],"active_project":1,"next_id":1}', $u8)
    function Tut-Cmd([string]$line) {
      $f = "$hook\tutorial-cmd.txt"; $t0 = Get-Date
      while ((Test-Path -LiteralPath $f) -and ((Get-Date) - $t0).TotalSeconds -lt 5) { Start-Sleep -Milliseconds 100 }
      [IO.File]::WriteAllText("$f.tmp", $line + "`n", (New-Object Text.UTF8Encoding $false))
      # Die Instanz loescht die vorige Befehlsdatei; solange Windows sie noch als "Loeschen ausstehend" fuehrt,
      # schlaegt das Umbenennen fehl – dann kurz warten und erneut versuchen, statt den Befehl zu verlieren.
      for ($try = 0; $try -lt 50; $try++) {
        try { Move-Item -Force -LiteralPath "$f.tmp" -Destination $f -ErrorAction Stop; return }
        catch { Start-Sleep -Milliseconds 100 }
      }
      Write-Host "  WARN  Tutorial-Befehl '$line' liess sich nicht schreiben"
    }
    function Tut-Status {
      $f = "$hook\tutorial-status.json"
      if (Test-Path -LiteralPath $f) { try { [IO.File]::ReadAllText($f) | ConvertFrom-Json } catch { $null } } else { $null }
    }
    function Tut-Wait([scriptblock]$cond, [int]$ms = 12000) {
      $t0 = Get-Date
      do {
        $s = Tut-Status
        if ($s -and (& $cond $s)) { return $s }
        Start-Sleep -Milliseconds 150
      } while (((Get-Date) - $t0).TotalMilliseconds -lt $ms)
      Tut-Status
    }
    function Tut-Sessions { @((Tool 'list_sessions').data.sessions | Where-Object { $_.project -eq 'Tutorial' }) }
    $env:PANELDECK_TUTORIAL_TEST = $hook
    $style = if ($Visible) { 'Normal' } else { 'Minimized' }
    $script:hub = Start-Process "$dir\paneldeck.exe" -PassThru -WindowStyle $style
    Remove-Item Env:PANELDECK_TUTORIAL_TEST
    $t0 = Get-Date
    while (-not (Test-Path "$data\ipc.json") -and ((Get-Date) - $t0).TotalSeconds -lt 20) { Start-Sleep -Milliseconds 200 }
    Start-Sleep 2
    Start-Bridge
    [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke-tutorial'; version = '1' } })

    $s = Tut-Wait { param($x) $x.card }
    Check 'Tutorial: Karte "Kurze Tour?" beim ersten Start' ($s -and $s.card) ($s | ConvertTo-Json -Depth 3 -Compress)
    Tut-Cmd 'card later'
    $s = Tut-Wait { param($x) -not $x.card }
    Check 'Tutorial: "Spaeter" blendet die Karte aus' ($s -and -not $s.card)
    $saved = if (Test-Path "$data\tutorial.json") { [IO.File]::ReadAllText("$data\tutorial.json") | ConvertFrom-Json } else { $null }
    Check 'Tutorial: tutorial.json im Datenordner (card = later)' ($saved -and $saved.card -eq 'later')
    $cat = @($s.catalogue)
    Check 'Tutorial: Katalog mit kurzer Tour und Kapiteln' ($cat.Count -ge 7 -and $cat[0].id -eq 'basics') "$($cat.Count) Touren"
    $expert0 = [bool]$s.expert

    foreach ($tour in $cat) {
      $tid = $tour.id; $steps = @($tour.steps)
      $sessions0 = [int](Tut-Status).sessions_total
      Tut-Cmd "start $tid"
      $s = Tut-Wait { param($x) $x.running -and $x.run.tour -eq $tid -and $x.run.index -eq 1 -and $x.run.ready }
      Check "Tutorial ${tid}: startet bei Schritt 1/$($steps.Count)" ($s -and $s.run.total -eq $steps.Count -and $s.project.exists -and $s.project.active) ($s.run | ConvertTo-Json -Compress)
      $missingSpots = @()
      for ($i = 1; $i -le $steps.Count; $i++) {
        $s = Tut-Wait { param($x) $x.running -and $x.run.index -eq $i -and $x.run.ready }
        if (-not ($s -and $s.running -and $s.run.index -eq $i)) { Check "Tutorial ${tid}: Schritt $i erreicht" $false ($s | ConvertTo-Json -Depth 3 -Compress); break }
        $r = $s.run
        if ($r.spot) {
          if ($Visible) { if (-not $r.spot_found) { $missingSpots += "$($r.step) ($($r.spot))" } }
        }
        $auto = $null
        switch ($r.step) {
          'basics.new_terminal' {
            # Seit 3.2.0 (#386) ist das Projekt "Tutorial" fuer Agenten gesperrt (neue Projekte beginnen "Aus"): Ein externer
            # Agent darf dort keine Sitzung anlegen. Das pruefen, dann die Sitzung wie der Nutzer anlegen ("Neues Terminal").
            Check 'Tutorial basics: Projekt "Tutorial" fuer Agenten gesperrt (access off)' ($s.project.access -eq 'off') "$($s.project.access)"
            Check 'Tutorial basics: create_session im Projekt "Tutorial" -> project_locked' ((Code (Tool 'create_session' @{ name = 'Smoke-Tutorial' })) -eq 'project_locked')
            $auto = { Tut-Cmd 'new_terminal' }
          }
          'basics.todo_add' { $auto = { [void](Tool 'add_todo' @{ title = 'Smoke-Tutorial-Todo' }) } }
          'todo.list' { $auto = { [void](Tool 'add_todo' @{ title = 'Smoke-Tutorial-Todo-2' }) } }
        }
        if ($auto) {
          & $auto
          $n = Tut-Wait { param($x) -not $x.running -or $x.run.index -gt $i } 15000
          Check "Tutorial ${tid}: $($r.step) geht nach der Aktion von selbst weiter" ($n -and (-not $n.running -or $n.run.index -gt $i)) ($n.run | ConvertTo-Json -Compress)
        } else {
          Tut-Cmd 'next'
          $n = Tut-Wait { param($x) -not $x.running -or $x.run.index -gt $i }
          if (-not ($n -and (-not $n.running -or $n.run.index -gt $i))) {
            $pending = Test-Path -LiteralPath "$hook\tutorial-cmd.txt"
            Write-Host "  WARN  Tutorial ${tid}: 'next' bei $($r.step) ohne Wirkung (Befehlsdatei noch da: $pending) - zweiter Versuch"
            # Der Test-Hook kann einen Befehl verbrauchen, waehrend die Tour den Schritt gerade neu aufbaut; einmal wiederholen.
            Tut-Cmd 'next'
            [void](Tut-Wait { param($x) -not $x.running -or $x.run.index -gt $i })
          }
        }
      }
      if ($Visible) {
        Check "Tutorial ${tid}: jedes Ziel sichtbar" ($missingSpots.Count -eq 0) ($missingSpots -join ', ')
      } else {
        Skip "Tutorial ${tid}: jedes Ziel sichtbar" 'Fenster minimiert (mit -Visible pruefen)'
      }
      $s = Tut-Wait { param($x) -not $x.running -and $x.ask -eq 'finished' }
      Check "Tutorial ${tid}: am Ende die Rueckfrage zum Tutorial-Projekt" ($s -and $s.ask -eq 'finished') ($s | ConvertTo-Json -Depth 2 -Compress)
      Check "Tutorial ${tid}: Fortschritt beendet" ($s -and $s.progress.$tid.finished)
      Check "Tutorial ${tid}: Expertenmodus wie vorher" ($s -and [bool]$s.expert -eq $expert0)
      if ($tid -eq 'basics') {
        # @(…): eine einzelne Sitzung kaeme sonst als PSCustomObject zurueck, und dessen .Count ist in PowerShell 5.1 $null.
        $mine = @(Tut-Sessions)
        Check 'Tutorial basics: Sitzungen im Projekt "Tutorial" (Status der Instanz)' ($s.project.sessions -ge 1) "$($s.project.sessions)"
        Check 'Tutorial basics: list_sessions zeigt externen Agenten keine Sitzung im gesperrten Projekt "Tutorial"' ($mine.Count -eq 0) "$($mine.Count)"
        Check 'Tutorial basics: in der Tour angelegte To-dos gemerkt' (@($s.todos).Count -ge 1) "$(@($s.todos).Count)"
      }
      Tut-Cmd 'end delete'
      $s = Tut-Wait { param($x) -not $x.ask -and -not $x.project.exists }
      Check "Tutorial ${tid}: Loeschen entfernt das Projekt" ($s -and -not $s.ask -and -not $s.project.exists -and @($s.todos).Count -eq 0 -and $null -eq $s.plan_project) ($s | ConvertTo-Json -Depth 2 -Compress)
      # Das gesperrte Projekt sieht list_sessions nicht; deshalb zaehlt der Status der Instanz alle Sitzungen.
      $s = Tut-Wait { param($x) $x.sessions_total -eq $sessions0 }
      Check "Tutorial ${tid}: keine Sitzung mehr im Projekt Tutorial" ($s -and $s.sessions_total -eq $sessions0 -and @(Tut-Sessions).Count -eq 0) "vorher $sessions0, jetzt $($s.sessions_total)"
    }
    $todos = Tool 'list_todos' @{ state = 'all'; limit = 200 }
    Check 'Tutorial: To-dos der Tour geloescht (list_todos)' (-not $todos.err -and -not ("$($todos.text)" -match 'Smoke-Tutorial-Todo')) "$($todos.text)"

    # Beenden, behalten, fortsetzen, zurueck
    Tut-Cmd 'start basics'
    [void](Tut-Wait { param($x) $x.running -and $x.run.index -eq 1 -and $x.run.ready })
    Tut-Cmd 'next'; [void](Tut-Wait { param($x) $x.run.index -eq 2 })
    Tut-Cmd 'back'
    $s = Tut-Wait { param($x) $x.run.index -eq 1 }
    Check 'Tutorial: Zurueck' ($s -and $s.run.index -eq 1)
    Tut-Cmd 'next'; [void](Tut-Wait { param($x) $x.run.index -eq 2 })
    Tut-Cmd 'skip'
    $s = Tut-Wait { param($x) $x.run.index -eq 3 }
    Check 'Tutorial: Ueberspringen merkt den Schritt' ($s -and $s.run.index -eq 3 -and @($s.progress.basics.skipped) -contains 'basics.sidebar') ($s.progress | ConvertTo-Json -Compress)
    Tut-Cmd 'quit'
    $s = Tut-Wait { param($x) -not $x.running -and $x.ask -eq 'paused' }
    Check 'Tutorial: Beenden fragt nach dem Projekt' ($s -and $s.ask -eq 'paused')
    Tut-Cmd 'end keep'
    $s = Tut-Wait { param($x) -not $x.ask }
    Check 'Tutorial: Behalten laesst das Projekt stehen' ($s -and $s.project.exists)
    Tut-Cmd 'continue'
    $s = Tut-Wait { param($x) $x.running -and $x.run.ready }
    Check 'Tutorial: Fortsetzen beim gemerkten Schritt' ($s -and $s.run.tour -eq 'basics' -and $s.run.step -eq 'basics.new_terminal') ($s.run | ConvertTo-Json -Compress)
    Tut-Cmd 'quit'; [void](Tut-Wait { param($x) $x.ask })
    Tut-Cmd 'end delete'; [void](Tut-Wait { param($x) -not $x.ask -and -not $x.project.exists })

    # Was ist neu
    Tut-Cmd 'whatsnew_from 2.5.0'
    $s = Tut-Wait { param($x) $x.hint }
    Check 'Tutorial: Hinweis "Neu in ..." nach einem Update' ($s -and $s.hint) "$($s.hint)"
    Tut-Cmd 'whatsnew'
    $s = Tut-Wait { param($x) $x.running -and $x.run.tour -eq 'whatsnew' }
    $since = @{}; foreach ($t in $cat) { foreach ($st in $t.steps) { $since[$st.id] = $st.since } }
    $old = @($s.run.steps | Where-Object { [version]$since[$_] -le [version]'2.5.0' })
    Check 'Tutorial: "Was ist neu" nur mit Schritten nach 2.5.0' ($s -and $s.run.total -ge 1 -and $old.Count -eq 0) "$($s.run.steps -join ', ')"
    Tut-Cmd 'quit'; [void](Tut-Wait { param($x) $x.ask })
    Tut-Cmd 'end delete'; [void](Tut-Wait { param($x) -not $x.ask })
    Tut-Cmd 'whatsnew_from 2.5.0'; [void](Tut-Wait { param($x) $x.hint })
    Tut-Cmd 'dismiss'
    $s = Tut-Wait { param($x) -not $x.hint }
    Check 'Tutorial: Hinweis laesst sich ausblenden' ($s -and -not $s.hint)
    Stop-Hub
    $dir = $mainDir; $data = $mainData
  }

  # Wissensdatenbank (#458): kleine Datenbank nur mit Volltext aus einer Markdown-Datei (interner Schalter
  # --knowledge-import-test, bei beendetem Hub), dazu eine private. Erst ausgeschaltet, dann eingeschaltet, nur lesen.
  Write-Host "== Wissensdatenbank (#458)" -ForegroundColor Cyan
  Stop-Hub
  $kbFix = Join-Path $work 'kb-fixture'
  New-Item -ItemType Directory -Force $kbFix | Out-Null
  $kbMd = Join-Path $kbFix 'garten.md'
  [IO.File]::WriteAllText($kbMd, "# Gemuese`n`nDas Mangoldbeet braucht im Sommer viel Wasser und halbschattigen Boden.`n`n## Kraeuter`n`nBasilikum mag Waerme und keine kalten Naechte.`n", (New-Object Text.UTF8Encoding $false))
  $kbSecret = Join-Path $kbFix 'geheim.txt'
  [IO.File]::WriteAllText($kbSecret, "Das Zauberwort Quarzlampe steht nur in der privaten Datenbank.`n", (New-Object Text.UTF8Encoding $false))
  $p1 = Start-Process "$dir\paneldeck.exe" -ArgumentList '--knowledge-import-test', '"Smoke Garten"', "`"$kbMd`"" -PassThru -Wait -WindowStyle Hidden
  $p2 = Start-Process "$dir\paneldeck.exe" -ArgumentList '--knowledge-import-test', '"Smoke Privat"', "`"$kbSecret`"" -PassThru -Wait -WindowStyle Hidden
  $kbReg = "$data\knowledge\bases.json"
  Check 'Wissensdatenbank: Import fuer den Test (Exit 0, bases.json)' ($p1.ExitCode -eq 0 -and $p2.ExitCode -eq 0 -and (Test-Path $kbReg)) "exit=$($p1.ExitCode)/$($p2.ExitCode)"
  if (Test-Path $kbReg) {
    $reg = [IO.File]::ReadAllText($kbReg).TrimStart([char]0xFEFF) | ConvertFrom-Json
    foreach ($b in $reg.bases) { if ($b.name -eq 'Smoke Privat') { $b.private = $true } }
    [IO.File]::WriteAllText($kbReg, ($reg | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
    $kbId = @($reg.bases | Where-Object name -eq 'Smoke Garten')[0].id
    $kbPrivId = @($reg.bases | Where-Object name -eq 'Smoke Privat')[0].id
  }
  # Ausgeschaltet (Standard): knowledge_off
  Set-Level 'Read' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  $names = @((Rpc 'tools/list').result.tools | ForEach-Object name)
  Check 'Wissensdatenbank: drei Werkzeuge auf Stufe Lesen' ($names -contains 'list_knowledge_bases' -and $names -contains 'search_knowledge' -and $names -contains 'read_knowledge')
  Check 'Wissensdatenbank: ausgeschaltet -> knowledge_off' ((Code (Tool 'search_knowledge' @{ query = 'Mangoldbeet' })) -eq 'knowledge_off')
  # Einschalten (Hinweis zum Urheberrecht als gesehen)
  $f = "$data\settings.json"
  $j = [IO.File]::ReadAllText($f).TrimStart([char]0xFEFF) | ConvertFrom-Json
  $j | Add-Member -Force knowledge ([pscustomobject]@{ enabled = $true; notice_seen = $true })
  [IO.File]::WriteAllText($f, ($j | ConvertTo-Json -Depth 10), (New-Object Text.UTF8Encoding $false))
  Set-Level 'Read' -Empty
  [void](Rpc 'initialize' @{ protocolVersion = '2025-06-18'; capabilities = @{}; clientInfo = @{ name = 'smoke'; version = '1' } })
  Start-Sleep 2
  $kl = Tool 'list_knowledge_bases'
  $kbNames = @($kl.data.bases | ForEach-Object name)
  Check 'Wissensdatenbank: list_knowledge_bases zeigt die Datenbank, nicht die private' (-not $kl.err -and $kbNames -contains 'Smoke Garten' -and $kbNames -notcontains 'Smoke Privat') "$($kbNames -join ', ') $($kl.text)"
  $g = @($kl.data.bases | Where-Object name -eq 'Smoke Garten')[0]
  Check 'Wissensdatenbank: Dokument und Abschnitte gezaehlt, keine Vektoren, Hinweis "untrusted"' ($g -and @($g.documents).Count -eq 1 -and $g.chunks -ge 1 -and $g.vectors -eq $false -and [string]$kl.data.note -ne '') ($g | ConvertTo-Json -Depth 5 -Compress)
  $ks = Tool 'search_knowledge' @{ query = 'Mangoldbeet Wasser'; mode = 'fulltext' }
  $hit = @($ks.data.results)[0]
  Check 'Wissensdatenbank: Volltextsuche findet den Abschnitt mit Kapitel und Zitat' (-not $ks.err -and $hit -and $hit.text -match 'Mangoldbeet' -and $hit.chapter -match 'Gemuese' -and [string]$hit.citation -match 'garten|Gemuese') $ks.text
  $kh = Tool 'search_knowledge' @{ query = 'Mangoldbeet' }
  Check 'Wissensdatenbank: hybrid ohne Einbettungsmodell faellt auf Volltext zurueck' (-not $kh.err -and $kh.data.mode_used -eq 'fulltext' -and @($kh.data.results).Count -ge 1) $kh.text
  Check 'Wissensdatenbank: vector ohne Einbettungsmodell -> vector_unavailable' ((Code (Tool 'search_knowledge' @{ query = 'Mangoldbeet'; mode = 'vector' })) -eq 'vector_unavailable')
  $kp = Tool 'search_knowledge' @{ query = 'Quarzlampe'; mode = 'fulltext' }
  Check 'Wissensdatenbank: private Datenbank nicht durchsuchbar' (-not $kp.err -and @($kp.data.results).Count -eq 0) $kp.text
  Check 'Wissensdatenbank: private Datenbank per Kennung -> not_found' ((Code (Tool 'search_knowledge' @{ query = 'Quarzlampe'; base = "$kbPrivId" })) -eq 'not_found')
  if ($hit) {
    $kr = Tool 'read_knowledge' @{ base = "$kbId"; chunk = [int64]$hit.chunk; neighbours = 1 }
    Check 'Wissensdatenbank: read_knowledge liefert Abschnitt, Nachbarn und Zitat' (-not $kr.err -and $kr.data.chunk.text -match 'Mangoldbeet' -and $null -ne $kr.data.after -and [string]$kr.data.citation -ne '') $kr.text
  } else { Skip 'Wissensdatenbank: read_knowledge' 'kein Treffer' }
  Check 'Wissensdatenbank: Pflichtfeld fehlt -> bad_args' ((Code (Tool 'search_knowledge' @{})) -eq 'bad_args')
  Stop-Hub
} catch {
  # Abbruch (z. B. Sicherheitspruefung): als Fehler zaehlen, aufraeumen und die Schutzpruefung trotzdem ausfuehren.
  $script:fail++; Write-Host "  ABBRUCH  $($_.Exception.Message)" -ForegroundColor Red
} finally {
  if ($script:fakeListener) { try { $script:fakeListener.Stop() } catch {} }
  if ($script:fakePs) {
    try { if ($script:fakeAsync.AsyncWaitHandle.WaitOne(8000)) { [void]$script:fakePs.EndInvoke($script:fakeAsync) } else { [void]$script:fakePs.BeginStop($null, $null) } } catch {}
    try { $script:fakePs.Dispose() } catch {}
  }
  Stop-Hub
  foreach ($h in $script:extra) { if ($h -and -not $h.HasExited) { $h.Kill() } }
  if (Test-Path -LiteralPath $calls) { Write-Host "Ersatz-claude, Aufrufe (fakebin\calls.txt):" -ForegroundColor DarkGray; Get-Content -LiteralPath $calls | ForEach-Object { Write-Host "  $_" -ForegroundColor DarkGray } }
  else { Write-Host "Ersatz-claude wurde nicht aufgerufen (fakebin\calls.txt fehlt)." -ForegroundColor DarkGray }
  Exit-IsolatedTestEnv $script:iso
  if (-not $KeepFiles) { Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue }
}
# Schutzpruefung: das echte ~/.claude des aufrufenden Nutzers muss unberuehrt sein.
Write-Host "== Schutzpruefung: echtes ~/.claude ($realHome)" -ForegroundColor Cyan
$guard = Test-RealClaudeUntouched $realSnap $tag -Strict:$StrictClaudeConfig
foreach ($m in $guard.Warnings) { Write-Host "  WARNUNG  $m" -ForegroundColor Yellow }
Check 'Echtes ~/.claude unberuehrt (kein projects-Ordner des Tests, .claude.json/settings.json ohne Testordner)' ($guard.Violations.Count -eq 0) ($guard.Violations -join '; ')
if ($guard.Violations.Count) {
  Write-Host ""
  Write-Host "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!" -ForegroundColor Red
  Write-Host "!!! SICHERHEIT: Der Smoke-Test hat das ECHTE Claude-Profil beruehrt:" -ForegroundColor Red
  foreach ($m in $guard.Violations) { Write-Host "!!!   $m" -ForegroundColor Red }
  Write-Host "!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!!" -ForegroundColor Red
}
Write-Host ""
Write-Host ("Ergebnis: {0} bestanden, {1} fehlgeschlagen, {2} uebersprungen" -f $script:pass, $script:fail, $script:skip) -ForegroundColor $(if ($script:fail -eq 0) { 'Green' } else { 'Red' })
exit $(if ($script:fail -eq 0) { 0 } else { 1 })
