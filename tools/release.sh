#!/bin/bash
# Verwendung: tools/release.sh <version> [--publish] [--skip-smoke] [--no-git] [--ignore-defender] [--no-langpack] [--no-llamacpp] [--no-cuda]
#
# Release-Lauf für den Branch release/x.y (siehe CLAUDE.md, „Branching- und Release-Strategie“). Dieses Skript committet NICHT:
# Versionsnummer, Changelog-Datum und Titel kommen vorher über einen Pull Request in release/x.y (tools/release-prep.sh).
#   (ohne Optionen)  prüft, testet, baut, packt nach dist/ und setzt lokal das Tag v<version> auf den Stand von release/x.y
#   --publish        zusätzlich: nur das Tag pushen und das GitHub-Release anlegen (braucht `gh`, angemeldet); wartet dafür auf
#                    die Linux- und macOS-Pakete aus GitHub Actions (release-build.yml, Jobs `linux`/`macos`) und hängt sie mit
#                    an (#149, #150)
#   --no-git         nur bauen und packen (Probelauf auf jedem Branch; kein Tag, kein Push)
#   --skip-tests     Unit-Tests (cargo test) überspringen – nur für Notfall-Hotfixes
#   --skip-smoke     Smoke-Test und Update-Test (tools/smoke-mcp.ps1, tools/update-test.ps1; nur Windows) überspringen
#   --no-langpack    Sprachpaket (#368) weglassen (= SKIP_LANGPACK=1): kein ZIP mit Sprachpaket, keine Installer-Komponente; Probelauf ohne Cache/Netz
#   --no-llamacpp    llama.cpp (#404) weglassen (= SKIP_LLAMACPP=1); beide Optionen zusammen bauen nur Setup.exe und das kleine ZIP
#   --no-cuda        CUDA-Paket (#482, paneldeck-<v>-cuda-pack.zip) weglassen (= SKIP_CUDA=1); Probelauf ohne die großen CUDA-Archive
#                    Alle drei nie zusammen mit --publish (ein Release braucht alle vier Windows-Dateien aus genau diesem Lauf).
#                    In GitHub Actions (GITHUB_ACTIONS=true) werden beide Pakete automatisch ausgelassen: der Cache liegt nur auf dem
#                    Build-Rechner und CI lädt nichts (kostenlos, kein Netz). Das Release baut der Nutzer lokal mit --publish.
#   --ignore-defender  trotz Defender-Treffer weitermachen (nur nach Rücksprache mit dem Nutzer; Fehlalarm vorher bei Microsoft melden)
# Defender-Prüfung (Windows, Vorgabe des Nutzers): paneldeck.exe, paneldeck-ls.exe, beide Installer, beide ZIPs, die Archive des
#   Sprachpakets und das fertige Sprachpaket werden VOR dem Tag mit tools/defender-scan.ps1 geprüft; bei einem Treffer bricht das
#   Skript ab und gibt die Werte für das Microsoft-Formular aus. „Prüfung nicht möglich“ (Exit 3) bricht mit --publish ebenfalls ab.
#   Jeder andere Exit-Code (4 = Fehler im Prüfskript, Traceback, fehlende Datei …) bricht immer ab, auch mit --ignore-defender (G15).
# Größen (vor dem Tag): Setup.exe und ZIP über 64 MiB = deutliche Warnung (Clients bis 3.4.0 laden dann nicht automatisch, bewusst
#   hingenommen); eine Datei über GitHubs Grenze von 2 GiB je Asset = Abbruch.
# Prüfungen (außer mit --no-git): Branch ist release/<x.y> passend zur Version · Arbeitsbaum sauber · Stand == origin/release/<x.y> ·
#   Cargo.toml-Version · Changelog-Abschnitt mit heutigem Datum (= Tag-Datum) in Changelog.md und Changelog.de.md · englischer Text docs/release-notes/<v>.en.md · Titel.
# Das GitHub-Release ist ein normales Release (Pre-release nur, wenn die Version ein „-“ enthält; Release Candidates nutzen wir nicht).
# Windows: nativer MSVC-Build (target/release bzw. $CARGO_TARGET_DIR/release), Installer mit NSIS (makensis). Linux: Cross-Build nach windows-gnu.
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh

V="${1:?Version fehlt}"; shift
PUBLISH=0; NOGIT=0; SKIP_SMOKE=0; SKIP_TESTS=0; IGNORE_DEFENDER=0; SKIP_LANGPACK="${SKIP_LANGPACK:-0}"; SKIP_LLAMACPP="${SKIP_LLAMACPP:-0}"; SKIP_CUDA="${SKIP_CUDA:-0}"
for a in "$@"; do
  case "$a" in
    --publish) PUBLISH=1 ;;
    --ignore-defender) IGNORE_DEFENDER=1 ;;
    --no-git) NOGIT=1 ;;
    --skip-smoke) SKIP_SMOKE=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --no-langpack) SKIP_LANGPACK=1 ;;
    --no-llamacpp) SKIP_LLAMACPP=1 ;;
    --no-cuda) SKIP_CUDA=1 ;;
    *) echo "Unbekannte Option: $a"; exit 1 ;;
  esac
done
if [ "${GITHUB_ACTIONS:-}" = true ]; then
  # CI hat keinen lokalen Cache der optionalen großen Pakete und lädt nichts: sauber auslassen (kein Fehler).
  echo "Hinweis: GitHub Actions – Sprachpaket (#368) und llama.cpp (#404) werden ausgelassen (Cache nur auf dem Build-Rechner); es entstehen nur Setup.exe und das kleine ZIP."
  SKIP_LANGPACK=1; SKIP_LLAMACPP=1; SKIP_CUDA=1
fi
export SKIP_LANGPACK SKIP_LLAMACPP SKIP_CUDA
# W6: Ein Release braucht die vier Windows-Dateien aus genau diesem Lauf – nie Reste eines früheren Probelaufs.
if [ "$PUBLISH" = 1 ] && { [ "$SKIP_LANGPACK" = 1 ] || [ "$SKIP_LLAMACPP" = 1 ] || [ "$SKIP_CUDA" = 1 ]; }; then
  echo "--publish geht nicht mit --no-langpack/--no-llamacpp/--no-cuda (bzw. SKIP_LANGPACK/SKIP_LLAMACPP/SKIP_CUDA/GitHub Actions): ein Release braucht alle Windows-Dateien aus diesem Lauf"; exit 1
fi
[ "$PUBLISH" = 1 ] && [ "$NOGIT" = 1 ] && { echo "--publish und --no-git passen nicht zusammen"; exit 1; }
[ "$PUBLISH" = 1 ] && [ -z "$GH" ] && { echo "gh (GitHub CLI) nicht gefunden: winget install GitHub.cli"; exit 1; }
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "Ungültige Version (erwartet x.y.z): $V"; exit 1; }

