#!/bin/bash
# Verwendung: tools/package.sh <version>
#   -> dist/paneldeck-<version>-windows-x64.zip  (portabel: paneldeck.exe + Lizenzen + README, in einem Ordner paneldeck-<version>/)
#   Der Installer (dist/Paneldeck-Setup-<version>.exe, mit Lizenzen) wird von release.sh gebaut und ist das zweite Release-Asset.
# Erzeugt außerdem dist/release-notes-<version>.md sowie dist/gh-title-<version>.txt und dist/gh-notes-<version>.md (Titel/Text für das GitHub-Release).
set -euo pipefail
cd "$(dirname "$0")/.."
source tools/common.sh
V="${1:?Version fehlt}"
"$PY" tools/release_notes.py "$V"
fetch_conpty   # mitgelieferte ConPTY nach dist/conpty (geprüft), liegt im ZIP neben paneldeck.exe
rm -f "dist/paneldeck-$V-windows-x64.zip"
"$PY" -c "
import zipfile,sys
v=sys.argv[1]; d=f'paneldeck-{v}/'
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip','w',zipfile.ZIP_DEFLATED,compresslevel=9)
z.write(f'dist/paneldeck-{v}.exe', d+'paneldeck.exe')   # im Ordner heißt die Datei paneldeck.exe (Hooks/MCP-Eintrag verweisen auf den Namen)
for f in ('conpty.dll','OpenConsole.exe'): z.write('dist/conpty/'+f, d+f)   # mitgelieferte ConPTY (MIT, Microsoft) neben paneldeck.exe
for f in ('LICENSE','THIRD_PARTY.md','THIRD_PARTY_LICENSES.txt','README.md','README.de.md','Changelog.md','Changelog.de.md'): z.write(f, d+f)
for f in ('LICENSE-Cascadia.txt','LICENSE-NotoColorEmoji.txt','LICENSE-Lucide.txt'): z.write('assets/fonts/'+f, d+'licenses/'+f)
z.write('tools/license-extra/conpty-MIT.txt', d+'licenses/LICENSE-ConPTY.txt')
z.write('tools/license-extra/conpty-NOTICE.md', d+'licenses/NOTICE-ConPTY.md')   # Hinweise Dritter (Fremdcode in OpenConsole)
import glob,os
for f in sorted(glob.glob('docs/en/*.md') + glob.glob('docs/de/*.md')): z.write(f, d+f.replace(os.sep, '/'))   # Anleitungen (Bilder liegen online im Repository)
z.close()" "$V"
ls -la "dist/paneldeck-$V-windows-x64.zip"
# Portables ZIP mit Sprachpaket (#368): dasselbe plus paneldeck-<v>/langpack/ (ZIP64 bei Bedarf, Python macht das selbst).
if [ -n "${PACK_DIR:-}" ] && [ -d "$PACK_DIR/tools" ]; then
  rm -f "dist/paneldeck-$V-windows-x64-langpack.zip"
  "$PY" -c "
import zipfile,sys,os
v,pack=sys.argv[1],sys.argv[2]; d=f'paneldeck-{v}/'
src=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip')
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64-langpack.zip','w',zipfile.ZIP_DEFLATED,compresslevel=9,allowZip64=True)
for i in src.infolist(): z.writestr(i, src.read(i.filename))
for root,dirs,files in os.walk(pack):
    dirs.sort()
    for f in sorted(files):
        p=os.path.join(root,f); z.write(p, d+'langpack/'+os.path.relpath(p,pack).replace(os.sep,'/'))
z.close()" "$V" "$PACK_DIR"
  ls -la "dist/paneldeck-$V-windows-x64-langpack.zip"
fi
# Portables ZIP mit llama.cpp (#404): dasselbe plus paneldeck-<v>/llamacpp/ (CPU- und Vulkan-Build, leere CUDA-Ordner, Lizenzen).
if [ -n "${LLAMA_DIR:-}" ] && [ -d "$LLAMA_DIR/cpu" ]; then
  rm -f "dist/paneldeck-$V-windows-x64-llamacpp.zip"
  "$PY" -c "
import zipfile,sys,os
v,comp=sys.argv[1],sys.argv[2]; d=f'paneldeck-{v}/'
src=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64.zip')
z=zipfile.ZipFile(f'dist/paneldeck-{v}-windows-x64-llamacpp.zip','w',zipfile.ZIP_DEFLATED,compresslevel=9,allowZip64=True)
for i in src.infolist(): z.writestr(i, src.read(i.filename))
for root,dirs,files in os.walk(comp):
    dirs.sort()
    rel=os.path.relpath(root,comp).replace(os.sep,'/')
    if not files and not dirs: z.writestr(d+'llamacpp/'+rel+'/', '')   # leere CUDA-Ordner
    for f in sorted(files):
        p=os.path.join(root,f); z.write(p, d+'llamacpp/'+os.path.relpath(p,comp).replace(os.sep,'/'))
z.close()" "$V" "$LLAMA_DIR"
  ls -la "dist/paneldeck-$V-windows-x64-llamacpp.zip"
fi
