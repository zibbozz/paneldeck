#!/bin/bash
# Release-Schritt: Defender-Prüfung aller Release-Dateien (unveränderte, sauber geprüfte Dateien nicht erneut)
# Verwendung: tools/release/5-defender.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=defender "${@:2}"
