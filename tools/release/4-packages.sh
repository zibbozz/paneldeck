#!/bin/bash
# Release-Schritt: Lite-/Full-Installer und beide ZIPs
# Verwendung: tools/release/4-packages.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=package "${@:2}"
