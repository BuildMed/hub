#!/usr/bin/env bash
# Makes clippy and tests build the Tauri crate without running Trunk first: tauri::generate_context!() needs the
# folder named by build.frontendDist in each apps/*/src-tauri/tauri.conf.json to exist. When it is missing, this
# creates it with a placeholder index.html. A real release build runs Trunk instead.
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
py=
for candidate in python3 python py; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 8))' 2>/dev/null; then
        py=$candidate
        break
    fi
done
[ -n "$py" ] || { echo "ci-prepare-frontend: no Python 3 found" >&2; exit 2; }
shopt -s nullglob
for conf in "$root"/apps/*/src-tauri/tauri.conf.json; do
    dist=$("$py" -I -c 'import json, sys; v = json.load(open(sys.argv[1], encoding="utf-8")).get("build", {}).get("frontendDist"); print(v if isinstance(v, str) and "://" not in v else "")' "$conf")
    dist=$(printf '%s' "$dist" | tr -d '\r')
    [ -n "$dist" ] || continue
    target="$(dirname "$conf")/$dist"
    if [ ! -e "$target" ]; then
        mkdir -p "$target"
        printf '<!doctype html><title>BuildMed Hub</title>\n' > "$target/index.html"
        echo "ci-prepare-frontend: created a placeholder $target"
    fi
done
