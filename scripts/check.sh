#!/usr/bin/env bash
# Runs CI's checks locally. Run it before asking for review. The Rust and licence checks run once Cargo.toml exists.
#   bash scripts/check.sh
set -u
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2
failed=()
py=
for candidate in python3 python py; do
    if command -v "$candidate" >/dev/null 2>&1 && "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 11))' 2>/dev/null; then
        py=$candidate
        break
    fi
done
step() {
    local name=$1
    shift
    printf '\n== %s\n' "$name"
    if "$@"; then printf 'PASS  %s\n' "$name"; else printf 'FAIL  %s\n' "$name"; failed+=("$name"); fi
}
skip() { printf '\nSKIP  %s (%s)\n' "$1" "$2"; }

if git rev-parse -q --verify origin/main >/dev/null; then
    step "guard on origin/main..HEAD" bash scripts/guard.sh --range "$(git merge-base origin/main HEAD)..HEAD"
else
    skip guard "no origin/main"
fi
if command -v shellcheck >/dev/null 2>&1; then
    step shellcheck shellcheck -x scripts/*.sh .githooks/pre-commit .githooks/pre-push
else
    skip shellcheck "shellcheck is not installed"
fi
step "hook tests" bash scripts/test-hooks.sh
step "land and review-record tests" bash scripts/test-land.sh
[ -n "$py" ] || { echo "check: Python 3.11 or newer is needed (python3, python or py on PATH)" >&2; exit 2; }
step "licence script tests" "$py" -I scripts/test_licences.py
step "installer build check tests" "$py" -I scripts/test_build_installer.py
step "Test App packaging tests" "$py" -I scripts/test_package_test_app.py
if [ -f Cargo.toml ]; then
    step "Cargo.lock is committed" bash scripts/ci-rust.sh lockfile
    step "placeholder frontend" bash scripts/ci-prepare-frontend.sh
    step "cargo fmt" bash scripts/ci-rust.sh fmt
    step "cargo clippy (wasm32)" bash scripts/ci-rust.sh clippy-wasm
    if [ ! -f apps/hub/Cargo.toml ]; then
        skip "hub-ui" "Trunk build skipped because the UI crate is absent"
    elif command -v trunk >/dev/null 2>&1; then
        source scripts/trunk-versions.sh
        installed=$(trunk --version | tr -d '\r')
        if [ "$installed" != "trunk $HUB_TRUNK_VERSION" ]; then
            skip "hub-ui" "Trunk build skipped, expected trunk $HUB_TRUNK_VERSION, found $installed"
        elif [ "$(wasm-bindgen --version 2>/dev/null | tr -d '\r')" = "wasm-bindgen $HUB_WASM_BINDGEN_VERSION" ] \
            && [ "$(wasm-opt --version 2>/dev/null | tr -d '\r')" = "wasm-opt version $HUB_WASM_OPT_VERSION (version_$HUB_WASM_OPT_VERSION)" ]; then
            TRUNK_OFFLINE=true step "hub-ui Trunk release build" bash scripts/ci-rust.sh trunk
        else
            step "hub-ui Trunk release build" bash scripts/ci-rust.sh trunk
        fi
    else
        skip "hub-ui" "Trunk build skipped because Trunk is not installed"
    fi
    step "cargo clippy (native)" bash scripts/ci-rust.sh clippy-native
    step "cargo test" bash scripts/ci-rust.sh test
    if command -v cargo-deny >/dev/null 2>&1; then step "cargo deny" cargo deny --locked check; else
        step "cargo deny (install: cargo install --locked cargo-deny)" false; fi
    step "licences of what ships" "$py" -I scripts/licences.py check
else
    skip "Rust checks" "no Cargo.toml yet"
fi
step "tester licence copy" "$py" -I scripts/eula.py --check
step "third-party notices" "$py" -I scripts/licences.py notices --check
if [ -f Cargo.toml ] && rustup component list --installed 2>/dev/null | grep -q '^rust-src' \
    && rustup component list --installed 2>/dev/null | grep -q '^rust-docs'; then
    step "Rust standard library notices" "$py" -I scripts/licences.py rust-std --check
else
    skip "Rust standard library notices" "needs rustup's rust-src and rust-docs components"
fi
# The download Worker is its own Cargo workspace (worker/README.md); it never ships to players.
if command -v cargo >/dev/null 2>&1 && rustup target list --installed 2>/dev/null | grep -qx wasm32-unknown-unknown; then
    step "worker: Rust checks and tests" bash scripts/ci-worker.sh rust
else
    skip "worker: Rust checks" "needs cargo and the wasm32-unknown-unknown target (rustup target add wasm32-unknown-unknown)"
fi
step "worker: tester-keys.py tests" "$py" -I worker/scripts/test_tester_keys.py
if command -v npm >/dev/null 2>&1 && command -v worker-build >/dev/null 2>&1; then
    step "worker: Miniflare tests" bash scripts/ci-worker.sh miniflare
else
    skip "worker: Miniflare tests" "needs npm and worker-build (cargo install --locked worker-build@0.9.0)"
fi

if [ ${#failed[@]} -gt 0 ]; then
    printf '\nFailed: %s\n' "${failed[*]}"
    exit 1
fi
printf '\nAll checks passed.\n'
