#!/bin/bash
# Verwendung: tools/update-feed.sh <version> <feed-ordner> [<paneldeck.exe>]
#
# Legt ein lokales Schein-Release für den Ende-zu-Ende-Test des Selbst-Updates an (nichts wird veröffentlicht):
#   <feed-ordner>/latest.json                         Antwort wie von https://api.github.com/repos/zibbozz/paneldeck/releases/latest
#   <feed-ordner>/paneldeck-<v>-windows-x64.zip       portables ZIP (Ordner paneldeck-<v>/ mit paneldeck.exe und – falls neben der
#                                                     Programmdatei vorhanden – paneldeck-ls.exe)
#   <feed-ordner>/paneldeck-<v>-windows-x64-full.zip  nur mit PACK_DIR: dasselbe plus paneldeck-<v>/langpack/ (Selbst-Update des Sprachpakets)
#   <feed-ordner>/Paneldeck-Setup-<v>.exe             Installer (nur wenn makensis vorhanden; mit paneldeck-ls.exe, falls vorhanden)
#   <feed-ordner>/SHA256SUMS.txt                      Prüfsummen wie in tools/release.sh, mit PACK_DIR auch die Kommentarzeile
#                                                     `# paneldeck-langpack-content-sha256 <hex>` (Inhalts-Hash, tools/langpack.py)
# Genutzt wird der Feed nur von einem Build mit dem Cargo-Feature `update-test-feed` (Standard: aus) und
# PANELDECK_UPDATE_TEST_FEED=<feed-ordner>, z. B. `cargo build --release --features update-test-feed`;
# Release-Builds (tools/release.sh) enthalten diesen Testweg nie. Die „neue“ Programmdatei ist standardmäßig der Release-Build
# ($CARGO_TARGET_DIR bzw. target/release/paneldeck.exe). Optionen über Umgebungsvariablen:
#   NO_SUMS=1  kein SHA256SUMS.txt (prüft „nur ankündigen“)   BAD_SUM=1  falsche Prüfsumme für das ZIP (prüft das Verwerfen)
#   PACK_DIR=<ordner langpack>  zusätzlich das Full-ZIP mit diesem Sprachpaket (z. B. ein kleines Schein-Paket mit tools/x/tool.json)
#   NO_PACK_HASH=1  ohne Inhalts-Hash-Zeile (prüft „keine Prüfsumme“)   BAD_PACK_HASH=1  falscher Inhalts-Hash (prüft das Verwerfen
#                   nach dem Auspacken)   LS_EXE=<paneldeck-ls.exe>  statt der Datei neben der Programmdatei
#   CONPTY_DIR=<ordner mit conpty.dll und OpenConsole.exe>  ConPTY für den Installer (Standard: dist/conpty, sonst fetch_conpty)
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh
V="${1:?Version fehlt (z. B. 9.9.9)}"
FEED="${2:?Feed-Ordner fehlt}"
EXE="${3:-$EXE_SRC}"   # tools/common.sh: Ordner, in den `cargo build` schreibt (beachtet CARGO_TARGET_DIR)
[[ "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Ungültige Version: $V"; exit 1; }
[ -f "$EXE" ] || { echo "Programmdatei fehlt: $EXE"; exit 1; }
LS="${LS_EXE:-$(dirname "$EXE")/paneldeck-ls.exe}"
[ -f "$LS" ] || LS=""
PACK="${PACK_DIR:-}"
[ -z "$PACK" ] || [ -d "$PACK/tools" ] || { echo "PACK_DIR ist kein Sprachpaket (tools/ fehlt): $PACK"; exit 1; }
mkdir -p "$FEED"
rm -f "$FEED"/latest.json "$FEED"/SHA256SUMS.txt "$FEED"/paneldeck-*-windows-x64.zip "$FEED"/paneldeck-*-windows-x64-full.zip "$FEED"/Paneldeck-Setup-*.exe

"$PY" -I -c "
import zipfile,sys
v,exe,out,ls=sys.argv[1:5]; d=f'paneldeck-{v}/'
z=zipfile.ZipFile(out,'w',zipfile.ZIP_DEFLATED,compresslevel=9)
z.write(exe, d+'paneldeck.exe')
if ls: z.write(ls, d+'paneldeck-ls.exe')
for f in ('LICENSE','README.md'): z.write(f, d+f)
z.close()" "$V" "$EXE" "$FEED/paneldeck-$V-windows-x64.zip" "$LS"

if [ -n "$PACK" ]; then
  # Full-ZIP wie in tools/package.sh: das normale ZIP plus paneldeck-<v>/langpack/
  "$PY" -I -c "
import zipfile,sys,os
src,out,pack,v=sys.argv[1:5]; d=f'paneldeck-{v}/'
s=zipfile.ZipFile(src)
z=zipfile.ZipFile(out,'w',zipfile.ZIP_DEFLATED,compresslevel=6,allowZip64=True)
for i in s.infolist(): z.writestr(i, s.read(i.filename))
for root,dirs,files in os.walk(pack):
    dirs.sort()
    for f in sorted(files):
        p=os.path.join(root,f); z.write(p, d+'langpack/'+os.path.relpath(p,pack).replace(os.sep,'/'))
z.close()" "$FEED/paneldeck-$V-windows-x64.zip" "$FEED/paneldeck-$V-windows-x64-full.zip" "$PACK" "$V"
fi

if [ -n "$MAKENSIS" ]; then
  NSIS_LS=(); [ -n "$LS" ] && NSIS_LS=(-DLS_EXE="$(abspath "$LS")")
  # ConPTY für den Installer wie in tools/release.sh: CONPTY_DIR=<ordner> oder dist/conpty (fehlt sie dort, holt fetch_conpty
  # sie geprüft per SHA-256 aus dem Cache bzw. von NuGet)
  CONPTY="${CONPTY_DIR:-dist/conpty}"
  if [ ! -f "$CONPTY/conpty.dll" ] || [ ! -f "$CONPTY/OpenConsole.exe" ]; then
    [ -z "${CONPTY_DIR:-}" ] || { echo "CONPTY_DIR enthält conpty.dll/OpenConsole.exe nicht: $CONPTY_DIR"; exit 1; }
    fetch_conpty
  fi
  "$MAKENSIS" -V1 -DVERSION="$V" -DEXE="$(abspath "$EXE")" -DCONPTY_DIR="$(abspath "$CONPTY")" ${NSIS_LS[@]+"${NSIS_LS[@]}"} -DOUTFILE="$(abspath "$FEED")\\Paneldeck-Setup-$V.exe" installer/paneldeck.nsi
fi

ASSETS=()
for f in "Paneldeck-Setup-$V.exe" "paneldeck-$V-windows-x64.zip" "paneldeck-$V-windows-x64-full.zip"; do
  [ -f "$FEED/$f" ] || continue
  ASSETS+=("$f")
  if [ "${NO_SUMS:-0}" != 1 ]; then
    h="$(sha256sum "$FEED/$f" | cut -d' ' -f1)"
    [ "${BAD_SUM:-0}" = 1 ] && [[ "$f" == *.zip ]] && h="$(printf '%064d' 0)"
    printf '%s  %s\n' "$h" "$f" >> "$FEED/SHA256SUMS.txt"
  fi
done
if [ -n "$PACK" ] && [ "${NO_SUMS:-0}" != 1 ] && [ "${NO_PACK_HASH:-0}" != 1 ]; then
  ph="$(PYTHONUTF8=1 "$PY" -I tools/langpack.py content-hash "$PACK")"
  [[ "$ph" =~ ^[0-9a-f]{64}$ ]] || { echo "Inhalts-Hash fehlgeschlagen: $ph"; exit 1; }
  [ "${BAD_PACK_HASH:-0}" = 1 ] && ph="$(printf '%064d' 0)"
  printf '# paneldeck-langpack-content-sha256 %s\n' "$ph" >> "$FEED/SHA256SUMS.txt"
fi
[ -f "$FEED/SHA256SUMS.txt" ] && ASSETS+=("SHA256SUMS.txt")

json_assets=""
for f in "${ASSETS[@]}"; do
  size="$(wc -c < "$FEED/$f" | tr -d ' ')"
  [ -n "$json_assets" ] && json_assets+=","
  json_assets+="{\"name\":\"$f\",\"size\":$size,\"browser_download_url\":\"https://github.com/zibbozz/paneldeck/releases/download/v$V/$f\"}"
done
printf '{"tag_name":"v%s","name":"Paneldeck %s (local test feed)","draft":false,"prerelease":false,"html_url":"https://github.com/zibbozz/paneldeck/releases/tag/v%s","assets":[%s]}\n' "$V" "$V" "$V" "$json_assets" > "$FEED/latest.json"
ls -la "$FEED"
