#!/bin/bash
# Verwendung: tools/release-prep.sh <version> "<englischer Titel>" [--notes <datei>] [--notes-de <datei>] [--pick <commit>…] [--pr]
#
# Bereitet ein Release vor: legt von origin/release/<x.y> den Branch release-prep/<version> an und committet dort
#   Cargo.toml/Cargo.lock-Version (auch crates/paneldeck-ls, gleiche Version wie das Programm), beide Changelogs (Changelog.md + Changelog.de.md: `WIP` -> heutiges Datum, = späteres Tag-Datum)
#   und den Titel in tools/titles.txt.
#   --notes <datei>   übernimmt den englischen Release-Text als docs/release-notes/<version>.en.md in denselben Commit
#                     (der Text muss den englischen Changelog-Abschnitt der Version selbst enthalten; release_notes.py hängt
#                     nur den deutschen an). Ohne --notes muss die Datei schon im Release-Branch stehen.
#   --notes-de <datei> übernimmt die deutsche Einleitung (ohne Changelog-Abschnitt) als docs/release-notes/<version>.de.md
#                     in denselben Commit (Pflicht seit 3.4.1). Beide Texte brauchen den Hinweis „Which Windows download?“ /
#                     „Welcher Windows-Download?“ mit den vier Dateinamen der Version. Fehlt nach dem Kopieren eine der beiden
#                     Dateien oder der Hinweis, bricht das Skript ab (release.sh prüft dasselbe sofort am Anfang).
#   --pick <commit>…  (PATCH-Releases) überträgt vorher die Fix-Commits aus develop per `git cherry-pick -x` – Backport und
#                     Release-Vorbereitung in einem Pull Request statt zweien (spart eine CI-Runde). Bei einem Konflikt hält
#                     das Skript an: von Hand lösen (Changelogs: Abschnitt [<version>] aus develop übernehmen), dann
#                     `git cherry-pick --continue` und das Skript mit denselben Argumenten ohne die schon übertragenen Commits
#                     erneut aufrufen (der Branch release-prep/<version> wird dann weiterverwendet).
#   --no-shots       die Screenshots nicht neu erzeugen (z. B. beim erneuten Aufruf nach einem Konflikt); geprüft wird trotzdem.
# Vor dem Commit erzeugt tools/docs-shots.ps1 (nur Windows) alle README- und Doku-Bilder aus der Software dieses Releases
# neu (docs/images/*.png, docs/images/de/*.png); danach bricht tools/check_docs_images.py ab, wenn noch ein Platzhalter
# `<!-- screenshot: … -->` übrig ist, ein eingebundenes Bild fehlt oder die Bildsätze EN/DE verschieden sind.
# Mit --pr wird der Branch gepusht und ein Pull Request nach release/<x.y> geöffnet. Gemergt wird nach grüner CI;
# danach auf release/<x.y> (neu gezogen, Datum muss noch „heute“ sein): tools/release.sh <version> --build --detach (baut und prüft
# einmal), auf Wunsch des Nutzers dann tools/release.sh <version> --publish (veröffentlicht genau diesen Build).
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh
V="${1:?Version fehlt}"; TITLE="${2:?Englischer Titel fehlt}"; shift 2
# Der Release-Titel lautet immer „Paneldeck <version> – <Untertitel>“. Wer nur den Untertitel übergibt, bekommt den Vorsatz
# ergänzt (3.5.2 erschien sonst ohne Namen und Version im Titel); ein Titel mit anderer Version bricht ab.
case "$TITLE" in
  "Paneldeck $V – "?*) ;;
  Paneldeck\ *) echo "Titel muss mit „Paneldeck $V – “ beginnen: $TITLE"; exit 1 ;;
  *) TITLE="Paneldeck $V – $TITLE" ;;
esac
PR=0; NOTES=""; NOTES_DE=""; PICKS=(); SHOTS=1
while [ $# -gt 0 ]; do
  case "$1" in
    --pr) PR=1 ;;
    --no-shots) SHOTS=0 ;;
    --notes) NOTES="${2:?--notes braucht eine Datei}"; shift ;;
    --notes-de) NOTES_DE="${2:?--notes-de braucht eine Datei}"; shift ;;
    --pick) shift; while [ $# -gt 0 ] && [[ "$1" != --* ]]; do PICKS+=("$1"); shift; done; continue ;;
    *) echo "Unbekannte Option: $1"; exit 1 ;;
  esac
  shift
done
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Ungültige Version: $V"; exit 1; }
[ -z "$NOTES" ] || [ -f "$NOTES" ] || { echo "Release-Text nicht gefunden: $NOTES"; exit 1; }
[ -z "$NOTES" ] || NOTES="$(cd "$(dirname "$NOTES")" && pwd)/$(basename "$NOTES")"
[ -z "$NOTES_DE" ] || [ -f "$NOTES_DE" ] || { echo "Deutsche Einleitung nicht gefunden: $NOTES_DE"; exit 1; }
[ -z "$NOTES_DE" ] || NOTES_DE="$(cd "$(dirname "$NOTES_DE")" && pwd)/$(basename "$NOTES_DE")"
REL="release/${V%.*}"; BR="release-prep/$V"
[ -z "$(git status --porcelain)" ] || { echo "Arbeitsbaum nicht sauber"; exit 1; }
git fetch -q origin "$REL"
if [ "$(git symbolic-ref --short -q HEAD || true)" = "$BR" ]; then
  echo "Weiter auf $BR (nach gelöstem Konflikt)"
