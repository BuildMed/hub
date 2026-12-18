#!/usr/bin/env bash
# Checks the download Worker (worker/), its own Cargo workspace that never ships to players. CI and
# scripts/check.sh both call this.
#   bash scripts/ci-worker.sh rust        fmt, clippy (native and wasm32), unit tests, cargo deny
#   bash scripts/ci-worker.sh miniflare   build with worker-build, then the Miniflare integration tests
set -u
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root/worker" || exit 2

case ${1:-} in
    rust)
        [ -f Cargo.lock ] || { echo "ci-worker: worker/Cargo.lock is missing; commit it." >&2; exit 1; }
        cargo fmt --check || exit 1
        cargo clippy --all-targets --locked -- -D warnings || exit 1
        cargo clippy --target wasm32-unknown-unknown --locked -- -D warnings || exit 1
        cargo test --locked || exit 1
        if command -v cargo-deny >/dev/null 2>&1; then
            # The repo's deny.toml: the Worker doesn't ship, but its crates still pass the shipping list today.
            cargo deny --locked --config ../deny.toml check advisories bans licenses sources || exit 1
        else
            echo "ci-worker: cargo-deny is not installed (cargo install --locked cargo-deny)" >&2
            exit 1
        fi
        ;;
    miniflare)
        npm ci --no-fund --no-audit || exit 1
        npm run build || exit 1
        npm test || exit 1
        ;;
    *) sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