if [ "$NOGIT" = 0 ]; then
  BRANCH_WANT="release/${V%.*}"
  BRANCH="$(git symbolic-ref --short -q HEAD || true)"
  [ "$BRANCH" = "$BRANCH_WANT" ] || { echo "Releases entstehen nur auf $BRANCH_WANT (aktuell: ${BRANCH:-detached HEAD})"; exit 1; }
  [ -z "$(git status --porcelain)" ] || { echo "Arbeitsbaum nicht sauber – alles muss per Pull Request in $BRANCH_WANT gelandet sein"; git status --short; exit 1; }
  git fetch -q origin "$BRANCH_WANT" "+refs/tags/*:refs/tags/*" 2>/dev/null || git fetch -q origin "$BRANCH_WANT"
  [ "$(git rev-parse HEAD)" = "$(git rev-parse "origin/$BRANCH_WANT")" ] || { echo "Lokaler Stand ≠ origin/$BRANCH_WANT (git pull --ff-only bzw. ungemergte Änderungen)"; exit 1; }
  ! git rev-parse -q --verify "refs/tags/v$V" >/dev/null || { echo "Tag v$V existiert schon – veröffentlichte Versionen werden nie verändert (nächste PATCH-Version nehmen)"; exit 1; }
fi

grep -q "^version = \"$V\"" Cargo.toml || { echo "Cargo.toml hat nicht Version $V"; exit 1; }
# paneldeck-ls (Grundpaket) trägt dieselbe Version (H13; tools/release-prep.sh zieht sie mit)
grep -q "^version = \"$V\"" crates/paneldeck-ls/Cargo.toml || { echo "crates/paneldeck-ls/Cargo.toml hat nicht Version $V (tools/release-prep.sh setzt beide)"; exit 1; }
if [ "$NOGIT" = 0 ]; then
  "$PY" tools/changelog.py check "$V"   # Abschnitt [$V] existiert, nicht leer, nicht WIP, Datum == heute (= Tag-Datum)
else
  "$PY" tools/changelog.py check        # Probelauf: nur Format
fi
"$PY" tools/check_docs_images.py       # README/Doku: keine offenen Screenshot-Platzhalter, alle Bilder da, EN/DE gleich (tools/docs-shots.ps1)
"$PY" tools/gen_licenses.py --check   # Lizenztexte der Abhängigkeiten passen zu Cargo.lock (sonst: python tools/gen_licenses.py)
grep -q "^$V|" tools/titles.txt || { echo "tools/titles.txt hat keinen (englischen) Titel für $V"; exit 1; }
grep -q "^$V|Paneldeck $V – ." tools/titles.txt || { echo "Titel in tools/titles.txt muss „Paneldeck $V – <Untertitel>“ lauten: $(grep "^$V|" tools/titles.txt)"; exit 1; }
[ -f "docs/release-notes/$V.en.md" ] || { echo "docs/release-notes/$V.en.md fehlt (englischer Release-Text)"; exit 1; }
# Alles, was der Release-Text braucht (.en.md, .de.md, Changelog.de.md-Abschnitt, Windows-Download-Hinweis) – in Sekunden statt erst nach Stunden
PYTHONUTF8=1 "$PY" tools/release_notes.py "$V" --check || { echo "Release-Text unvollständig (siehe oben) – release-prep.sh mit --notes und --notes-de"; exit 1; }

# Früher Start der Linux-/macOS-Pakete (nur --publish): release-build.yml per workflow_dispatch auf genau diesem Commit von
# release/x.y, damit die CI-Builds (macOS ca. 19 min, ohne Cache) parallel zum lokalen Teil laufen. Das Tag wird weiterhin
# erst nach allen lokalen Prüfungen (Tests, Build, Defender) gepusht – nie vorher, ein gepushtes Tag wird nie verschoben.
# Herkunftsnachweis dieser Pakete: gleicher Workflow, Ref release/x.y und genau der Commit des Tags (--source-digest).
# Klappt der frühe Start nicht (oder hat das Tag einen anderen Commit), wird wie bisher auf den Build des Tags gewartet.
# Ein zweiter Lauf von release.sh (z. B. nach einem Abbruch) startet NICHT erneut: Gibt es für denselben Commit auf release/x.y
# schon einen laufenden oder erfolgreichen workflow_dispatch-Lauf, wird er wiederverwendet. Ein neuer Start würde über die
# Concurrency von release-build.yml (eine Warteschlange je Commit) einen wartenden Lauf abbrechen – ein so abgebrochener Lauf
# hat keine Jobs, und auf ihn wurde früher bis zu 1 h gewartet.
# build_runs <sha> <filter>: Läufe von release-build.yml für genau diesen Commit, neueste zuerst, als „<id> <ereignis>“.
# filter: active = laufend/wartend oder erfolgreich; nur Läufe auf release/x.y (workflow_dispatch) bzw. auf dem Tag v<V> (push).
build_runs() {
  local sha="$1"
  "$GH" run list --workflow release-build.yml --limit 30 --json databaseId,headSha,headBranch,event,status,conclusion \
    --jq ".[] | select(.headSha==\"$sha\") | select((.event==\"workflow_dispatch\" and .headBranch==\"$BRANCH_WANT\") or (.event==\"push\" and .headBranch==\"v$V\")) | select(.status!=\"completed\" or .conclusion==\"success\") | \"\\(.databaseId) \\(.event)\"" 2>/dev/null || true
}
EARLY_SHA=""; EARLY_RUN=""
if [ "$PUBLISH" = 1 ]; then
  EARLY_SHA="$(git rev-parse HEAD)"
  EARLY_SINCE="$(date -u -d '-2 min' +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u +%Y-%m-%dT%H:%M:%SZ)"
  EARLY_RUN="$(build_runs "$EARLY_SHA" | awk '$2=="workflow_dispatch"{print $1; exit}')"
  if [ -n "$EARLY_RUN" ]; then
    echo "Linux-/macOS-Pakete: vorhandenen Lauf $EARLY_RUN für Commit $EARLY_SHA wiederverwenden (kein neuer Start)"
  elif "$GH" workflow run release-build.yml --ref "$BRANCH_WANT" >/dev/null 2>&1; then
    for _ in $(seq 1 24); do
      EARLY_RUN="$("$GH" run list --workflow release-build.yml --event workflow_dispatch --limit 10 --json databaseId,headSha,createdAt \
        --jq ".[] | select(.headSha==\"$EARLY_SHA\" and .createdAt >= \"$EARLY_SINCE\") | .databaseId" | head -1)"
      [ -n "$EARLY_RUN" ] && break
      sleep 5
    done
  fi
  if [ -n "$EARLY_RUN" ]; then
    echo "Linux-/macOS-Pakete früh gestartet bzw. vorhanden (Lauf $EARLY_RUN, Commit $EARLY_SHA)"
  else
    echo "Hinweis: früher Start der Linux-/macOS-Pakete nicht möglich – sie werden nach dem Push des Tags gebaut"
  fi