else
  git switch -q -c "$BR" "origin/$REL"
fi
if [ ${#PICKS[@]} -gt 0 ]; then
  git fetch -q origin develop
  for c in "${PICKS[@]}"; do
    git cherry-pick -x "$c" || { echo "Konflikt bei $c – von Hand lösen, git cherry-pick --continue, dann das Skript ohne die schon übertragenen Commits erneut aufrufen"; exit 1; }
  done
fi
sed -i "0,/^version = \".*\"/s//version = \"$V\"/" Cargo.toml
# paneldeck-ls (Grundpaket neben paneldeck.exe) trägt dieselbe Version; release.sh prüft das (H13)
sed -i "0,/^version = \".*\"/s//version = \"$V\"/" crates/paneldeck-ls/Cargo.toml
"$PY" - "$V" <<'PYEOF'
import re, sys
v = sys.argv[1]
t = open("Cargo.lock", encoding="utf-8", newline="").read()
t2 = re.sub(r'(name = "paneldeck"\r?\nversion = )"[^"]*"', lambda m: m.group(1) + f'"{v}"', t, count=1)
t2 = re.sub(r'(name = "paneldeck-ls"\r?\nversion = )"[^"]*"', lambda m: m.group(1) + f'"{v}"', t2, count=1)
open("Cargo.lock", "w", encoding="utf-8", newline="").write(t2)
PYEOF
"$PY" tools/changelog.py release "$V"
grep -q "^$V|" tools/titles.txt && sed -i "/^$V|/d" tools/titles.txt
printf '%s|%s\n' "$V" "$TITLE" >> tools/titles.txt
[ -z "$NOTES" ] || cp "$NOTES" "docs/release-notes/$V.en.md"
[ -z "$NOTES_DE" ] || cp "$NOTES_DE" "docs/release-notes/$V.de.md"
# Beide Texte müssen jetzt da sein (sonst scheitert release.sh/release_notes.py erst nach Stunden): vollständig prüfen, nichts committet
[ -f "docs/release-notes/$V.en.md" ] || { echo "docs/release-notes/$V.en.md fehlt (englischer Release-Text; --notes <datei>) – nichts committet"; exit 1; }
[ -f "docs/release-notes/$V.de.md" ] || { echo "docs/release-notes/$V.de.md fehlt (deutsche Einleitung; --notes-de <datei>) – nichts committet"; exit 1; }
grep -q '^### ' "docs/release-notes/$V.en.md" || echo "ACHTUNG: docs/release-notes/$V.en.md enthält keinen englischen Changelog-Abschnitt (### Added/Fixed …)"
PYTHONUTF8=1 "$PY" tools/release_notes.py "$V" --check || { echo "Release-Text unvollständig (siehe oben) – nichts committet"; exit 1; }
"$PY" tools/gen_licenses.py --check
# README- und Doku-Bilder aus der Software dieses Releases neu erzeugen (vor jedem Release, auch PATCH), dann prüfen.
if [ "$SHOTS" = 1 ]; then
  if [ "$IS_WIN" = 1 ]; then
    WR=(); [ -z "${PANELDECK_TEST_ROOT:-}" ] || WR=(-WorkRoot "$(_w "$PANELDECK_TEST_ROOT")")
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(_w tools/docs-shots.ps1)" -NoCheck "${WR[@]}"       || { echo "Screenshots fehlgeschlagen (tools/docs-shots.ps1) – nichts committet"; exit 1; }
  else
    echo "HINWEIS: Die Screenshots entstehen nur unter Windows (tools/docs-shots.ps1) – hier übersprungen; geprüft wird trotzdem."
  fi
fi
"$PY" tools/check_docs_images.py || { echo "README/Doku-Bilder unvollständig (siehe oben) – nichts committet"; exit 1; }
git add -A
git commit -q -F - <<MSGEOF
Prepare release $V

${ATTRIBUTION:-}
MSGEOF
git log --oneline -1
if [ "$PR" = 1 ]; then
  git push -u origin "$BR"
  BODY="Sets the version, changelog date, title and English release text for **$V**."
  [ ${#PICKS[@]} -eq 0 ] || BODY="$BODY Also backports from develop (cherry-pick -x): ${PICKS[*]}."
  BODY="$BODY After the merge, on \`$REL\`: \`tools/release.sh $V --build --detach\` (builds and verifies once), then \`tools/release.sh $V --publish\` (publishes exactly that build; the changelog date must equal the tag date, i.e. today)."
  BODY="$BODY

### README and docs checklist
- [ ] Screenshots regenerated from this release (\`tools/docs-shots.ps1\`, done by this script on Windows) and looked at: EN \`docs/images/\`, DE \`docs/images/de/\`
- [ ] \`python tools/check_docs_images.py\` passes (no \`<!-- screenshot: … -->\` left, every image present, EN/DE sets equal)
- [ ] Manual images (\`<!-- screenshot-manual: … -->\`, e.g. the Explorer context menu) still match the software
- [ ] README.md / README.de.md: download links, first steps and feature list match this version
- [ ] Guides in docs/en and docs/de describe every user-visible change of this version (EN and DE in sync)"
  "$GH" pr create --base "$REL" --head "$BR" --title "Prepare release $V" --body "$BODY"
fi
