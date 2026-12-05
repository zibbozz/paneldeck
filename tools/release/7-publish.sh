#!/bin/bash
# Release-Schritt: Veröffentlichen: geprüften Build verifizieren, Linux-/macOS-Pakete abwarten, Tag, GitHub-Release, check-release
# Verwendung: tools/release/7-publish.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --publish "${@:2}"
