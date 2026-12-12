#!/bin/bash
# Verwendung: tools/release.sh <version> [--build] [--publish] [--detach] [--skip-tests] [--skip-smoke] [--no-git] [--ignore-defender]
#                                        [--no-langpack] [--no-llamacpp] [--no-sdcpp] [--no-cuda]
#
# Release-Lauf für den Branch release/x.y (siehe CLAUDE.md, „Branching- und Release-Strategie“). Dieses Skript committet NICHT:
# Versionsnummer, Changelog-Datum und Titel kommen vorher über einen Pull Request in release/x.y (tools/release-prep.sh).
# Zwei getrennte Schritte – gebaut wird genau EINMAL, veröffentlicht wird der fertige, geprüfte Build:
#   --build          (Standard ohne Modus) Vorprüfungen → Tests → Release-Build → Sprachpaket, llama.cpp, stable-diffusion.cpp,
#                    CUDA-Paket → Installer → ZIPs
#                    → Defender → Größen → Smoke- und Update-Test → SHA256SUMS.txt. Kein Tag, kein Push. Auf release/x.y startet
#                    es außerdem gleich zu Beginn die Linux-/macOS-Pakete in GitHub Actions (release-build.yml per
#                    workflow_dispatch, veröffentlicht nichts), damit sie zum --publish fertig sind.
#                    Jede Stufe hält ihr Ergebnis in dist/release-<v>/state.json fest (Commit, Optionen, SHA-256 jeder Datei,
#                    Defender-Ergebnis je Datei). Ein erneuter Aufruf mit demselben Commit überspringt jede fertige Stufe, deren
#                    Dateien noch da und unverändert sind (Fortsetzen nach Abbruch oder Absturz); ändert sich die Ausgabe einer
#                    Stufe, laufen alle späteren neu. Anderer Commit oder andere --no-langpack/--no-llamacpp/--no-sdcpp/--no-cuda → alles
#                    von vorn (W6: die dist/-Dateien dieser Version werden dann gelöscht).
#                    Sprachpaket, llama.cpp, stable-diffusion.cpp und CUDA-Paket liegen fertig gebaut und geprüft im Komponenten-Cache
#                    (PANELDECK_RELEASE_CACHE, Standard E:\paneldeck-test\release-cache bzw. ~/.cache/paneldeck-release),
#                    Schlüssel = SHA-256 ihrer Eingaben (langpack.json/langpack.py/Lockfiles/Startdateien bzw.
#                    llamacpp.json/llamacpp.py/Lizenztexte bzw. sdcpp.json/sdcpp.py/llamacpp.py/Lizenztexte bzw.
#                    cudapack.json/cudapack.py/llamacpp.json/llamacpp.py/CUDA-Lizenztexte bzw. für das CUDA-Paket für Bilder
#                    sdcpp.json/sdcpp.py/llamacpp.py/Lizenztexte, Ordner cs-<schlüssel>).
#                    Gleiche Eingaben = gleicher Ordner: über Läufe und Versionen hinweg nicht neu gebaut und nicht neu geprüft,
#                    nur der Inhalts-Hash wird vor dem Einbau nachgerechnet.
#   --publish        nur veröffentlichen: prüft, dass dist/ der vollständige Build genau dieses Commits von release/x.y ist
#                    (alle Stufen fertig, alle SHA-256 gleich, nicht mit --no-langpack/--no-llamacpp/--no-sdcpp/--no-cuda/--no-git gebaut, Defender
#                    überall sauber), wartet auf die Linux-/macOS-Pakete (früh gestarteter Lauf, sonst jetzt starten), setzt
#                    und pusht das Tag v<version>, legt das GitHub-Release an (bzw. lädt bei einem halb angelegten Release nur
#                    die fehlenden Dateien hoch) und prüft es mit tools/check-release.sh. Ohne gültigen Build bricht es ab und
#                    nennt den Befehl für --build. Übersprungene Prüfungen des Builds (--skip-tests, --skip-smoke) werden
#                    deutlich genannt. Bricht --publish ab, setzt ein erneuter Aufruf dort fort (Tag schon da = wiederverwendet).
#   --build --publish  beides nacheinander in einem Lauf (fertige Build-Stufen werden auch hier übersprungen).
#   --detach         den Lauf losgelöst starten (Windows: eigenes, minimiertes Konsolenfenster per Start-Process; sonst
#                    nohup/setsid) und sofort zurückkehren. Der Lauf hängt dann nicht an der aufrufenden Shell bzw. Sitzung.
#                    Protokoll: dist/release-<v>/release.log (jeder Lauf hängt an), Ergebnis: dist/release-<v>/result
#                    („running …“, „ok …“ oder „failed … (Stufe …)“). Auch ohne --detach geht alles zusätzlich ins Protokoll.
#   --no-git         nur bauen und packen (Probelauf auf jedem Branch; kein Tag, kein Push, keine CI). Mit --publish unmöglich.
#   --skip-tests     Unit-Tests (cargo test) überspringen – nur für Notfall-Hotfixes (wird festgehalten, --publish nennt es)
#   --skip-smoke     Smoke-Test und Update-Test (tools/smoke-mcp.ps1, tools/update-test.ps1; nur Windows) überspringen (ebenso)
#                    Ein späteres --build ohne diese Optionen holt nur die übersprungenen Prüfungen nach.
#   --no-langpack    Sprachpaket (#368) weglassen (= SKIP_LANGPACK=1): kein ZIP mit Sprachpaket, keine Installer-Komponente; Probelauf ohne Cache/Netz
#   --no-llamacpp    llama.cpp (#404) weglassen (= SKIP_LLAMACPP=1); beide Optionen zusammen bauen nur Setup.exe und das kleine ZIP
#   --no-sdcpp       stable-diffusion.cpp (#483, ab 3.10.0 im Full-Installer und Full-ZIP) weglassen (= SKIP_SDCPP=1)
#   --no-cuda        CUDA-Pakete (#482 paneldeck-<v>-cuda-pack.zip, ab 3.10.0 auch #483 paneldeck-<v>-cuda-pack-sd.zip) weglassen
#                    (= SKIP_CUDA=1); Probelauf ohne die großen CUDA-Archive. Das CUDA-Paket für Bilder entfällt auch mit --no-sdcpp.
#                    --publish lehnt einen so gebauten Build ab (ein Release braucht alle fünf Windows-Dateien und alle Komponenten).
#                    In GitHub Actions (GITHUB_ACTIONS=true) werden alle vier Pakete automatisch ausgelassen: der Cache liegt nur auf dem
#                    Build-Rechner und CI lädt nichts (kostenlos, kein Netz). Das Release baut der Nutzer lokal.
#   --ignore-defender  trotz Defender-Treffer weitermachen (nur nach Rücksprache mit dem Nutzer; Fehlalarm vorher bei Microsoft melden).
#                    Beim --build wird ein übergangener Treffer bzw. „Prüfung nicht möglich“ festgehalten; --publish lehnt den
#                    Build dann ab, außer es bekommt --ignore-defender ebenfalls.
# Umgebung: CARGO_CMD (optional) ersetzt `cargo`, z. B. CARGO_CMD="bash /e/paneldeck-test/cargo-serial.sh" (nur ein cargo-Lauf
#   gleichzeitig). PANELDECK_TEST_ROOT: Temp-Ordner für Smoke- und Update-Test. Nie zwei Läufe derselben Version gleichzeitig
#   (Sperre dist/release-<v>/lock).
# Defender-Prüfung (Windows, Vorgabe des Nutzers): paneldeck.exe, paneldeck-ls.exe, beide Installer, beide ZIPs, das CUDA-Paket, die
#   Archive des Sprachpakets, von llama.cpp, von stable-diffusion.cpp und des CUDA-Pakets und das fertige Sprachpaket werden VOR
#   jedem Tag mit tools/defender-scan.ps1 geprüft (einzeln,
#   je Datei festgehalten – ein Fortsetzen prüft eine saubere, unveränderte Datei nicht erneut); bei einem Treffer bricht das Skript
#   ab und gibt die Werte für das Microsoft-Formular aus. „Prüfung nicht möglich“ (Exit 3) bricht mit --publish ebenfalls ab.
#   Jeder andere Exit-Code (4 = Fehler im Prüfskript, Traceback, fehlende Datei …) bricht immer ab, auch mit --ignore-defender (G15).
# Größen: Setup.exe und ZIP über 64 MiB = deutliche Warnung (Clients bis 3.4.0 laden dann nicht automatisch, bewusst hingenommen);
#   eine Datei über GitHubs Grenze von 2 GiB je Asset = Abbruch.
# Prüfungen (außer mit --no-git, bei --build und --publish): Branch ist release/<x.y> passend zur Version · Arbeitsbaum sauber ·
#   Stand == origin/release/<x.y> · Cargo.toml-Version · Changelog-Abschnitt mit heutigem Datum (= Tag-Datum) in Changelog.md und
#   Changelog.de.md · englischer und deutscher Release-Text · Titel · ein vorhandenes Tag v<version> zeigt auf genau diesen Commit.
# Das GitHub-Release ist ein normales Release (Pre-release nur, wenn die Version ein „-“ enthält; Release Candidates nutzen wir nicht).
# Windows: nativer MSVC-Build (target/release bzw. $CARGO_TARGET_DIR/release), Installer mit NSIS (makensis). Linux: Cross-Build nach windows-gnu.
set -euo pipefail
cd "$(dirname "$0")/.."

V="${1:?Version fehlt}"; shift
UNTIL=""; BUILD=0; PUBLISH=0; DETACH=0; NOGIT=0; SKIP_SMOKE=0; SKIP_TESTS=0; IGNORE_DEFENDER=0
SKIP_LANGPACK="${SKIP_LANGPACK:-0}"; SKIP_LLAMACPP="${SKIP_LLAMACPP:-0}"; SKIP_SDCPP="${SKIP_SDCPP:-0}"; SKIP_CUDA="${SKIP_CUDA:-0}"
PASS_ARGS=()
for a in "$@"; do
  case "$a" in
    --build) BUILD=1 ;;
    --publish) PUBLISH=1 ;;
    --detach) DETACH=1; continue ;;
    --ignore-defender) IGNORE_DEFENDER=1 ;;
    --no-git) NOGIT=1 ;;
    --skip-smoke) SKIP_SMOKE=1 ;;
    --skip-tests) SKIP_TESTS=1 ;;
    --no-langpack) SKIP_LANGPACK=1 ;;
    --no-llamacpp) SKIP_LLAMACPP=1 ;;
    --no-sdcpp) SKIP_SDCPP=1 ;;
    --no-cuda) SKIP_CUDA=1 ;;
    --until=*) UNTIL="${a#--until=}"; BUILD=1 ;;
    *) echo "Unbekannte Option: $a"; exit 1 ;;
  esac
  PASS_ARGS+=("$a")
done
# Ohne Modus: bauen (so ruft auch release-build.yml in GitHub Actions das Skript auf: --no-git --skip-smoke).
[ "$BUILD" = 0 ] && [ "$PUBLISH" = 0 ] && BUILD=1
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "Ungültige Version (erwartet x.y.z): $V"; exit 1; }
if [ "${GITHUB_ACTIONS:-}" = true ]; then
  # CI hat keinen lokalen Cache der optionalen großen Pakete und lädt nichts: sauber auslassen (kein Fehler).
  echo "Hinweis: GitHub Actions – Sprachpaket (#368), llama.cpp (#404), stable-diffusion.cpp (#483) und CUDA-Paket (#482) werden ausgelassen (Cache nur auf dem Build-Rechner); es entstehen nur Setup.exe und das kleine ZIP."
  SKIP_LANGPACK=1; SKIP_LLAMACPP=1; SKIP_SDCPP=1; SKIP_CUDA=1
fi
export SKIP_LANGPACK SKIP_LLAMACPP SKIP_SDCPP SKIP_CUDA
# W6: Ein Release braucht die fünf Windows-Dateien aus einem vollständigen Build – nie einen Probe-Build ohne die großen Pakete.
if [ "$PUBLISH" = 1 ] && { [ "$SKIP_LANGPACK" = 1 ] || [ "$SKIP_LLAMACPP" = 1 ] || [ "$SKIP_SDCPP" = 1 ] || [ "$SKIP_CUDA" = 1 ]; }; then
  echo "--publish geht nicht mit --no-langpack/--no-llamacpp/--no-sdcpp/--no-cuda (bzw. SKIP_LANGPACK/SKIP_LLAMACPP/SKIP_SDCPP/SKIP_CUDA/GitHub Actions): ein Release braucht alle Windows-Dateien und Komponenten"; exit 1
fi
[ "$PUBLISH" = 1 ] && [ "$NOGIT" = 1 ] && { echo "--publish und --no-git passen nicht zusammen"; exit 1; }
if [ -n "$UNTIL" ]; then
  case " tests build smoke langpack llamacpp sdcpp cudapack installers package defender sizes updatetest sums " in *" $UNTIL "*) ;; *) echo "--until=$UNTIL: unbekannter Schritt (tests build smoke langpack llamacpp sdcpp cudapack installers package defender sizes updatetest sums)"; exit 1 ;; esac
  [ "$PUBLISH" = 1 ] && { echo "--until und --publish passen nicht zusammen (erst alle Schritte, dann tools/release/7-publish.sh)"; exit 1; }
fi

if [ "$BUILD" = 1 ] && [ "$PUBLISH" = 1 ]; then MODE=build+publish; elif [ "$BUILD" = 1 ]; then MODE=build; else MODE=publish; fi
REL_DIR="dist/release-$V"; STATE="$REL_DIR/state.json"; LOG="$REL_DIR/release.log"; RESULT="$REL_DIR/result"; LOCK="$REL_DIR/lock"
mkdir -p "$REL_DIR"

