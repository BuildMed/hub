#!/usr/bin/env bash
# Runs the workspace's Rust checks the way it ships: wasm UI crates (a member folder with Trunk.toml or index.html)
# are checked for wasm32-unknown-unknown, every other crate natively. CI and scripts/check.sh both call this.
# Unit tests of wasm UI crates don't run here (they need a wasm runner); keep their logic in native crates.
#   bash scripts/ci-rust.sh fmt | clippy | clippy-native | clippy-wasm | trunk | test | lockfile
set -u
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2
[ -f Cargo.toml ] || { echo "ci-rust: no Cargo.toml yet; nothing to do."; exit 0; }
if [ "${1:-}" = trunk ] && [ ! -f apps/hub/Cargo.toml ]; then
    echo "ci-rust: Trunk build skipped because the UI crate is absent."
    exit 0
fi
if [ ! -f Cargo.lock ]; then
    echo "ci-rust: Cargo.lock is missing. Commit it: CI and the licence gate run with --locked." >&2
    exit 1
fi
py=
for candidate in python3 python py; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 8))' 2>/dev/null; then
        py=$candidate
        break
    fi
done
[ -n "$py" ] || { echo "ci-rust: no Python 3 found" >&2; exit 2; }

metadata=$(cargo metadata --no-deps --format-version 1 --locked --color never) || exit 2
wasm=$(printf '%s' "$metadata" | "$py" -I -c '
import json, os, sys
for p in json.load(sys.stdin)["packages"]:
    d = os.path.dirname(p["manifest_path"])
    if os.path.exists(os.path.join(d, "Trunk.toml")) or os.path.exists(os.path.join(d, "index.html")):
        print(p["name"])
') || exit 2
wasm=$(printf '%s' "$wasm" | tr -d '\r')
exclude=()
for name in $wasm; do exclude+=(--exclude "$name"); done

clippy_native() {
    cargo clippy --workspace "${exclude[@]+"${exclude[@]}"}" --all-targets --locked -- -D warnings
}
clippy_wasm() {
    for name in $wasm; do
        echo "ci-rust: clippy for $name on wasm32-unknown-unknown"
        cargo clippy -p "$name" --target wasm32-unknown-unknown --locked -- -D warnings || return 1
    done
}

case ${1:-} in
    lockfile) echo "ci-rust: Cargo.lock is committed." ;;
    fmt) cargo fmt --all --check ;;
    clippy) clippy_wasm && clippy_native ;;
    clippy-native) clippy_native ;;
    clippy-wasm) clippy_wasm ;;
    trunk)
        cd apps/hub || exit 1
        trunk build --release --locked
        ;;
    test) cargo test --workspace "${exclude[@]+"${exclude[@]}"}" --locked ;;
    *) sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
