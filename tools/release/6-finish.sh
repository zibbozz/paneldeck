#!/bin/bash
# Release-Schritt: Größen, Update-Test (übersprungen bei echter Installation), SHA256SUMS.txt
# Verwendung: tools/release/6-finish.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=sums "${@:2}"