# --detach: denselben Aufruf (ohne --detach) losgelöst starten. Die Umgebung (CARGO_TARGET_DIR, PANELDECK_TEST_ROOT, CARGO_CMD …)
# erbt der neue Prozess; ausgeführt wird ein kleines Startskript, damit keine Argumente durch PowerShell gequotet werden müssen.
if [ "$DETACH" = 1 ]; then
  L="$REL_DIR/detached.sh"
  { echo '#!/bin/bash'; printf 'cd %q || exit 1\n' "$PWD"; printf 'exec bash tools/release.sh %q' "$V"; printf ' %q' ${PASS_ARGS[@]+"${PASS_ARGS[@]}"}; echo; } > "$L"
  printf 'starting %s\n' "$(date '+%Y-%m-%d %H:%M:%S')" > "$RESULT"
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      # Eigenes Konsolenfenster (minimiert): die Ausgabe hängt an keiner Pipe der aufrufenden Sitzung, der Lauf überlebt deren Ende.
      BASH_W="$(cygpath -w "$(command -v bash)")"; L_W="$(cygpath -aw "$L")"
      PID="$(powershell.exe -NoProfile -Command "(Start-Process -FilePath '$BASH_W' -ArgumentList '\"$L_W\"' -WindowStyle Minimized -PassThru).Id" | tr -d '\r')"
      ;;
    *)
      if command -v setsid >/dev/null 2>&1; then nohup setsid bash "$L" >/dev/null 2>&1 < /dev/null & else nohup bash "$L" >/dev/null 2>&1 < /dev/null & fi
      PID=$!
      ;;
  esac
  echo "Release-Lauf $V losgelöst gestartet (Prozess $PID): tools/release.sh $V ${PASS_ARGS[*]-}"
  echo "  Protokoll: $LOG   (tail -f $LOG)"
  echo "  Ergebnis:  $RESULT   („ok …“ bzw. „failed …“ am Ende)"
  exit 0
fi

LOCK_NOTE=""
# Sperre: nie zwei Läufe derselben Version gleichzeitig (ein „gestoppter“ Lauf kann im Hintergrund weiterlaufen).
if ! mkdir "$LOCK" 2>/dev/null; then
  OLD_PID="$(cat "$LOCK/pid" 2>/dev/null || true)"
  if [ -n "$OLD_PID" ] && kill -0 "$OLD_PID" 2>/dev/null; then
    echo "Ein Release-Lauf für $V läuft schon (Prozess $OLD_PID, Sperre $LOCK) – Protokoll: $LOG"; exit 1
  fi
  LOCK_NOTE="Hinweis: verwaiste Sperre $LOCK (Prozess ${OLD_PID:-?} läuft nicht mehr, z. B. abgebrochene Sitzung) entfernt"
  rm -rf "$LOCK"; mkdir "$LOCK"
fi
echo "$$" > "$LOCK/pid"
CUR_STAGE="Vorprüfungen"
on_exit() {
  local rc=$?
  if [ "$rc" = 0 ]; then
    printf 'ok %s %s\n' "$MODE" "$(date '+%Y-%m-%d %H:%M:%S')" > "$RESULT"
  else
    printf 'failed %s exit %s (Stufe: %s) %s\n' "$MODE" "$rc" "$CUR_STAGE" "$(date '+%Y-%m-%d %H:%M:%S')" > "$RESULT"
    echo "== Abbruch in Stufe „$CUR_STAGE“ (Exit $rc). Erneuter Aufruf setzt nach der letzten fertigen Stufe fort."
  fi
  rm -rf "$LOCK"
}
trap on_exit EXIT
# Abbruch per kill/Strg+C: mit Exit-Code enden, damit on_exit „failed“ statt „ok“ schreibt.
trap 'exit 143' TERM
trap 'exit 130' INT
# Robust gegen das Ende der aufrufenden Shell: SIGHUP ignorieren (erben auch alle Kindprozesse), alles zusätzlich ins Protokoll.
# tee -p (GNU): bricht die Pipe zur aufrufenden Sitzung ab, schreibt tee weiter ins Protokoll – der Lauf stirbt nicht an SIGPIPE.
trap '' HUP
if tee -p /dev/null < /dev/null >/dev/null 2>&1; then exec > >(tee -a -p "$LOG") 2>&1; else exec > >(tee -a "$LOG") 2>&1; fi
printf 'running %s pid %s %s\n' "$MODE" "$$" "$(date '+%Y-%m-%d %H:%M:%S')" > "$RESULT"
echo
echo "######## $(date '+%Y-%m-%d %H:%M:%S') tools/release.sh $V ${PASS_ARGS[*]-} (Modus $MODE, Prozess $$)"
[ -z "$LOCK_NOTE" ] || echo "$LOCK_NOTE"

source tools/common.sh
[ "$PUBLISH" = 1 ] && [ -z "$GH" ] && { echo "gh (GitHub CLI) nicht gefunden: winget install GitHub.cli"; exit 1; }

st() { PYTHONUTF8=1 "$PY" tools/release_state.py "$@"; }
SMOKE_PID=""
# Auf den Smoke-Test im Hintergrund warten und sein Ergebnis auswerten (Abbruch bei Fehlschlag).
smoke_wait() {
  [ -n "$SMOKE_PID" ] || return 0
  local pid="$SMOKE_PID" rc
  SMOKE_PID=""
  echo "   warte auf den Smoke-Test im Hintergrund …"
  wait "$pid" || true
  rc="$(cat "$REL_DIR/smoke.rc" 2>/dev/null || echo 99)"
  grep -E "^Ergebnis:" "$REL_DIR/smoke.log" || true
  if [ "$rc" != 0 ]; then
    echo "Smoke-Test fehlgeschlagen (Exit $rc) – Protokoll: $REL_DIR/smoke.log"; tail -40 "$REL_DIR/smoke.log"; CUR_STAGE=smoke; exit 1
  fi
  echo "   Smoke-Test bestanden"
}
stage() {
  # --until=<schritt>: nach diesem Schritt sauber aufhören (einzelne Schritte, tools/release/*.sh). Fertige frühere Schritte
  # werden über state.json übersprungen, ein Schritt kostet also nur seine eigene Arbeit.
  if [ -n "$UNTIL" ] && [ "${CUR_STAGE:-}" = "$UNTIL" ]; then
    smoke_wait
    echo; echo "== Schritt „$UNTIL“ fertig – Stand: python tools/release_state.py show $STATE"; exit 0
  fi
  CUR_STAGE="$1"; echo; echo "== [$(date '+%H:%M:%S')] $1${2:+ – $2}"
}
cargo_() { if [ -n "${CARGO_CMD:-}" ]; then $CARGO_CMD "$@"; else cargo "$@"; fi; }

# ------------------------------------------------------------------------------------------------------------ Vorprüfungen
stage "Vorprüfungen"
BRANCH_WANT="release/${V%.*}"
if [ "$NOGIT" = 0 ]; then
  BRANCH="$(git symbolic-ref --short -q HEAD || true)"
  [ "$BRANCH" = "$BRANCH_WANT" ] || { echo "Releases entstehen nur auf $BRANCH_WANT (aktuell: ${BRANCH:-detached HEAD})"; exit 1; }
  [ -z "$(git status --porcelain)" ] || { echo "Arbeitsbaum nicht sauber – alles muss per Pull Request in $BRANCH_WANT gelandet sein"; git status --short; exit 1; }
  git fetch -q origin "$BRANCH_WANT" "+refs/tags/*:refs/tags/*" 2>/dev/null || git fetch -q origin "$BRANCH_WANT"
  [ "$(git rev-parse HEAD)" = "$(git rev-parse "origin/$BRANCH_WANT")" ] || { echo "Lokaler Stand ≠ origin/$BRANCH_WANT (git pull --ff-only bzw. ungemergte Änderungen)"; exit 1; }
  # Ein Tag gibt es erst ab --publish. Zeigt es auf genau diesen Commit, war ein --publish schon angelaufen (Fortsetzen);
  # auf einen anderen Commit: veröffentlichte Versionen werden nie verändert.
  if git rev-parse -q --verify "refs/tags/v$V" >/dev/null; then
    [ "$(git rev-parse "v$V^{commit}")" = "$(git rev-parse HEAD)" ] || { echo "Tag v$V existiert schon auf einem anderen Commit – veröffentlichte Versionen werden nie verändert (nächste PATCH-Version nehmen)"; exit 1; }
    echo "Hinweis: Tag v$V existiert schon auf genau diesem Commit (ein früheres --publish) – wird wiederverwendet"
  fi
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

# Kennung des Quellstands: der Commit; im Probelauf (--no-git) mit Änderungen zusätzlich ein Hash über Diff und neue Dateien.
SRC_ID="$(git rev-parse HEAD)"
if [ "$NOGIT" = 1 ] && [ -n "$(git status --porcelain)" ]; then
  SRC_ID="$SRC_ID+dirty-$({ git diff HEAD --binary; git ls-files -o --exclude-standard -z | xargs -0 -r sha256sum; } | sha256sum | cut -c1-16)"
fi
# Optionen, die den Inhalt der Release-Dateien ändern (die anderen ändern nur, welche Prüfungen gelaufen sind)
OPT_ID="langpack=$([ "$SKIP_LANGPACK" = 1 ] && echo no || echo yes) llamacpp=$([ "$SKIP_LLAMACPP" = 1 ] && echo no || echo yes) sdcpp=$([ "$SKIP_SDCPP" = 1 ] && echo no || echo yes) cuda=$([ "$SKIP_CUDA" = 1 ] && echo no || echo yes)"

# Früher Start der Linux-/macOS-Pakete (auf release/x.y, nicht in CI): release-build.yml per workflow_dispatch auf genau diesem
# Commit von release/x.y, damit die CI-Builds (macOS ca. 19 min, ohne Cache) parallel zum lokalen Teil laufen und zum --publish
# fertig sind. Der Lauf veröffentlicht nichts; das Tag wird erst von --publish nach allen lokalen Prüfungen gepusht.
# Herkunftsnachweis dieser Pakete: gleicher Workflow, Ref release/x.y und genau der Commit des Tags (--source-digest).
# Ein zweiter Aufruf (Fortsetzen, --publish) startet NICHT erneut: Gibt es für denselben Commit auf release/x.y schon einen
# laufenden oder erfolgreichen workflow_dispatch-Lauf, wird er wiederverwendet. Ein neuer Start würde über die Concurrency von
# release-build.yml (eine Warteschlange je Commit) einen wartenden Lauf abbrechen – ein so abgebrochener Lauf hat keine Jobs.
# build_runs <sha>: Läufe von release-build.yml für genau diesen Commit, neueste zuerst, als „<id> <ereignis>“ (laufend/wartend
# oder erfolgreich; nur Läufe auf release/x.y (workflow_dispatch) bzw. auf dem Tag v<V> (push)).
build_runs() {
  local sha="$1"
  "$GH" run list --workflow release-build.yml --limit 30 --json databaseId,headSha,headBranch,event,status,conclusion \
    --jq ".[] | select(.headSha==\"$sha\") | select((.event==\"workflow_dispatch\" and .headBranch==\"$BRANCH_WANT\") or (.event==\"push\" and .headBranch==\"v$V\")) | select(.status!=\"completed\" or .conclusion==\"success\") | \"\\(.databaseId) \\(.event)\"" 2>/dev/null || true
}
EARLY_SHA=""; EARLY_RUN=""
early_ci() {
  EARLY_SHA="$(git rev-parse HEAD)"
  local since
  since="$(date -u -d '-2 min' +%Y-%m-%dT%H:%M:%SZ 2>/dev/null || date -u +%Y-%m-%dT%H:%M:%SZ)"
  EARLY_RUN="$(build_runs "$EARLY_SHA" | awk '$2=="workflow_dispatch"{print $1; exit}')"
  if [ -n "$EARLY_RUN" ]; then
    echo "Linux-/macOS-Pakete: vorhandenen Lauf $EARLY_RUN für Commit $EARLY_SHA wiederverwenden (kein neuer Start)"
  elif "$GH" workflow run release-build.yml --ref "$BRANCH_WANT" >/dev/null 2>&1; then
    for _ in $(seq 1 24); do
      EARLY_RUN="$("$GH" run list --workflow release-build.yml --event workflow_dispatch --limit 10 --json databaseId,headSha,createdAt \
        --jq ".[] | select(.headSha==\"$EARLY_SHA\" and .createdAt >= \"$since\") | .databaseId" | head -1)"
      [ -n "$EARLY_RUN" ] && break
      sleep 5
    done
  fi
  if [ -n "$EARLY_RUN" ]; then
    echo "Linux-/macOS-Pakete früh gestartet bzw. vorhanden (Lauf $EARLY_RUN, Commit $EARLY_SHA)"
  else
    echo "Hinweis: früher Start der Linux-/macOS-Pakete nicht möglich – sie werden spätestens nach dem Push des Tags gebaut"
  fi
}
# --build auf release/x.y startet sie gleich hier; --publish allein erst nach der Prüfung des Builds (do_publish).
if [ "$BUILD" = 1 ] && [ "$NOGIT" = 0 ] && [ "${GITHUB_ACTIONS:-}" != true ] && [ -n "$GH" ]; then
  early_ci
fi

# Defender: Exit-Code einer Prüfung auswerten (0 sauber, 1 Treffer, 3 nicht möglich); setzt DEF_STATUS (clean · ignored ·
# unavailable). Treffer: Abbruch (außer --ignore-defender). Nicht möglich: mit --publish Abbruch (G7; Freigabe nur per
# --ignore-defender), sonst deutliche Warnung – festgehalten, --publish lehnt den Build dann ab. G15: jeder andere Code
# (4 = Fehler im Prüfskript bzw. in langpack.py/llamacpp.py, Traceback, Datei fehlt) ist kein Treffer, sondern ein Fehler –
# immer Abbruch, auch mit --ignore-defender (sonst ginge ungeprüft etwas hinaus).
DEF_STATUS=""
defender_rc() {
  local rc="$1" what="$2"
  DEF_STATUS=clean
  if [ "$rc" != 0 ] && [ "$rc" != 1 ] && [ "$rc" != 3 ]; then
    echo "Defender-Prüfung gescheitert (Exit $rc, $what): Fehler im Prüfskript, kein Treffer – Release angehalten (auch mit --ignore-defender)."; exit 1
  fi
  if [ "$rc" = 1 ]; then
    if [ "$IGNORE_DEFENDER" = 1 ]; then
      echo "WARNUNG: Defender meldet einen Treffer ($what) – weiter wegen --ignore-defender."
      DEF_STATUS=ignored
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
    DEF_STATUS=unavailable
  fi
}
# Defender-Prüfung der übergebenen Dateien (Windows; Kopien unter %TEMP%, außerhalb der Ausnahme E:\paneldeck-test).
defender_scan() {
  local rc
  set +e
  powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/defender-scan.ps1 "$@"
  rc=$?
  set -e
  defender_rc "$rc" "$(for f in "$@"; do basename "$f"; done | tr '\n' ' ')"
}
# Beliebigen Prüfbefehl (z. B. langpack.py scan) ausführen und seinen Exit-Code wie oben auswerten.
defender_run() {
  local what="$1"; shift
  local rc
  set +e
  "$@"
  rc=$?
  set -e
  defender_rc "$rc" "$what"
}
worst() { # worst <status>…: clean < unavailable < ignored
  local s r=clean
  for s in "$@"; do
    case "$s" in ignored) r=ignored ;; unavailable) [ "$r" = ignored ] || r=unavailable ;; esac
  done
  echo "$r"
}

