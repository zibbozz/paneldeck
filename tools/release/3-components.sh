#!/bin/bash
# Release-Schritt: Sprachpaket, llama.cpp und CUDA-Paket (aus dem Komponenten-Cache, nur bei geänderten Eingaben neu gebaut)
# Verwendung: tools/release/3-components.sh <version> [Optionen von tools/release.sh, z. B. --detach]
# Fertige frühere Schritte (dist/release-<v>/state.json) werden übersprungen; fehlende laufen vorher mit.
set -euo pipefail
exec bash "$(dirname "$0")/../release.sh" "${1:?Version fehlt}" --until=cudapack "${@:2}"
