#!/bin/bash
# Stand eines Release-Builds: welche Schritte fertig sind (dist/release-<v>/state.json) und das Ergebnis des letzten Laufs.
# Verwendung: tools/release/status.sh <version>
set -euo pipefail
cd "$(dirname "$0")/../.."
V="${1:?Version fehlt}"
source tools/common.sh
[ -f "dist/release-$V/state.json" ] && "$PY" tools/release_state.py show "dist/release-$V/state.json" || echo "noch kein Build für $V"
[ -f "dist/release-$V/result" ] && echo "letzter Lauf: $(cat "dist/release-$V/result")"
