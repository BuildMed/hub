#!/usr/bin/env bash
# Turns on this repo's git hooks (.githooks/) for this clone and all its worktrees.
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
git -C "$root" config core.hooksPath .githooks
printf 'Hooks on: core.hooksPath = .githooks (pre-commit: guard and cargo fmt; pre-push: main protection).\n'
