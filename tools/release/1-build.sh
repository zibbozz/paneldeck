#!/bin/bash
# Release-Schritt: Vorprüfungen, Tests (übersprungen, wenn die CI diesen Commit grün getestet hat), Release-Build von paneldeck.exe/paneldeck-ls.exe
# Verwendung: tools/release/1-build.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=build "${@:2}"
