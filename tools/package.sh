#!/bin/bash
# Verwendung: tools/package.sh <version>
#   -> dist/paneldeck-<version>-windows-x64.zip  (portabel: paneldeck.exe + paneldeck-ls.exe + Lizenzen + README + llama.cpp, in einem Ordner paneldeck-<version>/)
#   -> dist/paneldeck-<version>-windows-x64-full.zip  (dasselbe plus Sprachpaket und ab 3.10.0 stable-diffusion.cpp;
#      PACK_DIR/LLAMA_DIR/SD_DIR/LS_EXE aus release.sh)
#   LS_EXE: eigener Sprachserver (#368, Grundpaket seit 3.5.0, neben paneldeck.exe); Standard dist/paneldeck-ls-<version>.exe
#   SHELL_DIR: Windows-11-Kontextmenü (#525): paneldeck_shell.dll + paneldeck-shell.msix (unsigniert) neben paneldeck.exe;
#   Standard dist/shell-<version> (tools/build-shell-package.ps1). Fehlt der Ordner, gibt es im ZIP nur das klassische Menü.
#   Der Installer (dist/Paneldeck-Setup-<version>.exe, mit Lizenzen) wird von release.sh gebaut und ist das zweite Release-Asset.
# Erzeugt außerdem dist/release-notes-<version>.md sowie dist/gh-title-<version>.txt und dist/gh-notes-<version>.md (Titel/Text für das GitHub-Release).
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh
V="${1:?Version fehlt}"
LS="${LS_EXE:-dist/paneldeck-ls-$V.exe}"
[ -f "$LS" ] || { echo "Hinweis: $LS fehlt – ZIPs ohne paneldeck-ls (Probe-Build, nicht zum Veröffentlichen)"; LS=""; }
SHELL="${SHELL_DIR:-dist/shell-$V}"
[ -f "$SHELL/paneldeck_shell.dll" ] && [ -f "$SHELL/paneldeck-shell.msix" ] || { echo "Hinweis: $SHELL fehlt – ZIPs ohne Windows-11-Kontextmenü"; SHELL=""; }
"$PY" tools/release_notes.py "$V"
fetch_conpty   # mitgelieferte ConPTY nach dist/conpty (geprüft), liegt im ZIP neben paneldeck.exe
rm -f "dist/paneldeck-$V-windows-x64.zip"
"$PY" -c "
import zipfile,sys
v=sys.argv[1]; d=f'paneldeck-{v}/'
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip','w',zipfile.ZIP_DEFLATED,compresslevel=9)
z.write(f'dist/paneldeck-{v}.exe', d+'paneldeck.exe')   # im Ordner heißt die Datei paneldeck.exe (Hooks/MCP-Eintrag verweisen auf den Namen)
for f in ('conpty.dll','OpenConsole.exe'): z.write('dist/conpty/'+f, d+f)   # mitgelieferte ConPTY (MIT, Microsoft) neben paneldeck.exe
if sys.argv[2]: z.write(sys.argv[2], d+'paneldeck-ls.exe')   # eigener Sprachserver (Grundpaket seit 3.5.0, nicht im Sprachpaket)
if sys.argv[3]:   # Windows-11-Kontextmenü (#525): DLL und unsigniertes Sparse-Paket neben paneldeck.exe (externer Ort des Pakets)
    for f in ('paneldeck_shell.dll','paneldeck-shell.msix'): z.write(sys.argv[3]+'/'+f, d+f)
for f in ('LICENSE','THIRD_PARTY.md','THIRD_PARTY_LICENSES.txt','README.md','README.de.md','Changelog.md','Changelog.de.md'): z.write(f, d+f)
for f in ('LICENSE-Cascadia.txt','LICENSE-NotoColorEmoji.txt','LICENSE-Lucide.txt'): z.write('assets/fonts/'+f, d+'licenses/'+f)
z.write('tools/license-extra/conpty-MIT.txt', d+'licenses/LICENSE-ConPTY.txt')
z.write('tools/license-extra/conpty-NOTICE.md', d+'licenses/NOTICE-ConPTY.md')   # Hinweise Dritter (Fremdcode in OpenConsole)
import glob,os
if os.path.isfile('dist/pdfium/pdfium.dll'):   # PDF-Engine (#523), gepinnt; release.sh legt sie mit stage_pdfium an
    z.write('dist/pdfium/pdfium.dll', d+'pdfium.dll'); z.write('dist/pdfium/LICENSE-PDFium.txt', d+'licenses/LICENSE-PDFium.txt')
