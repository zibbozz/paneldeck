#!/bin/bash
# Verwendung: tools/check-release.sh <version>
#
# Prüft ein veröffentlichtes GitHub-Release gegen das, was es sein soll – nach `release.sh --publish` (ruft es selbst auf)
# und nach jeder Veröffentlichung von Hand:
#   Titel = Zeile aus tools/titles.txt („Paneldeck <version> – <Untertitel>“), kein Entwurf, Pre-release nur bei „-“ in der
#   Version, alle Dateien für Windows, Linux und macOS da (ab 3.6.0 ohne Ausnahme; ab 3.9.0 mit dem CUDA-Paket, ab 3.10.0 mit dem CUDA-Paket für Bilder), SHA256SUMS.txt nennt jede Datei,
#   ab 3.10.0 enthält das Full-Paket stable-diffusion.cpp (#483; Nachweis: Zeile „# paneldeck-sdcpp-content-sha256 <hex>“ in
#   SHA256SUMS.txt, die release.sh nur nach der Gegenprobe des Inhalts-Hashes am Full-ZIP schreibt),
#   der Text beginnt mit dem englischen Changelog-Abschnitt (### Added/Changed/Fixed …) und enthält den deutschen.
# Exit 0 = alles in Ordnung, sonst 1 mit einer Zeile je Fehler.
set -uo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh
V="${1:?Version fehlt}"
REPO=zibbozz/paneldeck
fail=0
bad() { echo "FEHLER: $*"; fail=1; }

json="$("$GH" release view "v$V" -R "$REPO" --json name,isDraft,isPrerelease,body,assets 2>/dev/null)" || { echo "FEHLER: Release v$V nicht gefunden"; exit 1; }
field() { printf '%s' "$json" | "$PY" -c "import json,sys; d=json.load(sys.stdin); print($1)"; }

want="$(grep "^$V|" tools/titles.txt | head -1 | cut -d'|' -f2-)"
name="$(field "d['name']")"
[ -n "$want" ] || bad "tools/titles.txt hat keine Zeile für $V"
[ "$name" = "$want" ] || bad "Titel ist „$name“, soll „$want“ sein"
case "$name" in "Paneldeck $V – "?*) ;; *) bad "Titel beginnt nicht mit „Paneldeck $V – “: $name" ;; esac
[ "$(field "d['isDraft']")" = "False" ] || bad "Release ist noch ein Entwurf"
pre="$(field "d['isPrerelease']")"
if [[ "$V" == *-* ]]; then [ "$pre" = "True" ] || bad "Version mit „-“ muss Pre-release sein"
else [ "$pre" = "False" ] || bad "Release ist als Pre-release markiert"; fi

assets="$(field "'\n'.join(a['name'] for a in d['assets'])")"
need=(
  "Paneldeck-Setup-$V.exe" "Paneldeck-Setup-$V-full.exe" "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip"
  "Paneldeck-$V-x86_64.AppImage" "paneldeck_${V}_amd64.deb" "paneldeck-$V-1.x86_64.rpm" "paneldeck-$V-linux-x86_64.tar.gz"
  "Paneldeck-$V-macos-universal.dmg" "paneldeck-$V-macos-universal.zip"
  "SHA256SUMS.txt"
)
# ab 3.9.0 das CUDA-Paket (#482) als eigene Windows-Datei (ältere Releases haben keins)
if [ "$(printf '%s\n' 3.9.0 "${V%%-*}" | sort -V | head -1)" = 3.9.0 ]; then need+=("paneldeck-$V-cuda-pack.zip"); fi
# ab 3.10.0 das CUDA-Paket für Bilder (#483, stable-diffusion.cpp) als eigene Windows-Datei
if [ "$(printf '%s\n' 3.10.0 "${V%%-*}" | sort -V | head -1)" = 3.10.0 ]; then need+=("paneldeck-$V-cuda-pack-sd.zip"); fi
for f in "${need[@]}"; do grep -qxF "$f" <<<"$assets" || bad "Datei fehlt im Release: $f"; done

if grep -qxF SHA256SUMS.txt <<<"$assets"; then
  sums="$("$GH" release download "v$V" -R "$REPO" -p SHA256SUMS.txt -O - 2>/dev/null)"
  for f in "${need[@]}"; do
    [ "$f" = SHA256SUMS.txt ] && continue
    grep -q "  $f\$" <<<"$sums" || bad "SHA256SUMS.txt nennt $f nicht"
  done
  # ab 3.10.0: stable-diffusion.cpp im Full-Installer und Full-ZIP (#483)
  if [ "$(printf '%s\n' 3.10.0 "${V%%-*}" | sort -V | head -1)" = 3.10.0 ]; then
    grep -qE '^# paneldeck-sdcpp-content-sha256 [0-9a-f]{64}$' <<<"$sums" || bad "SHA256SUMS.txt ohne Zeile paneldeck-sdcpp-content-sha256 – Full-Paket ohne stable-diffusion.cpp?"
  fi
fi

body="$(field "d['body']")"
first="$(grep -m1 '^### ' <<<"$body")"
case "$first" in "### Added"|"### Changed"|"### Deprecated"|"### Removed"|"### Fixed"|"### Security") ;; *) bad "Text beginnt nicht mit einem englischen Changelog-Abschnitt (erste Überschrift: ${first:-keine})" ;; esac
grep -q '^## Deutsch' <<<"$body" || bad "deutscher Teil fehlt im Release-Text"

[ "$fail" = 0 ] && echo "Release v$V in Ordnung: Titel, Dateien (Windows, Linux, macOS), Prüfsummen, Komponenten, Text EN/DE"
exit "$fail"
