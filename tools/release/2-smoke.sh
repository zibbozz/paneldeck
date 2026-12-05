#!/bin/bash
# Release-Schritt: Smoke-Test der gebauten .exe (tools/smoke-mcp.ps1)
# Verwendung: tools/release/2-smoke.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=smoke "${@:2}"
