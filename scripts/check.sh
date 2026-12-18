#!/usr/bin/env bash
# Runs CI's checks locally. Run it before asking for review. The Rust and licence checks run once Cargo.toml exists.
#   bash scripts/check.sh
set -u
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2
failed=()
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
step "licence script tests" python3 -I scripts/test_licences.py
if [ -f Cargo.toml ]; then
    locked=()
    [ -f Cargo.lock ] && locked=(--locked)
    bash scripts/ci-prepare-frontend.sh
    step "cargo fmt" cargo fmt --all --check
    step "cargo clippy" cargo clippy --workspace --all-targets "${locked[@]}" -- -D warnings
    step "cargo test" cargo test --workspace "${locked[@]}"
    if command -v cargo-deny >/dev/null 2>&1; then step "cargo deny" cargo deny check; else
        skip "cargo deny" "cargo install --locked cargo-deny"; fi
    step "licences of what ships" python3 -I scripts/licences.py check
else
    skip "Rust checks" "no Cargo.toml yet"
fi
step "third-party notices" python3 -I scripts/licences.py notices --check

if [ ${#failed[@]} -gt 0 ]; then
    printf '\nFailed: %s\n' "${failed[*]}"
    exit 1
fi
printf '\nAll checks passed.\n'
