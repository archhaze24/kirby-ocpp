#!/usr/bin/env bash
# Check the files each binary embeds. With --packages, also check Cargo's file list.
set -euo pipefail

if [[ $# -gt 1 || ( $# -eq 1 && $1 != --packages ) ]]; then
    echo "Usage: bash .github/scripts/check-web.sh [--packages]" >&2
    exit 2
fi

for crate in kirby-ocpp kirby-csms; do
    if [[ $# -eq 1 ]]; then
        files=$(cargo package --locked --list --allow-dirty -p "$crate")
    fi
    for name in index.html boot.js "$crate-web.js" "${crate}-web_bg.wasm"; do
        asset="web/dist/$name"
        if [[ ! -s "crates/$crate/$asset" ]]; then
            echo "Missing or empty web asset in $crate: $asset" >&2
            exit 1
        fi
        if [[ $# -eq 1 ]] && ! grep -Fxq "$asset" <<< "$files"; then
            echo "Cargo omitted $asset from $crate" >&2
            exit 1
        fi
    done
done