fi

# W6: Dateien früherer Läufe dieser Version löschen – nichts aus einem alten Probelauf darf in SHA256SUMS.txt oder ins Release.
rm -rf "dist/paneldeck-$V.exe" "dist/paneldeck-ls-$V.exe" "dist/paneldeck-$V.sha256" "dist/Paneldeck-Setup-$V.exe" "dist/Paneldeck-Setup-$V-full.exe" \
  "dist/paneldeck-$V-windows-x64.zip" "dist/paneldeck-$V-windows-x64-full.zip" "dist/langpack-$V" "dist/llamacpp-$V" "dist/sums-$V" \
  "dist/cudapack-$V" "dist/paneldeck-$V-cuda-pack.zip"
# Prüfungen des Sprachpaket-Skripts ohne Netz (Inhalts-Hash unabhängig von der Version, Lockfiles, Pfadlängen, sichere Pfade)
PYTHONUTF8=1 "$PY" tools/langpack.py selftest
# ebenso das CUDA-Paket (#482): Pins vollständig, gleicher llama.cpp-Build, Aufteilung, Größenentscheidung
PYTHONUTF8=1 "$PY" tools/cudapack.py selftest

# Defender: Exit-Code einer Prüfung auswerten (0 sauber, 1 Treffer, 3 nicht möglich). Treffer: Abbruch (außer --ignore-defender).
# Nicht möglich: mit --publish Abbruch (G7; Freigabe nur per --ignore-defender), sonst deutliche Warnung. G15: jeder andere Code
# (4 = Fehler im Prüfskript bzw. in langpack.py/llamacpp.py, Traceback, Datei fehlt) ist kein Treffer, sondern ein Fehler –
# immer Abbruch, auch mit --ignore-defender (sonst ginge ungeprüft etwas hinaus).
defender_rc() {
  local rc="$1" what="$2"
  if [ "$rc" != 0 ] && [ "$rc" != 1 ] && [ "$rc" != 3 ]; then
    echo "Defender-Prüfung gescheitert (Exit $rc, $what): Fehler im Prüfskript, kein Treffer – Release angehalten (auch mit --ignore-defender)."; exit 1
  fi
  if [ "$rc" = 1 ]; then
    if [ "$IGNORE_DEFENDER" = 1 ]; then
      echo "WARNUNG: Defender meldet einen Treffer ($what) – weiter wegen --ignore-defender."
    else
      echo "Defender meldet einen Treffer ($what): Release angehalten. Fehlalarm bei Microsoft melden (Werte siehe oben),"
      echo "dann neu prüfen oder nach Rücksprache mit dem Nutzer mit --ignore-defender fortfahren."
      exit 1
    fi
  elif [ "$rc" != 0 ]; then
    if [ "$PUBLISH" = 1 ] && [ "$IGNORE_DEFENDER" != 1 ]; then
      echo "Defender-Prüfung nicht möglich (Exit $rc, $what) – mit --publish wird nichts ungeprüft veröffentlicht (Freigabe nur mit --ignore-defender)"; exit 1
    fi
    echo "WARNUNG: Defender-Prüfung nicht möglich (Exit $rc, $what) – bitte von Hand prüfen: tools/defender-scan.ps1 <Dateien>"
  fi
}
# Defender-Prüfung der übergebenen Dateien (Windows; Kopien unter %TEMP%, außerhalb der Ausnahme E:\paneldeck-test).
defender_scan() {
  set +e
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/defender-scan.ps1 "$@"
  DEF_RC=$?
  set -e
  defender_rc "$DEF_RC" "$(for f in "$@"; do basename "$f"; done | tr '\n' ' ')"
}
# Beliebigen Prüfbefehl (z. B. langpack.py scan) ausführen und seinen Exit-Code wie oben auswerten.
defender_run() {
  local what="$1"; shift
  set +e
  "$@"
  local rc=$?
  set -e
  defender_rc "$rc" "$what"
}

fetch_conpty   # dist/conpty/{conpty.dll,OpenConsole.exe} für Tests, Installer und ZIP (geprüft per SHA-256)
# Tests auch gegen die ausgelieferte ConPTY (conpty::tests::pty_runs_on_selected_host startet eine Sitzung darauf).
[ "$SKIP_TESTS" = 1 ] && echo "== Unit-Tests übersprungen (--skip-tests)" || PANELDECK_TEST_CONPTY_DIR="$(abspath dist/conpty)" cargo test --release --quiet  # bricht bei fehlschlagenden Tests ab (set -e)
cargo build --release ${BUILD_ARGS[@]+"${BUILD_ARGS[@]}"} 2>&1 | grep -E "^error|Finished"
mkdir -p dist
cp "$EXE_SRC" "dist/paneldeck-$V.exe"
# Eigener Sprachserver (#368): Grundpaket seit 3.5.0 – liegt in allen vier Windows-Dateien neben paneldeck.exe (W4). H21: aus dem
# Ordner, in den `cargo build` eben geschrieben hat (EXE_SRC beachtet CARGO_TARGET_DIR); fehlt er oder nennt er nicht diese
# Version (veraltete Datei), bricht das Release ab.
LS_EXE="${EXE_SRC%paneldeck.exe}paneldeck-ls.exe"
[ -f "$LS_EXE" ] || { echo "$LS_EXE fehlt nach dem Build (paneldeck-ls gehört zum Grundpaket)"; exit 1; }
cp "$LS_EXE" "dist/paneldeck-ls-$V.exe"
if [ "$IS_WIN" = 1 ]; then
  LS_VER="$("dist/paneldeck-ls-$V.exe" --version 2>&1 | tr -d '\r' || true)"
  [ "$LS_VER" = "paneldeck-ls $V" ] || { echo "paneldeck-ls.exe meldet '$LS_VER' statt 'paneldeck-ls $V' – veraltete Datei aus $LS_EXE?"; exit 1; }
fi
# Statische C-Laufzeit (.cargo/config.toml, tools/common.sh): keine VCRUNTIME140.dll, die vor main() gesucht würde.
for f in "dist/paneldeck-$V.exe" "dist/paneldeck-ls-$V.exe"; do
  if [ "$IS_WIN" = 1 ] && [ -f "$f" ] && grep -a -q -i 'vcruntime140' "$f"; then
    echo "$f braucht VCRUNTIME140.dll – die C-Laufzeit muss statisch eingebunden sein (+crt-static)"; exit 1
  fi