else: print('Hinweis: dist/pdfium fehlt – ZIP ohne PDF-Engine (Probe-Build, nicht zum Veröffentlichen)')
for f in sorted(glob.glob('docs/en/*.md') + glob.glob('docs/de/*.md')): z.write(f, d+f.replace(os.sep, '/'))   # Anleitungen (Bilder liegen online im Repository)
z.close()" "$V" "$LS" "$SHELL"
# llama.cpp (#404) ist ab 3.5.0 Teil des normalen portablen ZIPs: paneldeck-<v>/llamacpp/ (CPU- und Vulkan-Build, leere CUDA-Ordner,
# Lizenzen). Ohne Cache (GitHub Actions, --no-llamacpp) bleibt es ein ZIP nur mit Paneldeck (Probe-Build).
if [ -n "${LLAMA_DIR:-}" ] && [ -d "$LLAMA_DIR/cpu" ]; then
  "$PY" -c "
import zipfile,sys,os
v,comp=sys.argv[1],sys.argv[2]; d=f'paneldeck-{v}/'
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip','a',zipfile.ZIP_DEFLATED,compresslevel=9,allowZip64=True)
for root,dirs,files in os.walk(comp):
    dirs.sort()
    rel=os.path.relpath(root,comp).replace(os.sep,'/')
    if not files and not dirs: z.writestr(d+'llamacpp/'+rel+'/', '')   # leere CUDA-Ordner
    for f in sorted(files):
        p=os.path.join(root,f); z.write(p, d+'llamacpp/'+os.path.relpath(p,comp).replace(os.sep,'/'))
z.close()" "$V" "$LLAMA_DIR"
else
  echo "Hinweis: ohne llama.cpp-Paket – paneldeck-$V-windows-x64.zip enthält nur Paneldeck (Probe-Build, nicht zum Veröffentlichen)"
fi
ls -la "dist/paneldeck-$V-windows-x64.zip"
# ZIP mit allem (#368): dasselbe wie das normale ZIP plus paneldeck-<v>/langpack/ (ZIP64). Aus diesem ZIP erneuert sich auch das
# Sprachpaket per Selbst-Update (nur der Teil paneldeck-<v>/langpack/ wird ausgepackt, app/update/pack.rs).
# Ab 3.10.0 zusätzlich stable-diffusion.cpp (#483) als paneldeck-<v>/sdcpp/ (CPU- und Vulkan-Build, leere CUDA-Ordner, Lizenzen,
# Marker) – nur hier, nie im normalen ZIP. Ohne Cache (GitHub Actions, --no-sdcpp) fehlt es (Probe-Build).
if [ -n "${PACK_DIR:-}" ] && [ -d "$PACK_DIR/tools" ]; then
  SD="${SD_DIR:-}"
  if [ -n "$SD" ] && [ ! -d "$SD/cpu" ]; then echo "SD_DIR=$SD ist keine stable-diffusion.cpp-Komponente (cpu/ fehlt)"; exit 1; fi
  [ -n "$SD" ] || echo "Hinweis: ohne stable-diffusion.cpp – paneldeck-$V-windows-x64-full.zip enthält kein sdcpp/ (Probe-Build, nicht zum Veröffentlichen)"
  rm -f "dist/paneldeck-$V-windows-x64-full.zip"
  "$PY" -c "
import zipfile,sys,os
v,pack,sd=sys.argv[1],sys.argv[2],sys.argv[3]; d=f'paneldeck-{v}/'
src=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip')
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64-full.zip','w',zipfile.ZIP_DEFLATED,compresslevel=9,allowZip64=True)
for i in src.infolist(): z.writestr(i, src.read(i.filename))
for root,dirs,files in os.walk(pack):
    dirs.sort()
    for f in sorted(files):
        p=os.path.join(root,f); z.write(p, d+'langpack/'+os.path.relpath(p,pack).replace(os.sep,'/'))
if sd:
    for root,dirs,files in os.walk(sd):
        dirs.sort()
        rel=os.path.relpath(root,sd).replace(os.sep,'/')
        if not files and not dirs: z.writestr(d+'sdcpp/'+rel+'/', '')   # leere CUDA-Ordner
        for f in sorted(files):
            p=os.path.join(root,f); z.write(p, d+'sdcpp/'+os.path.relpath(p,sd).replace(os.sep,'/'))
z.close()" "$V" "$PACK_DIR" "$SD"
  ls -la "dist/paneldeck-$V-windows-x64-full.zip"
fi