# ------------------------------------------------------------------------------------------------------------ Build
# Stufen in fester Reihenfolge. Erzeugende Stufen (build, langpack, llamacpp, sdcpp, cudapack, installers, package, sums): ändert sich ihre
# Ausgabe gegenüber dem festgehaltenen Stand, laufen alle späteren Stufen neu (RERUN=1, ihre Einträge werden vergessen). Prüfstufen
# (tests, defender, smoke, updatetest) ändern nichts.
STAGES=(tests build smoke langpack llamacpp sdcpp cudapack installers package defender updatetest sums)
RERUN=0
# valid <stufe>: festgehaltener Status, solange in diesem Lauf keine frühere Stufe eine neue Ausgabe erzeugt hat
valid() { [ "$RERUN" = 0 ] || return 0; st status "$STATE" "$1"; }
drop_after() {
  local s found=0 later=()
  for s in "${STAGES[@]}"; do
    [ "$found" = 1 ] && later+=("$s")
    [ "$s" = "$1" ] && found=1
  done
  [ ${#later[@]} = 0 ] || st drop "$STATE" "${later[@]}"
}
# produced <stufe> <datei|@name=wert>…: Ausgabe festhalten; neu/anders → alle späteren Stufen neu
produced() {
  local s="$1"; shift
  if [ "$(st done "$STATE" "$s" done "$@")" = changed ]; then RERUN=1; drop_after "$s"; fi
}
checked() { st done "$STATE" "$1" "$2" >/dev/null; }
skip_msg() { echo "   fertig aus einem früheren Lauf ($1) – übersprungen"; }

# Eingabe-Schlüssel einer Komponente: SHA-256 über die sortierten Zeilen „<sha256>  <pfad>“ aller Eingabedateien.
input_key() {
  local f
  { for f in "$@"; do if [ -d "$f" ]; then find "$f" -type f; else echo "$f"; fi; done; } | LC_ALL=C sort | while read -r f; do
    printf '%s  %s\n' "$(sha256sum < "$f" | cut -c1-64)" "$f"
  done | sha256sum | cut -c1-64
}
if [ -n "${PANELDECK_RELEASE_CACHE:-}" ]; then RCACHE="$PANELDECK_RELEASE_CACHE"
elif [ "$IS_WIN" = 1 ] && [ -d /e/paneldeck-test ]; then RCACHE=/e/paneldeck-test/release-cache   # in der Defender-Ausnahme
elif [ "$IS_WIN" = 1 ]; then RCACHE=dist/release-cache
else RCACHE="${XDG_CACHE_HOME:-$HOME/.cache}/paneldeck-release"; fi

# Komponente prüfen (vor jedem Einbau aus dem Cache): Inhalts-Hash nachrechnen, Marker, Lizenztexte.
verify_component() { # verify_component <langpack|llamacpp|sdcpp> <ordner> <hash>
  local tool="tools/$1.py" dir="$2" want="$3" got
  [ -d "$dir" ] && [[ "$want" =~ ^[0-9a-f]{64}$ ]] || return 1
  got="$(PYTHONUTF8=1 "$PY" "$tool" content-hash "$dir")" || return 1
  [ "$got" = "$want" ] || { echo "   $dir: Inhalts-Hash $got ≠ festgehaltener $want"; return 1; }
  [ "$(cat "$dir/.content-sha256" 2>/dev/null)" = "$want" ] || { echo "   $dir: Marker .content-sha256 fehlt oder passt nicht"; return 1; }
  PYTHONUTF8=1 "$PY" "$tool" licenses "$dir" --check >/dev/null || return 1
}

# Sprachpaket (#368): Werkzeuge gepinnt in tools/langpack.json, geladen nur hier auf dem Build-Rechner in den Cache
# (PANELDECK_LANGPACK_CACHE), vor dem Ausführen von Defender geprüft; die App selbst lädt nie etwas.
# Das Paket enthält nur fremde Werkzeuge (paneldeck-ls liegt neben paneldeck.exe) und hängt nicht von der Programmversion ab:
# gleiche Eingaben = gleicher Inhalts-Hash. Deshalb fertig gebaut und geprüft im Komponenten-Cache <RCACHE>/lp-<schlüssel>/
# (kurzer Schlüssel: Pfadlänge, H14), component.json = Inhalts-Hash, voller Eingabe-Schlüssel, Defender-Ergebnis.
# Setzt PACK_DIR, PACK_HASH, PACK_DEF.
langpack_component() {
  local key dir s1 s2
  key="$(input_key tools/langpack.json tools/langpack.py tools/langpack-locks tools/langpack-extra)"
  dir="$RCACHE/lp-${key:0:16}"; PACK_DIR="$dir/langpack"; PACK_HASH=""; PACK_DEF=""
  if [ -f "$dir/component.json" ] && [ "$(st json-get "$dir/component.json" input_key)" = "$key" ]; then
    PACK_HASH="$(st json-get "$dir/component.json" content_sha256)"
    echo "Sprachpaket aus dem Komponenten-Cache: $dir (gebaut für $(st json-get "$dir/component.json" built_for), Inhalts-Hash $PACK_HASH) – Hash wird nachgerechnet"
    if verify_component langpack "$PACK_DIR" "$PACK_HASH"; then
      PACK_DEF="$(st json-get "$dir/component.json" defender)"
    else
      echo "   Cache-Eintrag passt nicht mehr – Sprachpaket wird neu gebaut"; PACK_HASH=""
    fi
  fi
  if [ -z "$PACK_HASH" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    PYTHONUTF8=1 "$PY" tools/langpack.py fetch --locked
    # Archive als Kopien außerhalb der Defender-Ausnahme prüfen, bevor node.exe/npm daraus laufen (W5)
    defender_run "Archive des Sprachpakets" env PYTHONUTF8=1 "$PY" tools/langpack.py scan; s1="$DEF_STATUS"
    PYTHONUTF8=1 "$PY" tools/langpack.py build "$dir" --version "$V"
    PYTHONUTF8=1 "$PY" tools/langpack.py licenses "$PACK_DIR" --check
    # fertiges Paket samt npm-Abhängigkeiten (aus den Lockfiles) gepackt prüfen (W5)
    defender_run "fertiges Sprachpaket" env PYTHONUTF8=1 "$PY" tools/langpack.py scan-pack "$PACK_DIR"; s2="$DEF_STATUS"
    # Inhalts-Hash: Fehler brechen ab (G6), und der Marker steht im Paket, BEVOR Full-Installer und Full-ZIP entstehen
    # (G8: ein Paket aus dem Full-Installer/Full-ZIP lädt beim ersten Update nicht neu). Der Marker selbst zählt nicht zum Hash.
    PACK_HASH="$(PYTHONUTF8=1 "$PY" tools/langpack.py content-hash "$PACK_DIR")" || { echo "Inhalts-Hash des Sprachpakets fehlgeschlagen"; exit 1; }
    [[ "$PACK_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash des Sprachpakets ungültig: '$PACK_HASH'"; exit 1; }
    printf '%s' "$PACK_HASH" > "$PACK_DIR/.content-sha256"
    PACK_DEF="$(worst "$s1" "$s2")"
    # component.json zuletzt: erst damit gilt der Eintrag als fertig (ein Absturz davor baut beim nächsten Lauf neu)
    st json-write "$dir/component.json" "content_sha256=$PACK_HASH" "input_key=$key" "built_for=$V" "built_at=$(date '+%Y-%m-%dT%H:%M:%S')" "defender=$PACK_DEF"
  elif [ "$PACK_DEF" != clean ]; then
    # nicht sauber geprüft (Treffer übergangen oder Prüfung nicht möglich): nur die Prüfungen wiederholen, nicht neu bauen
    echo "   Defender-Ergebnis des Cache-Eintrags: ${PACK_DEF:-keins} – Prüfung wird wiederholt"
    PYTHONUTF8=1 "$PY" tools/langpack.py fetch --locked
    defender_run "Archive des Sprachpakets" env PYTHONUTF8=1 "$PY" tools/langpack.py scan; s1="$DEF_STATUS"
    defender_run "fertiges Sprachpaket" env PYTHONUTF8=1 "$PY" tools/langpack.py scan-pack "$PACK_DIR"; s2="$DEF_STATUS"
    PACK_DEF="$(worst "$s1" "$s2")"
    st json-write "$dir/component.json" "content_sha256=$PACK_HASH" "input_key=$key" "built_for=$(st json-get "$dir/component.json" built_for)" "built_at=$(st json-get "$dir/component.json" built_at)" "defender=$PACK_DEF"
  else
    echo "   unverändert und sauber geprüft – nicht neu gebaut, nicht neu geprüft"
  fi
  echo "Sprachpaket: Inhalts-Hash $PACK_HASH (Defender: $PACK_DEF)"
}
# llama.cpp (#404): CPU- und Vulkan-Build eines gepinnten Builds (tools/llamacpp.json), geladen nur hier auf dem Build-Rechner in
# den Cache (PANELDECK_LLAMACPP_CACHE), gegen sha256 und GitHub-Digest geprüft und vor dem ersten Ausführen von Defender
# geprüft; die App selbst lädt nie etwas. Fehlt eine Lizenz, bricht `licenses --check` ab. Wie das Sprachpaket fertig im
# Komponenten-Cache <RCACHE>/ll-<schlüssel>/. Setzt LLAMA_DIR, LLAMA_HASH, LLAMA_DEF.
llamacpp_component() {
  local key dir s1
  key="$(input_key tools/llamacpp.json tools/llamacpp.py tools/license-extra/llamacpp)"
  dir="$RCACHE/ll-${key:0:16}"; LLAMA_DIR="$dir/llamacpp"; LLAMA_HASH=""; LLAMA_DEF=""
  if [ -f "$dir/component.json" ] && [ "$(st json-get "$dir/component.json" input_key)" = "$key" ]; then
    LLAMA_HASH="$(st json-get "$dir/component.json" content_sha256)"
    echo "llama.cpp aus dem Komponenten-Cache: $dir (gebaut für $(st json-get "$dir/component.json" built_for), Inhalts-Hash $LLAMA_HASH) – Hash wird nachgerechnet"
    if verify_component llamacpp "$LLAMA_DIR" "$LLAMA_HASH"; then
      LLAMA_DEF="$(st json-get "$dir/component.json" defender)"
    else
      echo "   Cache-Eintrag passt nicht mehr – llama.cpp wird neu gebaut"; LLAMA_HASH=""
    fi
  fi
  if [ -z "$LLAMA_HASH" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    PYTHONUTF8=1 "$PY" tools/llamacpp.py fetch --locked
    # Archive als Kopien außerhalb der Defender-Ausnahme prüfen, bevor etwas daraus läuft (Auswertung wie beim Sprachpaket)
    defender_run "Archive von llama.cpp" env PYTHONUTF8=1 "$PY" tools/llamacpp.py scan; s1="$DEF_STATUS"
    PYTHONUTF8=1 "$PY" tools/llamacpp.py build "$dir" --version "$V"
    PYTHONUTF8=1 "$PY" tools/llamacpp.py licenses "$LLAMA_DIR" --check
    # Inhalts-Hash (#404, ohne die CUDA-Ordner) schon hier, vor dem Tag: ein Fehler bricht ab, bevor ein Tag entsteht (wie G6).
    LLAMA_HASH="$(PYTHONUTF8=1 "$PY" tools/llamacpp.py content-hash "$LLAMA_DIR")" || { echo "Inhalts-Hash von llama.cpp fehlgeschlagen"; exit 1; }
    [[ "$LLAMA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von llama.cpp ungültig: '$LLAMA_HASH'"; exit 1; }
    # G17 (wie G8 beim Paket): Marker in die Komponente, BEVOR Installer und ZIPs entstehen – eine Kopie aus dem ZIP lädt beim
    # ersten Update llama.cpp dann nicht unnötig neu. Der Marker zählt nicht zum Hash; der Installer legt ihn nicht ab.
    printf '%s' "$LLAMA_HASH" > "$LLAMA_DIR/.content-sha256"
    LLAMA_DEF="$s1"
    st json-write "$dir/component.json" "content_sha256=$LLAMA_HASH" "input_key=$key" "built_for=$V" "built_at=$(date '+%Y-%m-%dT%H:%M:%S')" "defender=$LLAMA_DEF"
  elif [ "$LLAMA_DEF" != clean ]; then
    echo "   Defender-Ergebnis des Cache-Eintrags: ${LLAMA_DEF:-keins} – Prüfung wird wiederholt"
    PYTHONUTF8=1 "$PY" tools/llamacpp.py fetch --locked
    defender_run "Archive von llama.cpp" env PYTHONUTF8=1 "$PY" tools/llamacpp.py scan; LLAMA_DEF="$DEF_STATUS"
    st json-write "$dir/component.json" "content_sha256=$LLAMA_HASH" "input_key=$key" "built_for=$(st json-get "$dir/component.json" built_for)" "built_at=$(st json-get "$dir/component.json" built_at)" "defender=$LLAMA_DEF"
  else
    echo "   unverändert und sauber geprüft – nicht neu gebaut, nicht neu geprüft"
  fi
  echo "llama.cpp: Inhalts-Hash $LLAMA_HASH (Defender: $LLAMA_DEF)"
}
# stable-diffusion.cpp (#483, ab 3.10.0): CPU- und Vulkan-Build (sd-server, sd-cli) eines gepinnten Builds (tools/sdcpp.json), geladen nur
# hier in den Cache (PANELDECK_SDCPP_CACHE), gegen sha256 und GitHub-Digest geprüft und vor dem ersten Ausführen (build startet
# sd-server --help) von Defender geprüft; die App lädt nie etwas. Nur im Full-Installer (Komponente, angehakt) und im Full-ZIP
# (paneldeck-<v>/sdcpp/); Lite-Installer und kleines ZIP bleiben ohne. Fertig im Komponenten-Cache <RCACHE>/sd-<schlüssel>/
# (component.json wie oben; tools/llamacpp.py gehört zum Schlüssel, weil sdcpp.py seine Hilfen nutzt). Der Marker .content-sha256
# steht wie bei llama.cpp in der Komponente (zählt nicht zum Hash). Setzt SD_DIR, SD_HASH, SD_DEF.
sdcpp_component() {
  local key dir
  key="$(input_key tools/sdcpp.json tools/sdcpp.py tools/llamacpp.py tools/license-extra/sdcpp)"
  dir="$RCACHE/sd-${key:0:16}"; SD_DIR="$dir/sdcpp"; SD_HASH=""; SD_DEF=""
  if [ -f "$dir/component.json" ] && [ "$(st json-get "$dir/component.json" input_key)" = "$key" ]; then
    SD_HASH="$(st json-get "$dir/component.json" content_sha256)"
    echo "stable-diffusion.cpp aus dem Komponenten-Cache: $dir (gebaut für $(st json-get "$dir/component.json" built_for), Inhalts-Hash $SD_HASH) – Hash wird nachgerechnet"
    if verify_component sdcpp "$SD_DIR" "$SD_HASH"; then
      SD_DEF="$(st json-get "$dir/component.json" defender)"
    else
      echo "   Cache-Eintrag passt nicht mehr – stable-diffusion.cpp wird neu gebaut"; SD_HASH=""
    fi
  fi
  if [ -z "$SD_HASH" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py fetch --locked
    # Archive als Kopien außerhalb der Defender-Ausnahme prüfen, bevor sd-server daraus läuft (Auswertung wie oben, G15)
    defender_run "Archive von stable-diffusion.cpp" env PYTHONUTF8=1 "$PY" tools/sdcpp.py scan; SD_DEF="$DEF_STATUS"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py build "$dir"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py licenses "$SD_DIR" --check
    SD_HASH="$(PYTHONUTF8=1 "$PY" tools/sdcpp.py content-hash "$SD_DIR")" || { echo "Inhalts-Hash von stable-diffusion.cpp fehlgeschlagen"; exit 1; }
    [[ "$SD_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von stable-diffusion.cpp ungültig: '$SD_HASH'"; exit 1; }
    printf '%s' "$SD_HASH" > "$SD_DIR/.content-sha256"
    st json-write "$dir/component.json" "content_sha256=$SD_HASH" "input_key=$key" "built_for=$V" "built_at=$(date '+%Y-%m-%dT%H:%M:%S')" "defender=$SD_DEF"
  elif [ "$SD_DEF" != clean ]; then
    echo "   Defender-Ergebnis des Cache-Eintrags: ${SD_DEF:-keins} – Prüfung wird wiederholt"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py fetch --locked
    defender_run "Archive von stable-diffusion.cpp" env PYTHONUTF8=1 "$PY" tools/sdcpp.py scan; SD_DEF="$DEF_STATUS"
    st json-write "$dir/component.json" "content_sha256=$SD_HASH" "input_key=$key" "built_for=$(st json-get "$dir/component.json" built_for)" "built_at=$(st json-get "$dir/component.json" built_at)" "defender=$SD_DEF"
  else
    echo "   unverändert und sauber geprüft – nicht neu gebaut, nicht neu geprüft"
  fi
  echo "stable-diffusion.cpp: Inhalts-Hash $SD_HASH (Defender: $SD_DEF)"
}
# CUDA-Paket (#482, nur Windows): CUDA-Build von llama.cpp (derselbe gepinnte Build) und nur die Laufzeit-DLLs cudart, cublas,
# cublasLt (tools/cudapack.json, sha256 + GitHub-Digest), geladen nur hier in den Cache (PANELDECK_CUDAPACK_CACHE) und vor dem
# ersten Ausführen (build startet llama-server --version) von Defender geprüft. Zu groß für Full-ZIP/Full-Installer (NSIS: über
# 2 GiB Daten) → eigene Release-Datei paneldeck-<v>-cuda-pack.zip; „CUDA-Paket installieren“ lädt sie auf Klick. Der Inhalt hängt
# nicht von der Programmversion ab (nur das Präfix im ZIP): fertig gebaut und geprüft im Komponenten-Cache <RCACHE>/cp-<schlüssel>/
# (component.json wie oben). Kein Marker im Paket – der Inhalts-Hash steht nur in component.json und state.json.
# Setzt CUDA_DIR, CUDA_HASH, CUDA_DEF.
verify_cudapack() { # verify_cudapack <ordner> <hash>
  local dir="$1" want="$2" got
  [ -d "$dir" ] && [[ "$want" =~ ^[0-9a-f]{64}$ ]] || return 1
  got="$(PYTHONUTF8=1 "$PY" tools/cudapack.py content-hash "$dir")" || return 1
  [ "$got" = "$want" ] || { echo "   $dir: Inhalts-Hash $got ≠ festgehaltener $want"; return 1; }
  PYTHONUTF8=1 "$PY" tools/cudapack.py licenses "$dir" --check >/dev/null || return 1
}
cudapack_component() {
  local key dir
  key="$(input_key tools/cudapack.json tools/cudapack.py tools/llamacpp.json tools/llamacpp.py tools/license-extra/cuda tools/license-extra/llamacpp)"
  dir="$RCACHE/cp-${key:0:16}"; CUDA_DIR="$dir/cuda-pack"; CUDA_HASH=""; CUDA_DEF=""
  if [ -f "$dir/component.json" ] && [ "$(st json-get "$dir/component.json" input_key)" = "$key" ]; then
    CUDA_HASH="$(st json-get "$dir/component.json" content_sha256)"
    echo "CUDA-Paket aus dem Komponenten-Cache: $dir (gebaut für $(st json-get "$dir/component.json" built_for), Inhalts-Hash $CUDA_HASH) – Hash wird nachgerechnet"
    if verify_cudapack "$CUDA_DIR" "$CUDA_HASH"; then
      CUDA_DEF="$(st json-get "$dir/component.json" defender)"
    else
      echo "   Cache-Eintrag passt nicht mehr – CUDA-Paket wird neu gebaut"; CUDA_HASH=""
    fi
  fi
  if [ -z "$CUDA_HASH" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    PYTHONUTF8=1 "$PY" tools/cudapack.py fetch --locked
    defender_run "Archive des CUDA-Pakets" env PYTHONUTF8=1 "$PY" tools/cudapack.py scan; CUDA_DEF="$DEF_STATUS"
    PYTHONUTF8=1 "$PY" tools/cudapack.py build "$dir" --version "$V"
    PYTHONUTF8=1 "$PY" tools/cudapack.py licenses "$CUDA_DIR" --check
    CUDA_HASH="$(PYTHONUTF8=1 "$PY" tools/cudapack.py content-hash "$CUDA_DIR")" || { echo "Inhalts-Hash des CUDA-Pakets fehlgeschlagen"; exit 1; }
    [[ "$CUDA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash des CUDA-Pakets ungültig: '$CUDA_HASH'"; exit 1; }
    st json-write "$dir/component.json" "content_sha256=$CUDA_HASH" "input_key=$key" "built_for=$V" "built_at=$(date '+%Y-%m-%dT%H:%M:%S')" "defender=$CUDA_DEF"
  elif [ "$CUDA_DEF" != clean ]; then
    echo "   Defender-Ergebnis des Cache-Eintrags: ${CUDA_DEF:-keins} – Prüfung wird wiederholt"
    PYTHONUTF8=1 "$PY" tools/cudapack.py fetch --locked
    defender_run "Archive des CUDA-Pakets" env PYTHONUTF8=1 "$PY" tools/cudapack.py scan; CUDA_DEF="$DEF_STATUS"
    st json-write "$dir/component.json" "content_sha256=$CUDA_HASH" "input_key=$key" "built_for=$(st json-get "$dir/component.json" built_for)" "built_at=$(st json-get "$dir/component.json" built_at)" "defender=$CUDA_DEF"
  else
    echo "   unverändert und sauber geprüft – nicht neu gebaut, nicht neu geprüft"
  fi
  echo "CUDA-Paket: Inhalts-Hash $CUDA_HASH (Defender: $CUDA_DEF)"
}
# CUDA-Paket für Bilder (#483, Entscheidung 13; nur Windows): CUDA-Build des gepinnten stable-diffusion.cpp und daneben nur seine
# Laufzeit-DLLs (cudart, cublas, cublasLt aus cudart-sd-bin-win-cu12-x64.zip, CUDA 12.8) – tools/sdcpp.json cuda_pack. Eigene
# Release-Datei paneldeck-<v>-cuda-pack-sd.zip, getrennt vom CUDA-Paket von llama.cpp (jede bleibt unter 2 GiB); „CUDA für Bilder
# installieren“ lädt sie auf Klick nach sdcpp\cuda\. Komponenten-Cache <RCACHE>/cs-<schlüssel>/ wie oben, kein Marker im Paket.
# Setzt SDCUDA_DIR, SDCUDA_HASH, SDCUDA_DEF.
verify_sdcudapack() { # verify_sdcudapack <ordner> <hash>
  local dir="$1" want="$2" got
  [ -d "$dir" ] && [[ "$want" =~ ^[0-9a-f]{64}$ ]] || return 1
  got="$(PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-content-hash "$dir")" || return 1
  [ "$got" = "$want" ] || { echo "   $dir: Inhalts-Hash $got ≠ festgehaltener $want"; return 1; }
  PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-licenses "$dir" --check >/dev/null || return 1
}
sdcudapack_component() {
  local key dir
  key="$(input_key tools/sdcpp.json tools/sdcpp.py tools/llamacpp.py tools/license-extra/sdcpp)"
  dir="$RCACHE/cs-${key:0:16}"; SDCUDA_DIR="$dir/cuda-pack-sd"; SDCUDA_HASH=""; SDCUDA_DEF=""
  if [ -f "$dir/component.json" ] && [ "$(st json-get "$dir/component.json" input_key)" = "$key" ]; then
    SDCUDA_HASH="$(st json-get "$dir/component.json" content_sha256)"
    echo "CUDA-Paket für Bilder aus dem Komponenten-Cache: $dir (gebaut für $(st json-get "$dir/component.json" built_for), Inhalts-Hash $SDCUDA_HASH) – Hash wird nachgerechnet"
    if verify_sdcudapack "$SDCUDA_DIR" "$SDCUDA_HASH"; then
      SDCUDA_DEF="$(st json-get "$dir/component.json" defender)"
    else
      echo "   Cache-Eintrag passt nicht mehr – CUDA-Paket für Bilder wird neu gebaut"; SDCUDA_HASH=""
    fi
  fi
  if [ -z "$SDCUDA_HASH" ]; then
    rm -rf "$dir"; mkdir -p "$dir"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-fetch --locked
    defender_run "Archive des CUDA-Pakets für Bilder" env PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-scan; SDCUDA_DEF="$DEF_STATUS"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-build "$dir" --version "$V"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-licenses "$SDCUDA_DIR" --check
    SDCUDA_HASH="$(PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-content-hash "$SDCUDA_DIR")" || { echo "Inhalts-Hash des CUDA-Pakets für Bilder fehlgeschlagen"; exit 1; }
    [[ "$SDCUDA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash des CUDA-Pakets für Bilder ungültig: '$SDCUDA_HASH'"; exit 1; }
    st json-write "$dir/component.json" "content_sha256=$SDCUDA_HASH" "input_key=$key" "built_for=$V" "built_at=$(date '+%Y-%m-%dT%H:%M:%S')" "defender=$SDCUDA_DEF"
  elif [ "$SDCUDA_DEF" != clean ]; then
    echo "   Defender-Ergebnis des Cache-Eintrags: ${SDCUDA_DEF:-keins} – Prüfung wird wiederholt"
    PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-fetch --locked
    defender_run "Archive des CUDA-Pakets für Bilder" env PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-scan; SDCUDA_DEF="$DEF_STATUS"
    st json-write "$dir/component.json" "content_sha256=$SDCUDA_HASH" "input_key=$key" "built_for=$(st json-get "$dir/component.json" built_for)" "built_at=$(st json-get "$dir/component.json" built_at)" "defender=$SDCUDA_DEF"
  else
    echo "   unverändert und sauber geprüft – nicht neu gebaut, nicht neu geprüft"
  fi
  echo "CUDA-Paket für Bilder: Inhalts-Hash $SDCUDA_HASH (Defender: $SDCUDA_DEF)"
}
# Wurde die Stufe einer Komponente übersprungen, kommen Ordner und Hash aus state.json; bevor eine spätere Stufe sie einbaut,
# wird der Inhalt einmal nachgerechnet.
COMP_VERIFIED=1
need_components() {
  [ "$COMP_VERIFIED" = 1 ] && return 0
  if [ -n "$PACK_DIR" ]; then verify_component langpack "$PACK_DIR" "$PACK_HASH" || { echo "Sprachpaket $PACK_DIR passt nicht mehr zum festgehaltenen Inhalts-Hash – dist/release-$V/state.json löschen und neu bauen"; exit 1; }; fi
  if [ -n "$LLAMA_DIR" ]; then verify_component llamacpp "$LLAMA_DIR" "$LLAMA_HASH" || { echo "llama.cpp $LLAMA_DIR passt nicht mehr zum festgehaltenen Inhalts-Hash – dist/release-$V/state.json löschen und neu bauen"; exit 1; }; fi
  if [ -n "$SD_DIR" ]; then verify_component sdcpp "$SD_DIR" "$SD_HASH" || { echo "stable-diffusion.cpp $SD_DIR passt nicht mehr zum festgehaltenen Inhalts-Hash – dist/release-$V/state.json löschen und neu bauen"; exit 1; }; fi
  if [ -n "$CUDA_DIR" ]; then verify_cudapack "$CUDA_DIR" "$CUDA_HASH" || { echo "CUDA-Paket $CUDA_DIR passt nicht mehr zum festgehaltenen Inhalts-Hash – dist/release-$V/state.json löschen und neu bauen"; exit 1; }; fi
  if [ -n "$SDCUDA_DIR" ]; then verify_sdcudapack "$SDCUDA_DIR" "$SDCUDA_HASH" || { echo "CUDA-Paket für Bilder $SDCUDA_DIR passt nicht mehr zum festgehaltenen Inhalts-Hash – dist/release-$V/state.json löschen und neu bauen"; exit 1; }; fi
  COMP_VERIFIED=1
}

# Größen der Release-Dateien (vor jedem Tag/Push): K1 – Paneldeck bis 3.4.0 lädt beim Selbst-Update höchstens 64 MiB je Datei
# (release::MAX_ASSET der ausgelieferten Versionen); größer heißt: diese Kopien sehen das Update nur als Hinweis und müssen einmal
# von Hand aktualisiert werden (bewusst hingenommen, siehe README/docs Updates) → deutliche Warnung, kein Abbruch.
# H16 – GitHub nimmt höchstens 2 GiB je Release-Datei an: größer → Abbruch, bevor ein Tag entsteht oder gepusht wird.
check_sizes() {
  local f s
  for f in "Paneldeck-Setup-$V.exe" "paneldeck-$V-windows-x64.zip" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip" "paneldeck-$V-cuda-pack-sd.zip"; do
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

SUMS_DIR="dist/sums-$V"
# ab 3.9.0 dazu das CUDA-Paket (#482) als eigene Release-Datei („CUDA-Paket installieren“ lädt sie, geprüft gegen SHA256SUMS.txt),
# ab 3.10.0 das CUDA-Paket für Bilder (#483, „CUDA für Bilder installieren“)
WIN_FILES=("Paneldeck-Setup-$V.exe" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip" "paneldeck-$V-cuda-pack-sd.zip")

# Alle build-test-Läufe der CI für HEAD abgeschlossen und erfolgreich (mindestens einer)?
ci_tests_green() {
  [ -n "$GH" ] || return 1
  local sha
  sha="$(git rev-parse HEAD)"
  ci_green_at "$sha" && return 0
  # Merge-Commit eines PRs (z. B. release-prep → release/x.y): hat er genau den Dateistand des PR-Kopfes (Basis unverändert),
  # gelten dessen grüne CI-Tests – sonst liefen dieselben Tests lokal noch einmal.
  local p2
  p2="$(git rev-parse -q --verify "HEAD^2" 2>/dev/null)" || return 1
  [ "$(git rev-parse "HEAD^{tree}")" = "$(git rev-parse "$p2^{tree}")" ] || return 1
  ci_green_at "$p2" && echo "   (Dateistand identisch mit PR-Kopf ${p2:0:7}, dessen CI-Tests grün sind)"
}
# ci_green_at <sha>: alle build-test-Läufe der CI für genau diesen Commit fertig und grün (mindestens einer erfolgreich).
ci_green_at() {
  local out
  out="$("$GH" api "repos/zibbozz/paneldeck/commits/$1/check-runs?per_page=100" --jq '[.check_runs[] | select(.name|startswith("build-test")) | (.status + ":" + (.conclusion // ""))] | join(" ")' 2>/dev/null)" || return 1
  [ -n "$out" ] || return 1
  for x in $out; do [ "$x" = completed:success ] || [ "$x" = completed:skipped ] || return 1; done
  [[ " $out " == *" completed:success "* ]]
}

do_build() {
  # Fortsetzen oder von vorn: gleicher Quellstand, gleiche Version und gleiche inhaltsrelevante Optionen → fortsetzen.
  if [ -f "$STATE" ] && [ "$(st meta "$STATE" src)" = "$SRC_ID" ] && [ "$(st meta "$STATE" opts)" = "$OPT_ID" ] && [ "$(st meta "$STATE" version)" = "$V" ]; then
    echo "Fortsetzen: Build von $SRC_ID ($OPT_ID) aus $STATE – fertige Stufen mit unveränderten Dateien werden übersprungen"
    st show "$STATE"
  else
    [ -f "$STATE" ] && echo "Anderer Stand als in $STATE ($(st meta "$STATE" src), $(st meta "$STATE" opts)) – Build von vorn"
    # W6: Dateien früherer Läufe dieser Version löschen – nichts aus einem alten Probelauf darf in SHA256SUMS.txt oder ins Release.
    rm -rf "dist/paneldeck-$V.exe" "dist/paneldeck-ls-$V.exe" "dist/shell-$V" "dist/paneldeck-$V.sha256" "dist/Paneldeck-Setup-$V.exe" "dist/Paneldeck-Setup-$V-full.exe" \
      "dist/paneldeck-$V-windows-x64.zip" "dist/paneldeck-$V-windows-x64-full.zip" "dist/langpack-$V" "dist/llamacpp-$V" "dist/sums-$V" \
      "dist/cudapack-$V" "dist/paneldeck-$V-cuda-pack.zip" "dist/paneldeck-$V-cuda-pack-sd.zip" \
      "dist/gh-title-$V.txt" "dist/gh-notes-$V.md" "dist/release-notes-$V.md" "$REL_DIR/publish"
    st init "$STATE" "version=$V" "src=$SRC_ID" "opts=$OPT_ID"
  fi
  st meta-set "$STATE" nogit "$NOGIT"

  stage "Selbsttest Sprachpaket-, sd.cpp- und CUDA-Paket-Skript"
  # Prüfungen des Sprachpaket-Skripts ohne Netz (Inhalts-Hash unabhängig von der Version, Lockfiles, Pfadlängen, sichere Pfade)
  PYTHONUTF8=1 "$PY" tools/langpack.py selftest
  # stable-diffusion.cpp (#483): Pins vollständig und nur aus dem gepinnten Build, Lizenztexte da, Inhalts-Hash Ordner = ZIP
  PYTHONUTF8=1 "$PY" tools/sdcpp.py selftest
  # ebenso das CUDA-Paket (#482): Pins vollständig, gleicher llama.cpp-Build, Aufteilung, Größenentscheidung, Inhalts-Hash
  # (das CUDA-Paket für Bilder prüft schon sdcpp.py selftest: Pins, Laufzeit-DLLs, Treiber, Lizenz, Größe, Inhalts-Hash)
  PYTHONUTF8=1 "$PY" tools/cudapack.py selftest
  # PDF-Engine (#523): Aufbau von tools/pdfium.json, Quellen, Plattformnamen wie in src/pdf/engine.rs
  PYTHONUTF8=1 "$PY" tools/pdfium.py selftest
  fetch_conpty   # dist/conpty/{conpty.dll,OpenConsole.exe} für Tests, Installer und ZIP (geprüft per SHA-256)
  rm -rf dist/pdfium; stage_pdfium windows-x64 dist/pdfium   # dist/pdfium/{pdfium.dll,LICENSE-PDFium.txt} für Installer und ZIP

  stage tests "cargo test"
  local s
  s="$(valid tests)"
  if [ "$s" = passed ] || [ "$s" = ci-passed ]; then skip_msg "bestanden"
  elif [ "$SKIP_TESTS" = 1 ]; then echo "   übersprungen (--skip-tests)"; checked tests skipped
  elif [ "$NOGIT" = 0 ] && [ -z "${RELEASE_LOCAL_TESTS:-}" ] && ci_tests_green; then
    # Entkoppelt: Die CI hat genau diesen Commit auf allen drei Plattformen getestet (build-test) – nicht lokal wiederholen.
    # RELEASE_LOCAL_TESTS=1 erzwingt den lokalen Lauf.
    echo "   CI (build-test) für $(git rev-parse --short HEAD) grün – lokal nicht wiederholt"; checked tests ci-passed
  else
    # Tests auch gegen die ausgelieferte ConPTY (conpty::tests::pty_runs_on_selected_host startet eine Sitzung darauf).
    PANELDECK_TEST_CONPTY_DIR="$(abspath dist/conpty)" cargo_ test --release --quiet  # bricht bei fehlschlagenden Tests ab (set -e)
    checked tests passed
  fi

  stage build "Release-Build, Programmdateien, Pfad- und Feature-Prüfung"
  if [ -n "$(valid build)" ]; then skip_msg "dist/paneldeck-$V.exe, dist/paneldeck-ls-$V.exe"
  else
    cargo_ build --release ${BUILD_ARGS[@]+"${BUILD_ARGS[@]}"} 2>&1 | grep -E "^error|Finished"
    mkdir -p dist
    cp "$EXE_SRC" "dist/paneldeck-$V.exe"
    # Eigener Sprachserver (#368): Grundpaket seit 3.5.0 – liegt in allen vier Windows-Dateien neben paneldeck.exe (W4). H21: aus dem
    # Ordner, in den `cargo build` eben geschrieben hat (EXE_SRC beachtet CARGO_TARGET_DIR); fehlt er oder nennt er nicht diese
    # Version (veraltete Datei), bricht das Release ab.
    local LS_EXE="${EXE_SRC%paneldeck.exe}paneldeck-ls.exe" LS_VER f n
    [ -f "$LS_EXE" ] || { echo "$LS_EXE fehlt nach dem Build (paneldeck-ls gehört zum Grundpaket)"; exit 1; }
    cp "$LS_EXE" "dist/paneldeck-ls-$V.exe"
    if [ "$IS_WIN" = 1 ]; then
      LS_VER="$("dist/paneldeck-ls-$V.exe" --version 2>&1 | tr -d '\r' || true)"
      [ "$LS_VER" = "paneldeck-ls $V" ] || { echo "paneldeck-ls.exe meldet '$LS_VER' statt 'paneldeck-ls $V' – veraltete Datei aus $LS_EXE?"; exit 1; }
    fi
    # Windows-11-Kontextmenü (#525): paneldeck_shell.dll aus demselben Build und das unsignierte Sparse-Paket (makeappx aus dem
    # kostenlosen Windows SDK). Signiert wird erst auf dem Rechner des Nutzers (ctxmenu::win11_pkg) – kein Schlüssel im Download.
    local SHELL_FILES=()
    if [ "$IS_WIN" = 1 ]; then
      local SH_DLL="${EXE_SRC%paneldeck.exe}paneldeck_shell.dll"
      [ -f "$SH_DLL" ] || { echo "$SH_DLL fehlt nach dem Build (paneldeck-shell gehört zum Grundpaket)"; exit 1; }
      rm -rf "dist/shell-$V"
      powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/build-shell-package.ps1 -Version "$V" -Dll "$(abspath "$SH_DLL")" -Out "$(abspath "dist/shell-$V")" \
        || { echo "Sparse-Paket für das Windows-11-Kontextmenü fehlgeschlagen (Windows SDK mit makeappx installiert?)"; exit 1; }
      SHELL_FILES=("dist/shell-$V/paneldeck_shell.dll" "dist/shell-$V/paneldeck-shell.msix")
    fi
    for f in "dist/paneldeck-$V.exe" "dist/paneldeck-ls-$V.exe" ${SHELL_FILES[@]+"${SHELL_FILES[0]}"}; do
      # Statische C-Laufzeit (.cargo/config.toml, tools/common.sh): keine VCRUNTIME140.dll, die vor main() gesucht würde.
      if [ "$IS_WIN" = 1 ] && grep -a -q -i 'vcruntime140' "$f"; then
        echo "$f braucht VCRUNTIME140.dll – die C-Laufzeit muss statisch eingebunden sein (+crt-static)"; exit 1
      fi
      # Keine Pfade/Namen des Build-Rechners und keine Test-Schnittstellen in den Programmdateien aus diesem Repository (G10)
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
    sha256sum "dist/paneldeck-$V.exe" | tee "dist/paneldeck-$V.sha256"
    produced build "dist/paneldeck-$V.exe" "dist/paneldeck-ls-$V.exe" "dist/paneldeck-$V.sha256" ${SHELL_FILES[@]+"${SHELL_FILES[@]}"}
  fi

  # Ende-zu-Ende-Test der gebauten .exe (Windows): startet sie in einem Temp-Ordner und prüft die Agenten-Schnittstelle.
  # PANELDECK_TEST_ROOT (optional): Ordner für die Temp-Ordner beider Tests statt %TEMP% – z. B. ein Ordner mit Defender-Ausnahme,
  # solange unsignierte Builds fälschlich erkannt werden (siehe CLAUDE.md, Defender-Prüfung).
  local ROOT_ARGS_SMOKE=() ROOT_ARGS_UPD=()
  if [ -n "${PANELDECK_TEST_ROOT:-}" ]; then
    mkdir -p "$PANELDECK_TEST_ROOT"
    ROOT_ARGS_SMOKE=(-WorkRoot "$(abspath "$PANELDECK_TEST_ROOT")"); ROOT_ARGS_UPD=(-TempRoot "$(abspath "$PANELDECK_TEST_ROOT")")
  fi
  # Direkt nach dem Build: braucht nur paneldeck.exe und dist/conpty – scheitert er, ist noch kein Paket gebaut und kein Scan gelaufen.
  stage smoke "Smoke-Test (tools/smoke-mcp.ps1)"
  s="$(valid smoke)"
  if [ "$s" = passed ]; then skip_msg "bestanden"
  elif [ "$IS_WIN" != 1 ] || [ "$SKIP_SMOKE" = 1 ]; then echo "   übersprungen (--skip-smoke bzw. nicht Windows)"; checked smoke skipped
  else
    # Wie ausgeliefert: mit der geprüften ConPTY aus dist/conpty, und sie muss genutzt werden.
    # PARALLEL: Läuft im Hintergrund, während Sprachpaket, llama.cpp, Installer, ZIPs und Defender entstehen. Vor dem
    # Update-Test (bzw. beim Ende eines Teilschritts) wartet smoke_wait auf das Ergebnis; ein Fehlschlag bricht dort ab.
    SMOKE_LOG="$REL_DIR/smoke.log"
    echo "   läuft im Hintergrund parallel weiter – Protokoll: $SMOKE_LOG"
    (
      set +e
      powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/smoke-mcp.ps1 -Exe "$(abspath "dist/paneldeck-$V.exe")"         -ConPtyDir "$(abspath dist/conpty)" -ConPty bundled ${ROOT_ARGS_SMOKE[@]+"${ROOT_ARGS_SMOKE[@]}"} > "$SMOKE_LOG" 2>&1
      rc=$?
      [ "$rc" = 0 ] && st done "$STATE" smoke passed >/dev/null
      echo "$rc" > "$REL_DIR/smoke.rc"
    ) &
    SMOKE_PID=$!
    [ "$UNTIL" = smoke ] && smoke_wait
  fi

  stage langpack "Sprachpaket (#368)"
  PACK_DIR=""; PACK_HASH=""; PACK_DEF=""; COMP_VERIFIED=1
  if [ "$IS_WIN" != 1 ] || [ "$SKIP_LANGPACK" = 1 ]; then
    echo "   ausgelassen (SKIP_LANGPACK/--no-langpack bzw. nicht Windows)"
    produced langpack "@hash="
  elif [ -n "$(valid langpack)" ] && [ -n "$(st value "$STATE" langpack hash)" ]; then
    PACK_DIR="$(st value "$STATE" langpack dir)"; PACK_HASH="$(st value "$STATE" langpack hash)"; PACK_DEF="$(st value "$STATE" langpack defender)"
    COMP_VERIFIED=0
    skip_msg "$PACK_DIR, Inhalts-Hash $PACK_HASH"
  else
    langpack_component
    produced langpack "@dir=$PACK_DIR" "@hash=$PACK_HASH" "@defender=$PACK_DEF"
  fi

  stage llamacpp "llama.cpp (#404)"
  LLAMA_DIR=""; LLAMA_HASH=""; LLAMA_DEF=""
  if [ "$IS_WIN" != 1 ] || [ "$SKIP_LLAMACPP" = 1 ]; then
    echo "   ausgelassen (SKIP_LLAMACPP/--no-llamacpp bzw. nicht Windows)"
    produced llamacpp "@hash="
  elif [ -n "$(valid llamacpp)" ] && [ -n "$(st value "$STATE" llamacpp hash)" ]; then
    LLAMA_DIR="$(st value "$STATE" llamacpp dir)"; LLAMA_HASH="$(st value "$STATE" llamacpp hash)"; LLAMA_DEF="$(st value "$STATE" llamacpp defender)"
    COMP_VERIFIED=0
    skip_msg "$LLAMA_DIR, Inhalts-Hash $LLAMA_HASH"
  else
    llamacpp_component
    produced llamacpp "@dir=$LLAMA_DIR" "@hash=$LLAMA_HASH" "@defender=$LLAMA_DEF"
  fi

  stage sdcpp "stable-diffusion.cpp (#483)"
  SD_DIR=""; SD_HASH=""; SD_DEF=""
  if [ "$IS_WIN" != 1 ] || [ "$SKIP_SDCPP" = 1 ]; then
    echo "   ausgelassen (SKIP_SDCPP/--no-sdcpp bzw. nicht Windows)"
    produced sdcpp "@hash="
  elif [ -n "$(valid sdcpp)" ] && [ -n "$(st value "$STATE" sdcpp hash)" ]; then
    SD_DIR="$(st value "$STATE" sdcpp dir)"; SD_HASH="$(st value "$STATE" sdcpp hash)"; SD_DEF="$(st value "$STATE" sdcpp defender)"
    COMP_VERIFIED=0
    skip_msg "$SD_DIR, Inhalts-Hash $SD_HASH"
  else
    sdcpp_component
    produced sdcpp "@dir=$SD_DIR" "@hash=$SD_HASH" "@defender=$SD_DEF"
  fi

  stage cudapack "CUDA-Paket (#482) und CUDA-Paket für Bilder (#483)"
  CUDA_DIR=""; CUDA_HASH=""; CUDA_DEF=""; SDCUDA_DIR=""; SDCUDA_HASH=""; SDCUDA_DEF=""
  if [ "$IS_WIN" != 1 ] || [ "$SKIP_CUDA" = 1 ]; then
    echo "   ausgelassen (SKIP_CUDA/--no-cuda bzw. nicht Windows)"
    rm -f "dist/paneldeck-$V-cuda-pack.zip" "dist/paneldeck-$V-cuda-pack-sd.zip"
    produced cudapack "@hash=" "@sdhash="
  elif [ -n "$(valid cudapack)" ] && [ -n "$(st value "$STATE" cudapack hash)" ] && { [ "$SKIP_SDCPP" = 1 ] || [ -n "$(st value "$STATE" cudapack sdhash)" ]; }; then
    CUDA_DIR="$(st value "$STATE" cudapack dir)"; CUDA_HASH="$(st value "$STATE" cudapack hash)"; CUDA_DEF="$(st value "$STATE" cudapack defender)"
    SDCUDA_DIR="$(st value "$STATE" cudapack sddir)"; SDCUDA_HASH="$(st value "$STATE" cudapack sdhash)"; SDCUDA_DEF="$(st value "$STATE" cudapack sddefender)"
    COMP_VERIFIED=0
    skip_msg "dist/paneldeck-$V-cuda-pack.zip aus $CUDA_DIR, Inhalts-Hash $CUDA_HASH${SDCUDA_HASH:+; dist/paneldeck-$V-cuda-pack-sd.zip aus $SDCUDA_DIR, Inhalts-Hash $SDCUDA_HASH}"
  else
    cudapack_component
    # Release-Datei (Präfix paneldeck-<v>-cuda-pack/, also je Version neu gepackt) und Gegenprobe des Inhalts-Hashes am ZIP
    PYTHONUTF8=1 "$PY" tools/cudapack.py zip "$CUDA_DIR" "dist/paneldeck-$V-cuda-pack.zip" --version "$V"
    local ch
    ch="$(PYTHONUTF8=1 "$PY" tools/cudapack.py zip-content-hash "dist/paneldeck-$V-cuda-pack.zip" "paneldeck-$V-cuda-pack/")" || { echo "Inhalts-Hash des CUDA-ZIPs fehlgeschlagen"; exit 1; }
    [ "$ch" = "$CUDA_HASH" ] || { echo "Inhalts-Hash im CUDA-ZIP ($ch) ≠ CUDA-Paket ($CUDA_HASH)"; exit 1; }
    local cuda_out=("dist/paneldeck-$V-cuda-pack.zip" "@dir=$CUDA_DIR" "@hash=$CUDA_HASH" "@defender=$CUDA_DEF")
    # CUDA-Paket für Bilder (#483): nur mit stable-diffusion.cpp (--no-sdcpp lässt es weg)
    if [ "$SKIP_SDCPP" = 1 ]; then
      echo "   CUDA-Paket für Bilder ausgelassen (SKIP_SDCPP/--no-sdcpp)"
      rm -f "dist/paneldeck-$V-cuda-pack-sd.zip"
      cuda_out+=("@sdhash=")
    else
      sdcudapack_component
      PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-zip "$SDCUDA_DIR" "dist/paneldeck-$V-cuda-pack-sd.zip" --version "$V"
      ch="$(PYTHONUTF8=1 "$PY" tools/sdcpp.py cuda-zip-content-hash "dist/paneldeck-$V-cuda-pack-sd.zip" "paneldeck-$V-cuda-pack-sd/")" || { echo "Inhalts-Hash des CUDA-ZIPs für Bilder fehlgeschlagen"; exit 1; }
      [ "$ch" = "$SDCUDA_HASH" ] || { echo "Inhalts-Hash im CUDA-ZIP für Bilder ($ch) ≠ CUDA-Paket für Bilder ($SDCUDA_HASH)"; exit 1; }
      cuda_out+=("dist/paneldeck-$V-cuda-pack-sd.zip" "@sddir=$SDCUDA_DIR" "@sdhash=$SDCUDA_HASH" "@sddefender=$SDCUDA_DEF")
    fi
    produced cudapack "${cuda_out[@]}"
  fi
  # COMP_VERIFIED=0: mindestens eine Komponente kam ungeprüft aus state.json – need_components rechnet nach, bevor sie eingebaut wird.

  stage installers "Lite- und Full-Installer (NSIS)"
  if [ -n "$(valid installers)" ]; then skip_msg "Installer"
  elif [ -n "$MAKENSIS" ]; then
    need_components
    rm -f "dist/Paneldeck-Setup-$V.exe" "dist/Paneldeck-Setup-$V-full.exe"
    # Zwei Installer (ab 3.5.0): Lite (Paneldeck-Setup-<v>.exe, das Selbst-Update nimmt ihn) mit der Komponente „llama.cpp“
    # (#404, standardmäßig NICHT angehakt) und Full (…-full.exe, -DFULL) mit „llama.cpp“ und „Sprachpaket“ (#368), beide
    # standardmäßig angehakt (abwählbar). Die zweite Lizenzseite einer Komponente erscheint nur, wenn sie angehakt ist. Ohne
    # Caches (GitHub Actions, --no-llamacpp/--no-langpack) fehlen die Komponenten (Probe-Build); Full gibt es nur mit Sprachpaket.
    # Ab 3.10.0 hat Full zusätzlich „stable-diffusion.cpp“ (#483, -DSDCPP, angehakt, abwählbar); Lite hat sie nicht.
    local LITE_DEFS=() FULL_DEFS=() OUT=()
    if [ -n "$LLAMA_DIR" ]; then LITE_DEFS+=(-DLLAMACPP="$(abspath "$LLAMA_DIR")"); fi
    # paneldeck-ls gehört in beide Installer (Hauptkomponente, W4)
    [ -f "dist/paneldeck-ls-$V.exe" ] && LITE_DEFS+=(-DLS_EXE="$(abspath "dist/paneldeck-ls-$V.exe")")
    # PDF-Engine (#523) in beide Installer
    [ -f dist/pdfium/pdfium.dll ] && LITE_DEFS+=(-DPDFIUM_DIR="$(abspath dist/pdfium)")
    # Windows-11-Kontextmenü (#525): DLL + unsigniertes Paket in beide Installer
    [ -f "dist/shell-$V/paneldeck-shell.msix" ] && LITE_DEFS+=(-DSHELL_DIR="$(abspath "dist/shell-$V")")
    "$MAKENSIS" -V1 -DVERSION="$V" -DEXE="$(abspath "dist/paneldeck-$V.exe")" -DCONPTY_DIR="$(abspath dist/conpty)"     ${LITE_DEFS[@]+"${LITE_DEFS[@]}"} -DOUTFILE="$(abspath "dist/Paneldeck-Setup-$V.exe")" installer/paneldeck.nsi
    OUT+=("dist/Paneldeck-Setup-$V.exe")
    if [ -n "$PACK_DIR" ]; then
      if [ -n "$SD_DIR" ]; then FULL_DEFS+=(-DSDCPP="$(abspath "$SD_DIR")"); fi
      "$MAKENSIS" -V1 -DVERSION="$V" -DEXE="$(abspath "dist/paneldeck-$V.exe")" -DCONPTY_DIR="$(abspath dist/conpty)"       ${LITE_DEFS[@]+"${LITE_DEFS[@]}"} ${FULL_DEFS[@]+"${FULL_DEFS[@]}"} -DFULL -DLANGPACK="$(abspath "$PACK_DIR")" -DOUTFILE="$(abspath "dist/Paneldeck-Setup-$V-full.exe")" installer/paneldeck.nsi
      OUT+=("dist/Paneldeck-Setup-$V-full.exe")
    fi
    produced installers "${OUT[@]}"
  else
    echo "Hinweis: makensis nicht gefunden – kein Installer (Windows: winget install NSIS.NSIS)"
    produced installers
  fi

  stage package "beide ZIPs, Release-Texte, Gegenprobe der Inhalts-Hashes"
  if [ -n "$(valid package)" ]; then skip_msg "ZIPs"
  else
    need_components
    # Beide ZIPs vor jedem Tag bauen und prüfen (H15). Das normale ZIP enthält llama.cpp, das Full-ZIP zusätzlich das Sprachpaket
    # und ab 3.10.0 stable-diffusion.cpp (#483); beide paneldeck-ls.exe.
    PACK_DIR="$PACK_DIR" LLAMA_DIR="$LLAMA_DIR" SD_DIR="$SD_DIR" LS_EXE="dist/paneldeck-ls-$V.exe" tools/package.sh "$V"
    local OUT=("dist/paneldeck-$V-windows-x64.zip" "dist/gh-title-$V.txt" "dist/gh-notes-$V.md" "dist/release-notes-$V.md") z h
    # Gegenprobe des Inhalts-Hashes (G6): derselbe Hash über paneldeck-<v>/langpack/ im Full-ZIP (ohne Auspacken), vor dem Tag.
    if [ -n "$PACK_HASH" ]; then
      [ -f "dist/paneldeck-$V-windows-x64-full.zip" ] || { echo "Full-ZIP fehlt trotz Sprachpaket"; exit 1; }
      h="$(PYTHONUTF8=1 "$PY" tools/langpack.py zip-content-hash "dist/paneldeck-$V-windows-x64-full.zip" "paneldeck-$V/langpack/")" || { echo "Inhalts-Hash des Full-ZIPs fehlgeschlagen"; exit 1; }
      [ "$h" = "$PACK_HASH" ] || { echo "Inhalts-Hash im Full-ZIP ($h) ≠ Sprachpaket ($PACK_HASH)"; exit 1; }
      OUT+=("dist/paneldeck-$V-windows-x64-full.zip")
    fi
    # H18: ebenso der Inhalts-Hash von llama.cpp über paneldeck-<v>/llamacpp/ in beiden ZIPs (ohne CUDA-Ordner und Marker) – „llama.cpp
    # installieren“ nimmt immer das ZIP der installierten Version; eine Abweichung wäre für diese Version dauerhaft.
    if [ -n "$LLAMA_HASH" ]; then
      for z in "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip"; do
        if [ "$z" = "paneldeck-$V-windows-x64.zip" ] || [ -n "$PACK_HASH" ]; then
          [ -f "dist/$z" ] || { echo "dist/$z fehlt trotz llama.cpp"; exit 1; }
          h="$(PYTHONUTF8=1 "$PY" tools/llamacpp.py zip-content-hash "dist/$z" "paneldeck-$V/llamacpp/")" || { echo "Inhalts-Hash von llama.cpp in $z fehlgeschlagen"; exit 1; }
          [ "$h" = "$LLAMA_HASH" ] || { echo "Inhalts-Hash von llama.cpp in $z ($h) ≠ Komponente ($LLAMA_HASH)"; exit 1; }
          # der Marker liegt mit drin (G17)
          PYTHONUTF8=1 "$PY" -c "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); sys.exit(0 if z.read(sys.argv[2]).decode() == sys.argv[3] else 1)" "dist/$z" "paneldeck-$V/llamacpp/.content-sha256" "$LLAMA_HASH" \
            || { echo "$z: Marker llamacpp/.content-sha256 fehlt oder passt nicht"; exit 1; }
        fi
      done
    fi
    # Ebenso stable-diffusion.cpp (#483) über paneldeck-<v>/sdcpp/ im Full-ZIP (ohne CUDA-Ordner und Marker), samt Marker; das kleine
    # ZIP enthält es nie.
    if [ -n "$SD_HASH" ] && [ -n "$PACK_HASH" ]; then
      z="paneldeck-$V-windows-x64-full.zip"
      [ -f "dist/$z" ] || { echo "dist/$z fehlt trotz stable-diffusion.cpp"; exit 1; }
      h="$(PYTHONUTF8=1 "$PY" tools/sdcpp.py zip-content-hash "dist/$z" "paneldeck-$V/sdcpp/")" || { echo "Inhalts-Hash von stable-diffusion.cpp in $z fehlgeschlagen"; exit 1; }
      [ "$h" = "$SD_HASH" ] || { echo "Inhalts-Hash von stable-diffusion.cpp in $z ($h) ≠ Komponente ($SD_HASH)"; exit 1; }
      PYTHONUTF8=1 "$PY" -c "import sys,zipfile; z=zipfile.ZipFile(sys.argv[1]); sys.exit(0 if z.read(sys.argv[2]).decode() == sys.argv[3] else 1)" "dist/$z" "paneldeck-$V/sdcpp/.content-sha256" "$SD_HASH" \
        || { echo "$z: Marker sdcpp/.content-sha256 fehlt oder passt nicht"; exit 1; }
    fi
    PYTHONUTF8=1 "$PY" -c "import sys,zipfile; sys.exit(1 if any(n.startswith(sys.argv[2]) for n in zipfile.ZipFile(sys.argv[1]).namelist()) else 0)" "dist/paneldeck-$V-windows-x64.zip" "paneldeck-$V/sdcpp/" \
      || { echo "paneldeck-$V-windows-x64.zip enthält sdcpp/ – stable-diffusion.cpp gehört nur ins Full-ZIP"; exit 1; }
    # Größenentscheidung des CUDA-Pakets (#482): passt CUDA in Full-ZIP (GitHub 2 GiB) und Full-Installer (NSIS 2 GiB Daten)?
    # Paneldeck liefert CUDA als eigenes Paket aus; sagt die Prüfung „embed“, gibt es nur einen Hinweis.
    if [ -n "$CUDA_DIR" ]; then
      local full_for_plan="dist/paneldeck-$V-windows-x64-full.zip" cuda_plan
      [ -f "$full_for_plan" ] || full_for_plan="dist/paneldeck-$V-windows-x64.zip"
      [ -f "dist/paneldeck-$V-cuda-pack.zip" ] || { echo "dist/paneldeck-$V-cuda-pack.zip fehlt trotz CUDA-Paket"; exit 1; }
      cuda_plan="$(PYTHONUTF8=1 "$PY" tools/cudapack.py plan --full-zip "$full_for_plan" --pack-zip "dist/paneldeck-$V-cuda-pack.zip" --cuda-dir "$CUDA_DIR")" \
        || { echo "Größenprüfung des CUDA-Pakets fehlgeschlagen"; exit 1; }
      echo "$cuda_plan"
      if ! grep -qx 'decision: pack' <<<"$cuda_plan"; then
        echo "HINWEIS: CUDA würde in Full-ZIP und Full-Installer passen – ausgeliefert wird trotzdem das eigene CUDA-Paket (Einbetten ist nicht umgesetzt, #482)."
      fi
    fi
    produced package "${OUT[@]}"
  fi

  # Defender-Prüfung auf Fehlalarme (Windows): paneldeck.exe, paneldeck-ls.exe, beide Installer, beide ZIPs und das CUDA-Paket – vor Tag und
  # Veröffentlichung. Einzeln geprüft und je Datei (Name + SHA-256) festgehalten: ein Fortsetzen prüft eine sauber geprüfte,
  # unveränderte Datei nicht erneut (das Full-ZIP braucht allein viele Minuten).
  stage defender "Defender-Prüfung (tools/defender-scan.ps1)"
  if [ "$IS_WIN" = 1 ]; then
    local f h prev all=() worst_s=clean todo=() hashes=() pids=() i rc
    for f in "paneldeck-$V.exe" "paneldeck-ls-$V.exe" "${WIN_FILES[@]}"; do
      [ -f "dist/$f" ] || continue
      h="$(st sha256 "dist/$f")"
      prev="$(st scan "$STATE" "$f" "$h")"
      if [ "$prev" = clean ]; then
        echo "   $f: sauber (früherer Lauf, gleicher SHA-256) – übersprungen"; all+=(clean)
      else
        todo+=("$f"); hashes+=("$h")
      fi
    done
    # PARALLEL: alle noch ungeprüften Dateien gleichzeitig scannen (je ein eigener defender-scan.ps1), Auswertung danach der Reihe nach.
    for i in "${!todo[@]}"; do
      echo "== Defender-Prüfung von ${todo[$i]} (parallel)"
      ( set +e; powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/defender-scan.ps1 "$(abspath "dist/${todo[$i]}")" > "$REL_DIR/defender-$i.log" 2>&1; echo $? > "$REL_DIR/defender-$i.rc" ) &
      pids+=($!)
    done
    for i in "${!todo[@]}"; do
      wait "${pids[$i]}" || true
      cat "$REL_DIR/defender-$i.log"
      rc="$(cat "$REL_DIR/defender-$i.rc" 2>/dev/null || echo 4)"
      defender_rc "$rc" "${todo[$i]}"
      st scan-set "$STATE" "${todo[$i]}" "${hashes[$i]}" "$DEF_STATUS"
      all+=("$DEF_STATUS")
    done
    worst_s="$(worst ${all[@]+"${all[@]}"})"
    checked defender "$worst_s"
  else
    echo "   nur unter Windows"; checked defender unavailable
  fi

  stage sizes "Größen der Release-Dateien"
  check_sizes

  # Update-Test des echten Installers (alte Version -> dieser Installer, ruhender und laufender Hub; Schein-Profil, räumt auf).
  smoke_wait
  stage updatetest "Update-Test (tools/update-test.ps1)"
  s="$(valid updatetest)"
  if [ "$s" = passed ]; then skip_msg "bestanden"
  elif [ "$IS_WIN" != 1 ] || [ "$SKIP_SMOKE" = 1 ] || [ ! -f "dist/Paneldeck-Setup-$V.exe" ]; then echo "   übersprungen (--skip-smoke, kein Installer bzw. nicht Windows)"; checked updatetest skipped
  else
    # mit Full-Installer zusätzlich: stilles Update behält Sprachpaket/llama.cpp, CUDA-Ordner bleibt, Paket in Benutzung bleibt heil
    local FULL_ARGS=()
    [ -f "dist/Paneldeck-Setup-$V-full.exe" ] && FULL_ARGS=(-Full "$(abspath "dist/Paneldeck-Setup-$V-full.exe")")
    [ -f "dist/paneldeck-ls-$V.exe" ] && FULL_ARGS+=(-Ls "$(abspath "dist/paneldeck-ls-$V.exe")")
    # Full mit stable-diffusion.cpp (#483): stilles Update nimmt es nur mit, wenn installiert; Lite fasst sdcpp\ nicht an
    if [ -f "dist/Paneldeck-Setup-$V-full.exe" ] && [ -n "$SD_DIR" ]; then FULL_ARGS+=(-Sd); fi
    # Exit 2 = update-test.ps1 hat VOR jeder Installation abgebrochen, weil Paneldeck auf diesem Rechner wirklich installiert ist
    # (Registry). Installer laufen dann hier nie: Stufe als übersprungen festhalten (deutliche Warnung, --publish nennt es),
    # statt den Build abzubrechen. Jeder andere Fehler bricht ab.
    local urc
    set +e
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File tools/update-test.ps1 -New "$(abspath "dist/Paneldeck-Setup-$V.exe")" -Exe "$(abspath "dist/paneldeck-$V.exe")" ${FULL_ARGS[@]+"${FULL_ARGS[@]}"} ${ROOT_ARGS_UPD[@]+"${ROOT_ARGS_UPD[@]}"}
    urc=$?
    set -e
    if [ "$urc" = 2 ]; then
      echo "##############################################################################################"
      echo "WARNUNG: Update-Test übersprungen – Paneldeck ist auf diesem Rechner wirklich installiert (siehe oben)."
      echo "  Installer laufen hier nie. Den Update-Test auf einem Rechner ohne Installation nachholen"
      echo "  (tools/update-test.ps1 bzw. tools/sandbox-test.ps1); --publish nennt die Lücke."
      echo "##############################################################################################"
      checked updatetest skipped-install
    elif [ "$urc" != 0 ]; then
      echo "Update-Test fehlgeschlagen (Exit $urc)"; exit 1
    else
      checked updatetest passed
    fi
  fi

  # Prüfsummen der Release-Dateien für das Selbst-Update (Paneldeck lädt SHA256SUMS.txt und verwirft Downloads, die nicht passen).
  # Format wie `sha256sum` (`<hex>  <datei>`); der Asset-Name muss genau SHA256SUMS.txt sein, daher ein eigener Ordner je Version.
  # --publish hängt die Zeilen der Linux-/macOS-Pakete an eine Kopie an (dist/release-<v>/publish/), diese Datei bleibt unverändert.
  stage sums "SHA256SUMS.txt"
  if [ -n "$(valid sums)" ]; then skip_msg "$SUMS_DIR/SHA256SUMS.txt"
  else
    mkdir -p "$SUMS_DIR"
    : > "$SUMS_DIR/SHA256SUMS.txt"
    local f
    for f in "Paneldeck-Setup-$V.exe" "paneldeck-$V-windows-x64.zip" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64-full.zip" "paneldeck-$V-cuda-pack.zip" "paneldeck-$V-cuda-pack-sd.zip"; do
      [ -f "dist/$f" ] || continue
      printf '%s  %s\n' "$(sha256sum "dist/$f" | cut -d' ' -f1)" "$f" >> "$SUMS_DIR/SHA256SUMS.txt"
    done
    # Inhalts-Hash des Sprachpakets als Kommentarzeile (nur über die Dateien des Pakets, unabhängig von Zeitstempeln im ZIP): damit lädt das
    # Selbst-Update das Full-ZIP nur, wenn sich das Paket geändert hat (app/update/pack.rs). `sha256sum -c` und ältere Paneldeck-Versionen
    # überspringen eine #-Zeile. Nur der in diesem Build berechnete bzw. nachgerechnete, gegen das Full-ZIP geprüfte Wert (G6/W6).
    if [ -n "$PACK_HASH" ]; then
      [[ "$PACK_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash des Sprachpakets ungültig: '$PACK_HASH'"; exit 1; }
      printf '# paneldeck-langpack-content-sha256 %s\n' "$PACK_HASH" >> "$SUMS_DIR/SHA256SUMS.txt"
    fi
    # Ebenso der Inhalts-Hash der llama.cpp-Komponente (#404, ohne die CUDA-Ordner): „llama.cpp installieren“ prüft das Ausgepackte damit,
    # und das Selbst-Update des portablen ZIPs frischt llama.cpp nur auf, wenn er sich geändert hat (app/update/llama.rs).
    if [ -n "$LLAMA_HASH" ]; then
      [[ "$LLAMA_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von llama.cpp ungültig: '$LLAMA_HASH'"; exit 1; }
      printf '# paneldeck-llamacpp-content-sha256 %s\n' "$LLAMA_HASH" >> "$SUMS_DIR/SHA256SUMS.txt"
    fi
    # Ebenso der Inhalts-Hash von stable-diffusion.cpp (#483, Full-Installer/Full-ZIP; ohne die CUDA-Ordner). Die App liest ihn
    # (noch) nicht; tools/check-release.sh weist damit ab 3.10.0 nach, dass das Full-Paket sd.cpp enthält.
    if [ -n "$SD_HASH" ]; then
      [[ "$SD_HASH" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash von stable-diffusion.cpp ungültig: '$SD_HASH'"; exit 1; }
      printf '# paneldeck-sdcpp-content-sha256 %s\n' "$SD_HASH" >> "$SUMS_DIR/SHA256SUMS.txt"
    fi
    (cd dist && sha256sum -c --quiet "sums-$V/SHA256SUMS.txt") || { echo "SHA256SUMS.txt passt nicht zu den Dateien in dist/"; exit 1; }
    produced sums "$SUMS_DIR/SHA256SUMS.txt"
  fi
  cat "$SUMS_DIR/SHA256SUMS.txt"

  CUR_STAGE="Build fertig"
  echo
  echo "== [$(date '+%H:%M:%S')] Build $V fertig ($SRC_ID):"
  st show "$STATE"
  if [ "$PUBLISH" = 0 ]; then
    if [ "$NOGIT" = 0 ]; then echo "Veröffentlichen (nur auf ausdrücklichen Wunsch des Nutzers): tools/release.sh $V --publish"
    else echo "Probelauf (--no-git): kein Tag, nicht veröffentlichbar."; fi
  fi
}

# ------------------------------------------------------------------------------------------------------------ Veröffentlichen
# Prüft, dass dist/ der vollständige, geprüfte Build genau dieses Commits ist. Setzt PACK_HASH/LLAMA_HASH/SD_HASH.
verify_build() {
  local fail=0 f s h
  bad() { echo "   ✗ $*"; fail=1; }
  [ -f "$STATE" ] || { echo "Kein Build für $V in $STATE – zuerst bauen: tools/release.sh $V --build (dann --publish)"; exit 1; }
  [ "$(st meta "$STATE" version)" = "$V" ] || bad "state.json gehört zu Version $(st meta "$STATE" version)"
  [ "$(st meta "$STATE" src)" = "$SRC_ID" ] || bad "Build stammt von $(st meta "$STATE" src), aktueller Stand ist $SRC_ID (neu bauen)"
  [ "$(st meta "$STATE" opts)" = "langpack=yes llamacpp=yes sdcpp=yes cuda=yes" ] || bad "Build mit ausgelassenen Paketen ($(st meta "$STATE" opts); --no-langpack/--no-llamacpp/--no-sdcpp/--no-cuda) – kein Release"
  [ "$(st meta "$STATE" nogit)" = 0 ] || bad "letzter Build lief mit --no-git (ohne die Release-Prüfungen) – auf $BRANCH_WANT mit --build fertigstellen"
  for s in tests build langpack llamacpp sdcpp cudapack installers package defender smoke updatetest sums; do
    [ -n "$(st recorded "$STATE" "$s")" ] || bad "Stufe $s nicht fertig"
  done
  # jede Datei aller Stufen gegen ihren festgehaltenen SHA-256
  if ! st verify "$STATE" | sed 's/^/   ✗ /'; then fail=1; fi
  for f in "${WIN_FILES[@]}" "paneldeck-ls-$V.exe"; do
    [ -f "dist/$f" ] || bad "dist/$f fehlt – ohne llama.cpp, stable-diffusion.cpp, Sprachpaket, CUDA-Paket und paneldeck-ls kein Release"
  done
  PACK_HASH="$(st value "$STATE" langpack hash)"; LLAMA_HASH="$(st value "$STATE" llamacpp hash)"
  [[ "$PACK_HASH" =~ ^[0-9a-f]{64}$ ]] && [[ "$LLAMA_HASH" =~ ^[0-9a-f]{64}$ ]] || bad "Inhalts-Hash von Sprachpaket oder llama.cpp fehlt"
  [[ "$(st value "$STATE" cudapack hash)" =~ ^[0-9a-f]{64}$ ]] || bad "Inhalts-Hash des CUDA-Pakets fehlt"
  [[ "$(st value "$STATE" cudapack sdhash)" =~ ^[0-9a-f]{64}$ ]] || bad "Inhalts-Hash des CUDA-Pakets für Bilder fehlt"
  SD_HASH="$(st value "$STATE" sdcpp hash)"
  [[ "$SD_HASH" =~ ^[0-9a-f]{64}$ ]] || bad "Inhalts-Hash von stable-diffusion.cpp fehlt"
  grep -qx "# paneldeck-sdcpp-content-sha256 $SD_HASH" "$SUMS_DIR/SHA256SUMS.txt" 2>/dev/null || bad "SHA256SUMS.txt ohne passende Zeile paneldeck-sdcpp-content-sha256"
  grep -q "  paneldeck-$V-cuda-pack.zip\$" "$SUMS_DIR/SHA256SUMS.txt" 2>/dev/null || bad "SHA256SUMS.txt nennt paneldeck-$V-cuda-pack.zip nicht"
  grep -q "  paneldeck-$V-cuda-pack-sd.zip\$" "$SUMS_DIR/SHA256SUMS.txt" 2>/dev/null || bad "SHA256SUMS.txt nennt paneldeck-$V-cuda-pack-sd.zip nicht"
  grep -qx "# paneldeck-langpack-content-sha256 $PACK_HASH" "$SUMS_DIR/SHA256SUMS.txt" 2>/dev/null || bad "SHA256SUMS.txt ohne passende Zeile paneldeck-langpack-content-sha256"
  grep -qx "# paneldeck-llamacpp-content-sha256 $LLAMA_HASH" "$SUMS_DIR/SHA256SUMS.txt" 2>/dev/null || bad "SHA256SUMS.txt ohne passende Zeile paneldeck-llamacpp-content-sha256"
  (cd dist && sha256sum -c --quiet "sums-$V/SHA256SUMS.txt") >/dev/null 2>&1 || bad "SHA256SUMS.txt passt nicht zu den Dateien in dist/"
  # Defender: jede Release-Datei (gleicher SHA-256) und alle Komponenten sauber geprüft – sonst nur mit --ignore-defender
  local defbad=()
  for f in "paneldeck-$V.exe" "paneldeck-ls-$V.exe" "${WIN_FILES[@]}"; do
    [ -f "dist/$f" ] || continue
    h="$(st sha256 "dist/$f")"; s="$(st scan "$STATE" "$f" "$h")"
    [ "$s" = clean ] || defbad+=("$f: ${s:-nicht geprüft}")
  done
  s="$(st value "$STATE" langpack defender)"; [ "$s" = clean ] || defbad+=("Sprachpaket: ${s:-nicht geprüft}")
  s="$(st value "$STATE" llamacpp defender)"; [ "$s" = clean ] || defbad+=("llama.cpp: ${s:-nicht geprüft}")
  s="$(st value "$STATE" sdcpp defender)"; [ "$s" = clean ] || defbad+=("stable-diffusion.cpp: ${s:-nicht geprüft}")
  s="$(st value "$STATE" cudapack defender)"; [ "$s" = clean ] || defbad+=("CUDA-Paket (Archive): ${s:-nicht geprüft}")
  s="$(st value "$STATE" cudapack sddefender)"; [ "$s" = clean ] || defbad+=("CUDA-Paket für Bilder (Archive): ${s:-nicht geprüft}")
  if [ ${#defbad[@]} -gt 0 ]; then
    for s in "${defbad[@]}"; do echo "   Defender: $s"; done
    if [ "$IGNORE_DEFENDER" = 1 ]; then echo "   WARNUNG: Defender nicht überall sauber – weiter wegen --ignore-defender"
    else bad "Defender nicht überall sauber (Treffer übergangen bzw. Prüfung nicht möglich) – neu prüfen (--build) oder nach Rücksprache mit --ignore-defender"; fi
  fi
  [ "$fail" = 0 ] || { echo "Kein gültiger Build zum Veröffentlichen (siehe oben) – tools/release.sh $V --build ausführen (setzt fort bzw. baut neu), dann --publish"; exit 1; }
  # Übersprungene Prüfungen deutlich nennen (erlaubt, aber nie still)
  local skipped=()
  case "$(st recorded "$STATE" tests)" in passed|ci-passed) ;; *) skipped+=("Unit-Tests (--skip-tests)") ;; esac
  [ "$(st recorded "$STATE" smoke)" = passed ] || skipped+=("Smoke-Test (--skip-smoke)")
  case "$(st recorded "$STATE" updatetest)" in
    passed) ;;
    skipped-install) skipped+=("Update-Test (Paneldeck ist auf dem Build-Rechner wirklich installiert)") ;;
    *) skipped+=("Update-Test (--skip-smoke)") ;;
  esac
  if [ ${#skipped[@]} -gt 0 ]; then
    echo "##############################################################################################"
    echo "WARNUNG: Dieser Build wurde OHNE folgende Prüfungen gebaut: ${skipped[*]}"
    echo "  Nachholen ohne Neubau: tools/release.sh $V --build (ohne die Skip-Option)"
    echo "##############################################################################################"
  fi
  echo "Build geprüft: $SRC_ID, alle Stufen fertig, alle SHA-256 gleich, Defender sauber"
  st show "$STATE"
}

do_publish() {
  stage publish-verify "dist/ gegen den festgehaltenen Build prüfen"
  verify_build
  local PUB_DIR="$REL_DIR/publish" PUB_SUMS SHA_TAG RUN SRC_REF
  rm -rf "$PUB_DIR"; mkdir -p "$PUB_DIR"
  PUB_SUMS="$PUB_DIR/SHA256SUMS.txt"
  cp "$SUMS_DIR/SHA256SUMS.txt" "$PUB_SUMS"
  SHA_TAG="$(git rev-parse HEAD)"

  stage publish-ci "Linux-/macOS-Pakete (release-build.yml)"
  [ -n "$EARLY_RUN" ] || early_ci
  RUN=""; SRC_REF="refs/tags/v$V"
  if [ -n "$EARLY_RUN" ] && [ "$EARLY_SHA" = "$SHA_TAG" ]; then
    RUN="$EARLY_RUN"; SRC_REF="refs/heads/$BRANCH_WANT"
    echo "Nehme den früh gestarteten Lauf $RUN (Commit $SHA_TAG)"
  fi
  # Ausweichen, wenn der Lauf abgebrochen wurde (Concurrency) oder ohne den Job endete: ein anderer laufender oder erfolgreicher
  # Lauf von release-build.yml für genau diesen Commit (auf release/x.y oder dem Tag); SRC_REF passend für den Nachweis.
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
    # Schon heruntergeladen und vollständig (früheres --publish)? Dann nicht neu laden – nur unten Prüfsummen und Herkunft prüfen.
    if [ -f "$dir/$sums" ] && (cd "$dir" && sha256sum -c --quiet "$sums" >/dev/null 2>&1); then
      echo "   Pakete von \`$job\` liegen schon in $dir (Prüfsummen stimmen) – nicht neu geladen"
    else
      rm -rf "$dir"
      "$GH" run download "$RUN" -n "paneldeck-$V-$job" -D "$dir"
    fi
    (cd "$dir" && sha256sum -c --quiet "$sums") || { echo "Prüfsummen der Pakete von \`$job\` passen nicht"; exit 1; }
    local f
    for f in "$@"; do
      [ -f "$dir/$f" ] || { echo "Paket fehlt im Artefakt \`$job\`: $f"; exit 1; }
      # Herkunftsnachweis (actions/attest-build-provenance im Job): gebaut von diesem Repository in GitHub Actions.
      # Nur Nachweise aus release-build.yml für genau dieses Tag bzw. den früh gestarteten Lauf auf release/x.y, in beiden
      # Fällen für genau den Commit des Tags (kein anderer Workflow, Branch oder Commit des Repositorys).
      "$GH" attestation verify "$dir/$f" -R zibbozz/paneldeck \
        --signer-workflow zibbozz/paneldeck/.github/workflows/release-build.yml --source-ref "$SRC_REF" \
        --source-digest "$SHA_TAG" >/dev/null || { echo "Herkunftsnachweis von $f nicht bestätigt"; exit 1; }
      grep -q "  $f\$" "$PUB_SUMS" || grep "  $f\$" "$dir/$sums" >> "$PUB_SUMS"
    done
    (cd "$dir" && sha256sum -c --quiet --ignore-missing "$OLDPWD/$PUB_SUMS") || { echo "SHA256SUMS.txt passt nicht zu den Paketen von \`$job\`"; exit 1; }
  }
  local LINUX_DIR="dist/linux-ci-$V" MACOS_DIR="dist/macos-ci-$V"
  local LINUX_FILES=("Paneldeck-$V-x86_64.AppImage" "paneldeck_${V}_amd64.deb" "paneldeck-$V-1.x86_64.rpm" "paneldeck-$V-linux-x86_64.tar.gz")
  local MACOS_FILES=("Paneldeck-$V-macos-universal.dmg" "paneldeck-$V-macos-universal.zip")
  # Gibt es den früh gestarteten Lauf, werden seine Pakete VOR dem Push des Tags geholt und geprüft: scheitert ein CI-Build,
  # bleibt kein gepushtes Tag ohne Release zurück. Sonst baut erst der Push des Tags die Pakete (Warten danach).
  if [ -n "$RUN" ]; then
    ci_assets linux "$LINUX_DIR" SHA256SUMS-linux.txt "${LINUX_FILES[@]}"
    ci_assets macos "$MACOS_DIR" SHA256SUMS-macos.txt "${MACOS_FILES[@]}"
  fi

  stage publish-tag "Tag v$V setzen und pushen"
  if git rev-parse -q --verify "refs/tags/v$V" >/dev/null; then
    [ "$(git rev-parse "v$V^{commit}")" = "$SHA_TAG" ] || { echo "Tag v$V zeigt auf einen anderen Commit"; exit 1; }
    echo "Tag v$V existiert schon auf $SHA_TAG (früheres --publish) – wird wiederverwendet"
  else
    git tag -a "v$V" -m "Paneldeck $V"
  fi
  git log --oneline -1 "v$V"
  local remote_tag
  remote_tag="$(git ls-remote origin "refs/tags/v$V^{}" | cut -f1)"
  if [ -z "$remote_tag" ]; then
    git push origin "v$V"
  elif [ "$remote_tag" = "$SHA_TAG" ]; then
    echo "Tag v$V ist schon auf origin (gleicher Commit) – nicht erneut gepusht"
  else
    echo "Tag v$V auf origin zeigt auf $remote_tag, nicht auf $SHA_TAG – veröffentlichte Tags werden nie verschoben"; exit 1
  fi
  if [ -z "$RUN" ]; then
    stage publish-ci "Linux-/macOS-Pakete des Tags (release-build.yml)"
    # Linux-Pakete (#149) und macOS-Pakete (#150): baut .github/workflows/release-build.yml (Jobs `linux` und `macos`) auf dem
    # gerade gepushten Tag. Scheitert das, wird kein Release angelegt; das Tag ist dann schon gepusht – Ursache beheben (z. B. den
    # Job in GitHub neu starten) und --publish erneut aufrufen (setzt mit dem vorhandenen Tag fort).
    for _ in $(seq 1 60); do
      RUN="$("$GH" run list --workflow release-build.yml --event push --limit 20 --json databaseId,headSha,headBranch \
        --jq ".[] | select(.headSha==\"$SHA_TAG\" and .headBranch==\"v$V\") | .databaseId" | head -1)"
      [ -n "$RUN" ] && break
      sleep 10
    done
    [ -n "$RUN" ] || { echo "Release-Build für v$V nicht gefunden (GitHub Actions)"; exit 1; }
    ci_assets linux "$LINUX_DIR" SHA256SUMS-linux.txt "${LINUX_FILES[@]}"
    ci_assets macos "$MACOS_DIR" SHA256SUMS-macos.txt "${MACOS_FILES[@]}"
  fi
  cat "$PUB_SUMS"

  stage publish-release "GitHub-Release v$V"
  # Windows (ab 3.5.0): ZIP (mit llama.cpp), Full-ZIP (zusätzlich Sprachpaket, ab 3.10.0 stable-diffusion.cpp), Lite- und Full-Installer,
  # ab 3.9.0 das CUDA-Paket, ab 3.10.0 das CUDA-Paket für Bilder
  # – genau die geprüften Dateien des Builds; dazu Linux/macOS aus CI und SHA256SUMS.txt
  local ASSETS=() f PRE=()
  for f in "${WIN_FILES[@]}"; do ASSETS+=("dist/$f"); done
  for f in "${LINUX_FILES[@]}"; do ASSETS+=("$LINUX_DIR/$f"); done
  for f in "${MACOS_FILES[@]}"; do ASSETS+=("$MACOS_DIR/$f"); done
  ASSETS+=("$PUB_SUMS")
  # Die Windows-Dateien unmittelbar vor dem Hochladen noch einmal gegen den Build prüfen
  st verify "$STATE" || { echo "dist/ hat sich seit der Prüfung verändert – nichts hochgeladen"; exit 1; }
  [[ "$V" == *-* ]] && PRE=(--prerelease)
  if "$GH" release view "v$V" --json name >/dev/null 2>&1; then
    # Ein früheres --publish hat das Release schon angelegt (z. B. Abbruch beim Hochladen): nur fehlende Dateien nachladen,
    # vorhandene nie ersetzen (veröffentlichte Dateien werden nie verändert).
    local have missing=()
    have="$("$GH" release view "v$V" --json assets --jq '.assets[].name')"
    for f in "${ASSETS[@]}"; do grep -qxF "$(basename "$f")" <<<"$have" || missing+=("$f"); done
    if [ ${#missing[@]} -gt 0 ]; then
      echo "Release v$V existiert schon – lade nur die fehlenden Dateien hoch: ${missing[*]}"
      "$GH" release upload "v$V" "${missing[@]}"
    else
      echo "Release v$V existiert schon mit allen Dateien"
    fi
  else
    "$GH" release create "v$V" "${ASSETS[@]}" --verify-tag ${PRE[@]+"${PRE[@]}"} \
      --title "$(cat "dist/gh-title-$V.txt")" --notes-file "dist/gh-notes-$V.md"
  fi
  st meta-set "$STATE" published "$(date '+%Y-%m-%dT%H:%M:%S')"

  stage publish-check "veröffentlichtes Release gegenprüfen"
  # Titel, alle Dateien für Windows/Linux/macOS, Prüfsummen, Text EN/DE
  bash tools/check-release.sh "$V" || { echo "Das veröffentlichte Release v$V weicht ab – siehe oben, von Hand korrigieren"; exit 1; }
  # Die veröffentlichte SHA256SUMS.txt ist genau die geprüfte Datei aus diesem Lauf
  "$GH" release download "v$V" -p SHA256SUMS.txt -O - 2>/dev/null | cmp -s - "$PUB_SUMS" \
    || { echo "SHA256SUMS.txt im Release weicht von $PUB_SUMS ab – von Hand prüfen"; exit 1; }
  echo "Release v$V veröffentlicht und geprüft."
}

if [ "$BUILD" = 1 ]; then do_build; fi
if [ "$PUBLISH" = 1 ]; then do_publish; fi
CUR_STAGE="fertig"
exit 0