done
# Sprachpaket (#368): Werkzeuge gepinnt in tools/langpack.json, geladen nur hier auf dem Build-Rechner in den Cache
# (PANELDECK_LANGPACK_CACHE), vor dem Ausführen von Defender geprüft; die App selbst lädt nie etwas. SKIP_LANGPACK=1 lässt das
# Sprachpaket weg (zusammen mit SKIP_LLAMACPP=1 entstehen nur die kleinen Release-Dateien: Probelauf ohne Netz).
# Das Paket enthält nur fremde Werkzeuge (paneldeck-ls liegt neben paneldeck.exe) und hängt nicht von der Programmversion ab:
# gleiches tools/langpack.json + gleiche Lockfiles (tools/langpack-locks/) = gleicher Inhalts-Hash, das Selbst-Update lädt es dann nicht.
PACK_DIR=""; PACK_HASH=""
if [ "$IS_WIN" = 1 ] && [ "${SKIP_LANGPACK:-0}" != 1 ]; then
  PYTHONUTF8=1 "$PY" tools/langpack.py fetch --locked
  # Archive als Kopien außerhalb der Defender-Ausnahme prüfen, bevor node.exe/npm daraus laufen (W5)
  defender_run "Archive des Sprachpakets" env PYTHONUTF8=1 "$PY" tools/langpack.py scan
  rm -rf "dist/langpack-$V"
  PYTHONUTF8=1 "$PY" tools/langpack.py build "dist/langpack-$V" --version "$V"
  PYTHONUTF8=1 "$PY" tools/langpack.py licenses "dist/langpack-$V/langpack" --check
  PACK_DIR="dist/langpack-$V/langpack"
  # fertiges Paket samt npm-Abhängigkeiten (aus den Lockfiles) gepackt prüfen (W5)
  defender_run "fertiges Sprachpaket" env PYTHONUTF8=1 "$PY" tools/langpack.py scan-pack "$PACK_DIR"
  # Inhalts-Hash einmal hier: Fehler brechen ab (G6), und der Marker steht im Paket, BEVOR Full-Installer und Full-ZIP entstehen
  # (G8: ein Paket aus dem Full-Installer/Full-ZIP lädt beim ersten Update nicht neu). Der Marker selbst zählt nicht zum Hash.
  PACK_HASH="$(PYTHONUTF8=1 "$PY" tools/langpack.py content-hash "$PACK_DIR")" || { echo "Inhalts-Hash des Sprachpakets fehlgeschlagen"; exit 1; }
  [[ "$PACK_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash des Sprachpakets ungültig: '$PACK_HASH'"; exit 1; }
  printf '%s' "$PACK_HASH" > "$PACK_DIR/.content-sha256"
  echo "Sprachpaket: Inhalts-Hash $PACK_HASH"
fi
# llama.cpp (#404): CPU- und Vulkan-Build eines gepinnten Builds (tools/llamacpp.json), geladen nur hier auf dem Build-Rechner in
# den Cache (PANELDECK_LLAMACPP_CACHE), gegen sha256 und GitHub-Digest geprüft und vor dem ersten Ausführen von Defender
# geprüft; die App selbst lädt nie etwas. Fehlt eine Lizenz, bricht `licenses --check` ab. SKIP_LLAMACPP=1 lässt
# llama.cpp weg (zusammen mit SKIP_LANGPACK=1 entstehen nur die kleinen Release-Dateien: Probelauf ohne Netz).
LLAMA_DIR=""; LLAMA_HASH=""
if [ "$IS_WIN" = 1 ] && [ "${SKIP_LLAMACPP:-0}" != 1 ]; then
  PYTHONUTF8=1 "$PY" tools/llamacpp.py fetch --locked
  # Archive als Kopien außerhalb der Defender-Ausnahme prüfen, bevor etwas daraus läuft (Auswertung wie beim Sprachpaket)
  defender_run "Archive von llama.cpp" env PYTHONUTF8=1 "$PY" tools/llamacpp.py scan
  rm -rf "dist/llamacpp-$V"
  PYTHONUTF8=1 "$PY" tools/llamacpp.py build "dist/llamacpp-$V" --version "$V"
  PYTHONUTF8=1 "$PY" tools/llamacpp.py licenses "dist/llamacpp-$V/llamacpp" --check
  LLAMA_DIR="dist/llamacpp-$V/llamacpp"
  # Inhalts-Hash (#404, ohne die CUDA-Ordner) schon hier, vor dem Tag: ein Fehler bricht ab, bevor ein Tag entsteht (wie G6).
  LLAMA_HASH="$(PYTHONUTF8=1 "$PY" tools/llamacpp.py content-hash "$LLAMA_DIR")" || { echo "Inhalts-Hash von llama.cpp fehlgeschlagen"; exit 1; }
  [[ "$LLAMA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von llama.cpp ungültig: '$LLAMA_HASH'"; exit 1; }
  # G17 (wie G8 beim Paket): Marker in die Komponente, BEVOR Installer und ZIPs entstehen – eine Kopie aus dem ZIP lädt beim
  # ersten Update llama.cpp dann nicht unnötig neu. Der Marker zählt nicht zum Hash; der Installer legt ihn nicht ab.
  printf '%s' "$LLAMA_HASH" > "$LLAMA_DIR/.content-sha256"
  echo "llama.cpp: Inhalts-Hash $LLAMA_HASH"
fi
# CUDA-Paket (#482, nur Windows): CUDA-Build von llama.cpp (derselbe gepinnte Build) und nur die Laufzeit-DLLs cudart, cublas,
# cublasLt (tools/cudapack.json, sha256 + GitHub-Digest), geladen nur hier in den Cache (PANELDECK_CUDAPACK_CACHE) und vor dem ersten
# Ausführen von Defender geprüft. Zu groß für Full-ZIP/Full-Installer (NSIS: über 2 GiB Daten) → eigene Release-Datei
# paneldeck-<v>-cuda-pack.zip; „CUDA-Paket installieren“ lädt sie auf Klick. SKIP_CUDA=1 (--no-cuda, GitHub Actions) lässt es weg.
CUDA_DIR=""
if [ "$IS_WIN" = 1 ] && [ "${SKIP_CUDA:-0}" != 1 ]; then
  PYTHONUTF8=1 "$PY" tools/cudapack.py fetch --locked
  echo "== Defender-Prüfung der CUDA-Archive (vor dem ersten Ausführen)"
  defender_run "Archive des CUDA-Pakets" env PYTHONUTF8=1 "$PY" tools/cudapack.py scan
  rm -rf "dist/cudapack-$V"
  PYTHONUTF8=1 "$PY" tools/cudapack.py build "dist/cudapack-$V" --version "$V"
  PYTHONUTF8=1 "$PY" tools/cudapack.py licenses "dist/cudapack-$V/cuda-pack" --check
  CUDA_DIR="dist/cudapack-$V/cuda-pack"
fi
if [ -n "$MAKENSIS" ]; then
  # Zwei Installer (ab 3.5.0): Lite (Paneldeck-Setup-<v>.exe, das Selbst-Update nimmt ihn) mit der Komponente „llama.cpp“
  # (#404, standardmäßig NICHT angehakt) und Full (…-full.exe, -DFULL) mit „llama.cpp“ und „Sprachpaket“ (#368), beide
  # standardmäßig angehakt (abwählbar). Die zweite Lizenzseite einer Komponente erscheint nur, wenn sie angehakt ist. Ohne
  # Caches (GitHub Actions, --no-llamacpp/--no-langpack) fehlen die Komponenten (Probe-Build); Full gibt es nur mit Sprachpaket.
  LITE_DEFS=()
  if [ -n "$LLAMA_DIR" ]; then LITE_DEFS+=(-DLLAMACPP="$(abspath "$LLAMA_DIR")"); fi
  # paneldeck-ls gehört in beide Installer (Hauptkomponente, W4)
  [ -f "dist/paneldeck-ls-$V.exe" ] && LITE_DEFS+=(-DLS_EXE="$(abspath "dist/paneldeck-ls-$V.exe")")
  "$MAKENSIS" -V1 -DVERSION="$V" -DEXE="$(abspath "dist/paneldeck-$V.exe")" -DCONPTY_DIR="$(abspath dist/conpty)"     ${LITE_DEFS[@]+"${LITE_DEFS[@]}"} -DOUTFILE="$(abspath "dist/Paneldeck-Setup-$V.exe")" installer/paneldeck.nsi
  if [ -n "$PACK_DIR" ]; then
    "$MAKENSIS" -V1 -DVERSION="$V" -DEXE="$(abspath "dist/paneldeck-$V.exe")" -DCONPTY_DIR="$(abspath dist/conpty)"       ${LITE_DEFS[@]+"${LITE_DEFS[@]}"} -DFULL -DLANGPACK="$(abspath "$PACK_DIR")" -DOUTFILE="$(abspath "dist/Paneldeck-Setup-$V-full.exe")" installer/paneldeck.nsi
  fi
else
  echo "Hinweis: makensis nicht gefunden – kein Installer (Windows: winget install NSIS.NSIS)"
fi
sha256sum "dist/paneldeck-$V.exe" | tee "dist/paneldeck-$V.sha256"
# Keine Pfade/Namen des Build-Rechners und keine Test-Schnittstellen in den Programmdateien aus diesem Repository (paneldeck.exe
# und paneldeck-ls.exe, G10)
PROG_FILES=("dist/paneldeck-$V.exe"); [ -f "dist/paneldeck-ls-$V.exe" ] && PROG_FILES+=("dist/paneldeck-ls-$V.exe")
for f in "${PROG_FILES[@]}"; do
  if [ "$IS_WIN" = 1 ]; then
    # -F statt -E: Unter Git Bash fand der frühere Ausdruck mit doppeltem Backslash ('E:\\paneldeck') nie etwas (stillschweigend
    # 0 Treffer, auch bei echten Pfaden in der .exe). Feste Zeichenketten treffen zuverlässig.
    n="$(grep -a -c -i -F -e 'C:\Users' -e 'E:\claude' -e 'E:\paneldeck' "$f" || true)"
    [ "$n" = 0 ] || { echo "$f enthält Pfade des Build-Rechners ($n Treffer)"; exit 1; }
  fi
  # Der lokale Test-Feed des Selbst-Updates (Cargo-Feature update-test-feed) darf nie im Release stecken.
  if grep -a -q 'PANELDECK_UPDATE_TEST_FEED' "$f"; then
    echo "$f enthält den Update-Test-Feed (Feature update-test-feed) – so nicht veröffentlichen"; exit 1
  fi
  # Ebenso die Test-Schnittstelle des Tutorials (Cargo-Feature tutorial-test, #143).
  if grep -a -q 'PANELDECK_TUTORIAL_TEST' "$f"; then
    echo "$f enthält die Test-Schnittstelle des Tutorials (Feature tutorial-test) – so nicht veröffentlichen"; exit 1
  fi
  # Ebenso die Startansichten für die Doku-Screenshots (Cargo-Feature readme-shots, tools/docs-shots.ps1).
  if grep -a -q 'PANELDECK_README_SHOTS_BUILD' "$f"; then
    echo "$f enthält die Screenshot-Startansichten (Feature readme-shots) – so nicht veröffentlichen"; exit 1
  fi
done

# Beide ZIPs schon hier (H15: vor dem lokalen Tag bauen und prüfen – ein Treffer hinterlässt so kein Tag, das den nächsten Lauf
# blockiert). Das normale ZIP enthält llama.cpp, das Full-ZIP zusätzlich das Sprachpaket; beide paneldeck-ls.exe.
PACK_DIR="$PACK_DIR" LLAMA_DIR="$LLAMA_DIR" LS_EXE="dist/paneldeck-ls-$V.exe" tools/package.sh "$V"
# CUDA-Paket (#482) als eigene Release-Datei, dazu die Größenentscheidung: passt CUDA in Full-ZIP (GitHub 2 GiB) und Full-Installer
# (NSIS 2 GiB Daten)? Paneldeck liefert CUDA als eigenes Paket aus; sagt die Prüfung „embed“, gibt es nur einen Hinweis.
if [ -n "$CUDA_DIR" ]; then
  PYTHONUTF8=1 "$PY" tools/cudapack.py zip "$CUDA_DIR" "dist/paneldeck-$V-cuda-pack.zip" --version "$V"
  FULL_FOR_PLAN="dist/paneldeck-$V-windows-x64-full.zip"; [ -f "$FULL_FOR_PLAN" ] || FULL_FOR_PLAN="dist/paneldeck-$V-windows-x64.zip"
  CUDA_PLAN="$(PYTHONUTF8=1 "$PY" tools/cudapack.py plan --full-zip "$FULL_FOR_PLAN" --pack-zip "dist/paneldeck-$V-cuda-pack.zip" --cuda-dir "$CUDA_DIR")" \
    || { echo "Größenprüfung des CUDA-Pakets fehlgeschlagen"; exit 1; }
  echo "$CUDA_PLAN"
  if ! grep -qx 'decision: pack' <<<"$CUDA_PLAN"; then
    echo "HINWEIS: CUDA würde in Full-ZIP und Full-Installer passen – ausgeliefert wird trotzdem das eigene CUDA-Paket (Einbetten ist nicht umgesetzt, #482)."
  fi
fi
# Gegenprobe des Inhalts-Hashes (G6): derselbe Hash über paneldeck-<v>/langpack/ im Full-ZIP (ohne Auspacken), vor dem Tag.
if [ -n "$PACK_HASH" ]; then
  [ -f "dist/paneldeck-$V-windows-x64-full.zip" ] || { echo "Full-ZIP fehlt trotz Sprachpaket"; exit 1; }
  ZIP_HASH="$(PYTHONUTF8=1 "$PY" tools/langpack.py zip-content-hash "dist/paneldeck-$V-windows-x64-full.zip" "paneldeck-$V/langpack/")" || { echo "Inhalts-Hash des Full-ZIPs fehlgeschlagen"; exit 1; }
  [ "$ZIP_HASH" = "$PACK_HASH" ] || { echo "Inhalts-Hash im Full-ZIP ($ZIP_HASH) ≠ Sprachpaket ($PACK_HASH)"; exit 1; }
fi
# H18: ebenso der Inhalts-Hash von llama.cpp über paneldeck-<v>/llamacpp/ in beiden ZIPs (ohne CUDA-Ordner und Marker) – „llama.cpp
# installieren“ nimmt immer das ZIP der installierten Version; eine Abweichung wäre für diese Version dauerhaft.
if [ -n "$LLAMA_HASH" ]; then
  for z in "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip"; do
    if [ "$z" = "paneldeck-$V-windows-x64.zip" ] || [ -n "$PACK_HASH" ]; then
      [ -f "dist/$z" ] || { echo "dist/$z fehlt trotz llama.cpp"; exit 1; }
      ZL_HASH="$(PYTHONUTF8=1 "$PY" tools/llamacpp.py zip-content-hash "dist/$z" "paneldeck-$V/llamacpp/")" || { echo "Inhalts-Hash von llama.cpp in $z fehlgeschlagen"; exit 1; }
      [ "$ZL_HASH" = "$LLAMA_HASH" ] || { echo "Inhalts-Hash von llama.cpp in $z ($ZL_HASH) ≠ Komponente ($LLAMA_HASH)"; exit 1; }
      # der Marker liegt mit drin (G17)
      PYTHONUTF8=1 "$PY" -c "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); sys.exit(0 if z.read(sys.argv[2]).decode() == sys.argv[3] else 1)" "dist/$z" "paneldeck-$V/llamacpp/.content-sha256" "$LLAMA_HASH" \
        || { echo "$z: Marker llamacpp/.content-sha256 fehlt oder passt nicht"; exit 1; }
    fi
  done
fi

# Defender-Prüfung auf Fehlalarme (Windows): paneldeck.exe, paneldeck-ls.exe, beide Installer und beide ZIPs – vor Tag und Veröffentlichung.
if [ "$IS_WIN" = 1 ]; then
  echo "== Defender-Prüfung (tools/defender-scan.ps1)"
  DEF_FILES=("$(abspath "dist/paneldeck-$V.exe")")
  for f in "paneldeck-ls-$V.exe" "Paneldeck-Setup-$V.exe" "Paneldeck-Setup-$V-full.exe"; do
    [ -f "dist/$f" ] && DEF_FILES+=("$(abspath "dist/$f")")
  done
  defender_scan "${DEF_FILES[@]}"
  for z in "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip"; do
    if [ -f "dist/$z" ]; then
      echo "== Defender-Prüfung von $z"
      defender_scan "$(abspath "dist/$z")"
    fi
  done
fi

# Größen der Release-Dateien (vor jedem Tag/Push): K1 – Paneldeck bis 3.4.0 lädt beim Selbst-Update höchstens 64 MiB je Datei
# (release::MAX_ASSET der ausgelieferten Versionen); größer heißt: diese Kopien sehen das Update nur als Hinweis und müssen einmal
# von Hand aktualisiert werden (bewusst hingenommen, siehe README/docs Updates) → deutliche Warnung, kein Abbruch.
# H16 – GitHub nimmt höchstens 2 GiB je Release-Datei an: größer → Abbruch, bevor ein Tag entsteht oder gepusht wird.
check_sizes() {
  local f s
  for f in "Paneldeck-Setup-$V.exe" "paneldeck-$V-windows-x64.zip" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip"; do
    [ -f "dist/$f" ] || continue
    s="$(wc -c < "dist/$f" | tr -d ' ')"
    printf '  %-44s %6d MiB\n' "$f" "$((s / 1048576))"
    if [ "$s" -ge $((2 * 1024 * 1024 * 1024)) ]; then
      echo "dist/$f ist größer als 2 GiB (Grenze je Datei bei GitHub Releases) – so nicht veröffentlichen"; exit 1
    fi
    case "$f" in
      Paneldeck-Setup-"$V".exe|paneldeck-"$V"-windows-x64.zip)
        if [ "$s" -gt $((64 * 1024 * 1024)) ]; then
          echo "##############################################################################################"
          echo "WARNUNG (K1, bewusst hingenommen): $f ist größer als 64 MiB."
          echo "  Paneldeck bis 3.4.0 lädt höchstens 64 MiB: diese Kopien zeigen $V nur als Hinweis an und müssen"
          echo "  einmal von Hand auf $V aktualisiert werden (README und docs/*/updates.md sagen das an)."
          echo "##############################################################################################"
        fi ;;
    esac
  done
}
echo "== Größen der Release-Dateien"
check_sizes

# Die vier Windows-Dateien (Lite/Full-Installer, ZIP/Full-ZIP) gehören zusammen zum Release und stammen alle aus diesem Lauf (W6:
# dist/ wurde oben geleert): ohne die großen Caches (CI, --no-llamacpp, --no-langpack) ist das ein Probe-Build – kein Release.
if [ "$PUBLISH" = 1 ]; then
  for f in "Paneldeck-Setup-$V.exe" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip" "paneldeck-ls-$V.exe" "paneldeck-$V-cuda-pack.zip"; do
    [ -f "dist/$f" ] || { echo "dist/$f fehlt – ohne llama.cpp, Sprachpaket, CUDA-Paket und paneldeck-ls kein Release (--publish)"; exit 1; }
  done
  [ -d "dist/llamacpp-$V/llamacpp/cpu" ] && [ -d "dist/langpack-$V/langpack/tools" ] && [ -n "$PACK_HASH" ] && [ -n "$LLAMA_HASH" ] || { echo "llama.cpp-/Sprachpaket-Ordner oder Inhalts-Hash fehlen – kein Release"; exit 1; }
fi

# Ende-zu-Ende-Test der gebauten .exe (Windows): startet sie in einem Temp-Ordner und prüft die Agenten-Schnittstelle.
# PANELDECK_TEST_ROOT (optional): Ordner für die Temp-Ordner beider Tests statt %TEMP% – z. B. ein Ordner mit Defender-Ausnahme,
# solange unsignierte Builds fälschlich erkannt werden (siehe CLAUDE.md, Defender-Prüfung).
if [ "$IS_WIN" = 1 ] && [ "$SKIP_SMOKE" = 0 ]; then
  ROOT_ARGS_SMOKE=(); ROOT_ARGS_UPD=()
  if [ -n "${PANELDECK_TEST_ROOT:-}" ]; then
    mkdir -p "$PANELDECK_TEST_ROOT"
    ROOT_ARGS_SMOKE=(-WorkRoot "$(abspath "$PANELDECK_TEST_ROOT")"); ROOT_ARGS_UPD=(-TempRoot "$(abspath "$PANELDECK_TEST_ROOT")")
  fi
  echo "== Smoke-Test (tools/smoke-mcp.ps1)"
  # Wie ausgeliefert: mit der geprüften ConPTY aus dist/conpty, und sie muss genutzt werden.
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/smoke-mcp.ps1 -Exe "$(abspath "dist/paneldeck-$V.exe")" \
    -ConPtyDir "$(abspath dist/conpty)" -ConPty bundled ${ROOT_ARGS_SMOKE[@]+"${ROOT_ARGS_SMOKE[@]}"}
  # Update-Test des echten Installers (alte Version -> dieser Installer, ruhender und laufender Hub; Schein-Profil, räumt auf).
  if [ -f "dist/Paneldeck-Setup-$V.exe" ]; then
    echo "== Update-Test (tools/update-test.ps1)"
    # mit Full-Installer zusätzlich: stilles Update behält Sprachpaket/llama.cpp, CUDA-Ordner bleibt, Paket in Benutzung bleibt heil
    FULL_ARGS=(); [ -f "dist/Paneldeck-Setup-$V-full.exe" ] && FULL_ARGS=(-Full "$(abspath "dist/Paneldeck-Setup-$V-full.exe")")
    [ -f "dist/paneldeck-ls-$V.exe" ] && FULL_ARGS+=(-Ls "$(abspath "dist/paneldeck-ls-$V.exe")")
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/update-test.ps1 -New "$(abspath "dist/Paneldeck-Setup-$V.exe")" -Exe "$(abspath "dist/paneldeck-$V.exe")" ${FULL_ARGS[@]+"${FULL_ARGS[@]}"} ${ROOT_ARGS_UPD[@]+"${ROOT_ARGS_UPD[@]}"}
  fi
fi

# Prüfsummen der Release-Dateien für das Selbst-Update (Paneldeck lädt SHA256SUMS.txt und verwirft Downloads, die nicht passen).
# H19: vor dem lokalen Tag – scheitert eine Prüfung hier, bleibt kein Tag stehen, das den nächsten Lauf blockiert.
# Format wie `sha256sum` (`<hex>  <datei>`); der Asset-Name muss genau SHA256SUMS.txt sein, daher ein eigener Ordner je Version.
SUMS_DIR="dist/sums-$V"
mkdir -p "$SUMS_DIR"
: > "$SUMS_DIR/SHA256SUMS.txt"
for f in "Paneldeck-Setup-$V.exe" "paneldeck-$V-windows-x64.zip" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip"; do
  [ -f "dist/$f" ] || continue
  printf '%s  %s\n' "$(sha256sum "dist/$f" | cut -d' ' -f1)" "$f" >> "$SUMS_DIR/SHA256SUMS.txt"
done
# Inhalts-Hash des Sprachpakets als Kommentarzeile (nur über die Dateien des Pakets, unabhängig von Zeitstempeln im ZIP): damit lädt das
# Selbst-Update das Full-ZIP nur, wenn sich das Paket geändert hat (app/update/pack.rs). `sha256sum -c` und ältere Paneldeck-Versionen
# überspringen eine #-Zeile.
# Nur der in diesem Lauf berechnete, geprüfte Wert (G6/W6: nie leer, nie aus einem alten Lauf; gegen das Full-ZIP gegengerechnet).
if [ -n "$PACK_HASH" ]; then
  printf '# paneldeck-langpack-content-sha256 %s\n' "$PACK_HASH" >> "$SUMS_DIR/SHA256SUMS.txt"
fi
# Ebenso der Inhalts-Hash der llama.cpp-Komponente (#404, ohne die CUDA-Ordner): „llama.cpp installieren“ prüft das Ausgepackte damit,
# und das Selbst-Update des portablen ZIPs frischt llama.cpp nur auf, wenn er sich geändert hat (app/update/llama.rs).
# Nur der oben in diesem Lauf berechnete, geprüfte Wert (LLAMA_DIR stammt immer aus diesem Lauf; nie leer, nur 64 Hex-Zeichen).
if [ -n "$LLAMA_HASH" ]; then
  [[ "$LLAMA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von llama.cpp ungültig: '$LLAMA_HASH'"; exit 1; }
  printf '# paneldeck-llamacpp-content-sha256 %s\n' "$LLAMA_HASH" >> "$SUMS_DIR/SHA256SUMS.txt"
fi
(cd dist && sha256sum -c --quiet "sums-$V/SHA256SUMS.txt") || { echo "SHA256SUMS.txt passt nicht zu den Dateien in dist/"; exit 1; }
cat "$SUMS_DIR/SHA256SUMS.txt"

if [ "$NOGIT" = 0 ]; then
  git tag -a "v$V" -m "Paneldeck $V"
  git log --oneline -1 "v$V"
fi

if [ "$PUBLISH" = 1 ]; then
  git push origin "v$V"
  # Linux-Pakete (#149) und macOS-Pakete (#150): baut .github/workflows/release-build.yml (Jobs `linux` und `macos`) auf dem
  # gerade gepushten Tag. Hier auf beide warten, die Artefakte laden, ihre Prüfsummen und Herkunftsnachweise prüfen und die
  # Zeilen in SHA256SUMS.txt übernehmen (das Selbst-Update der AppImage und der macOS-App prüft gegen diese Datei). Scheitert
  # das, wird kein Release angelegt; das Tag ist dann schon gepusht – Ursache beheben (z. B. den Job in GitHub neu starten)
  # und das Release danach von Hand anlegen.
  SHA_TAG="$(git rev-parse "v$V^{commit}")"
  RUN=""; SRC_REF="refs/tags/v$V"
  if [ -n "$EARLY_RUN" ] && [ "$EARLY_SHA" = "$SHA_TAG" ]; then
    RUN="$EARLY_RUN"; SRC_REF="refs/heads/$BRANCH_WANT"
    echo "Nehme den früh gestarteten Lauf $RUN (Commit $SHA_TAG)"
  fi
  for _ in $(seq 1 60); do
    [ -n "$RUN" ] && break
    RUN="$("$GH" run list --workflow release-build.yml --event push --limit 20 --json databaseId,headSha,headBranch \
      --jq ".[] | select(.headSha==\"$SHA_TAG\" and .headBranch==\"v$V\") | .databaseId" | head -1)"
    [ -n "$RUN" ] && break
    sleep 10
  done
  [ -n "$RUN" ] || { echo "Release-Build für v$V nicht gefunden (GitHub Actions)"; exit 1; }
  # Ausweichen, wenn der Lauf abgebrochen wurde (Concurrency) oder ohne den Job endete: ein anderer laufender oder erfolgreicher
  # Lauf von release-build.yml für genau den Commit des Tags (auf release/x.y oder dem Tag); SRC_REF passend für den Nachweis.
  other_run() {
    local id ev
    while read -r id ev; do
      [ -n "$id" ] && [ "$id" != "$RUN" ] || continue
      RUN="$id"
      if [ "$ev" = workflow_dispatch ]; then SRC_REF="refs/heads/$BRANCH_WANT"; else SRC_REF="refs/tags/v$V"; fi
      return 0
    done < <(build_runs "$SHA_TAG")
    return 1
  }
  # ci_assets <job> <ordner> <prüfsummen-datei> <datei>…: auf den Job warten, Artefakt `paneldeck-<v>-<job>` laden und prüfen.
  ci_assets() {
    local job="$1" dir="$2" sums="$3"; shift 3
    echo "Warte auf den Build \`$job\` (Lauf $RUN) …"
    local concl="" runst=""
    for _ in $(seq 1 360); do
      runst="$("$GH" run view "$RUN" --json status,conclusion --jq '.status + ":" + (.conclusion // "")' 2>/dev/null || true)"
      concl="$("$GH" run view "$RUN" --json jobs --jq ".jobs[] | select(.name==\"$job\") | .status + \":\" + (.conclusion // \"\")" 2>/dev/null || true)"
      case "$concl" in
        completed:success) break ;;
        completed:cancelled|completed:skipped|"")
          # Abgebrochener Lauf (z. B. von einem neueren Lauf desselben Commits verdrängt) bzw. Lauf ohne diesen Job: nicht bis
          # zum Zeitlimit warten, sondern sofort ausweichen oder abbrechen. Ein leerer Job bei laufendem Lauf: Jobs noch nicht da.
          if [ -n "$concl" ] || [[ "$runst" == completed:* ]]; then
            if other_run; then
              echo "Lauf beendet ($runst, Job \`$job\`: ${concl:-fehlt}) – weiche auf Lauf $RUN desselben Commits aus"
              continue
            fi
            echo "Build \`$job\` nicht verfügbar: Lauf $RUN beendet ($runst, Job: ${concl:-fehlt}), kein anderer laufender oder erfolgreicher Lauf für $SHA_TAG – siehe gh run view $RUN"
            exit 1
          fi ;;
        completed:*) echo "Build \`$job\` fehlgeschlagen ($concl) – siehe gh run view $RUN"; exit 1 ;;
      esac
      sleep 10
    done
    [ "$concl" = "completed:success" ] || { echo "Build \`$job\` nicht rechtzeitig fertig (Lauf $RUN)"; exit 1; }
    rm -rf "$dir"
    "$GH" run download "$RUN" -n "paneldeck-$V-$job" -D "$dir"
    (cd "$dir" && sha256sum -c --quiet "$sums") || { echo "Prüfsummen der Pakete von \`$job\` passen nicht"; exit 1; }
    for f in "$@"; do
      [ -f "$dir/$f" ] || { echo "Paket fehlt im Artefakt \`$job\`: $f"; exit 1; }
      # Herkunftsnachweis (actions/attest-build-provenance im Job): gebaut von diesem Repository in GitHub Actions.
      # Nur Nachweise aus release-build.yml für genau dieses Tag bzw. den früh gestarteten Lauf auf release/x.y, in beiden
      # Fällen für genau den Commit des Tags (kein anderer Workflow, Branch oder Commit des Repositorys).
      "$GH" attestation verify "$dir/$f" -R zibbozz/paneldeck \
        --signer-workflow zibbozz/paneldeck/.github/workflows/release-build.yml --source-ref "$SRC_REF" \
        --source-digest "$SHA_TAG" >/dev/null || { echo "Herkunftsnachweis von $f nicht bestätigt"; exit 1; }
      grep -q "  $f\$" "$SUMS_DIR/SHA256SUMS.txt" || grep "  $f\$" "$dir/$sums" >> "$SUMS_DIR/SHA256SUMS.txt"
    done
    (cd "$dir" && sha256sum -c --quiet --ignore-missing "../sums-$V/SHA256SUMS.txt") || { echo "SHA256SUMS.txt passt nicht zu den Paketen von \`$job\`"; exit 1; }
  }
  LINUX_DIR="dist/linux-ci-$V"
  LINUX_FILES=("Paneldeck-$V-x86_64.AppImage" "paneldeck_${V}_amd64.deb" "paneldeck-$V-1.x86_64.rpm" "paneldeck-$V-linux-x86_64.tar.gz")
  ci_assets linux "$LINUX_DIR" SHA256SUMS-linux.txt "${LINUX_FILES[@]}"
  MACOS_DIR="dist/macos-ci-$V"
  MACOS_FILES=("Paneldeck-$V-macos-universal.dmg" "paneldeck-$V-macos-universal.zip")
  ci_assets macos "$MACOS_DIR" SHA256SUMS-macos.txt "${MACOS_FILES[@]}"
  cat "$SUMS_DIR/SHA256SUMS.txt"
  ASSETS=("dist/paneldeck-$V-windows-x64.zip")
  # Windows (ab 3.5.0): ZIP (mit llama.cpp), Full-ZIP (zusätzlich Sprachpaket), Lite- und Full-Installer
  [ -f "dist/paneldeck-$V-windows-x64-full.zip" ] && ASSETS+=("dist/paneldeck-$V-windows-x64-full.zip")
  [ -f "dist/Paneldeck-Setup-$V-full.exe" ] && ASSETS+=("dist/Paneldeck-Setup-$V-full.exe")
  [ -f "dist/Paneldeck-Setup-$V.exe" ] && ASSETS+=("dist/Paneldeck-Setup-$V.exe")
  # CUDA-Paket (#482): eigene Release-Datei, „CUDA-Paket installieren“ lädt sie (geprüft gegen SHA256SUMS.txt)
  [ -f "dist/paneldeck-$V-cuda-pack.zip" ] && ASSETS+=("dist/paneldeck-$V-cuda-pack.zip")
  for f in "${LINUX_FILES[@]}"; do ASSETS+=("$LINUX_DIR/$f"); done
  for f in "${MACOS_FILES[@]}"; do ASSETS+=("$MACOS_DIR/$f"); done
  ASSETS+=("$SUMS_DIR/SHA256SUMS.txt")
  PRE=(); [[ "$V" == *-* ]] && PRE=(--prerelease)
  "$GH" release create "v$V" "${ASSETS[@]}" --verify-tag ${PRE[@]+"${PRE[@]}"} \
    --title "$(cat "dist/gh-title-$V.txt")" --notes-file "dist/gh-notes-$V.md"
  # Das veröffentlichte Release gegenprüfen (Titel, alle Dateien für Windows/Linux/macOS, Prüfsummen, Text EN/DE).
  bash tools/check-release.sh "$V" || { echo "Das veröffentlichte Release v$V weicht ab – siehe oben, von Hand korrigieren"; exit 1; }
fi
