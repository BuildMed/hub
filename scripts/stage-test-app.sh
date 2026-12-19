#!/usr/bin/env bash
# Stages one version of the Hub Test App as a build folder: the executable, that version's files from
# apps/hub-test-app/builds/<version>/, and the app's third-party notices. The publish tool (#10) chunks and signs a
# folder like this; this script only copies files.
#   cargo build -p hub-test-app --release --locked
#   bash scripts/stage-test-app.sh <version: v1 | v2> <built executable> <new or empty output folder>
# On Windows the executable is target/release/hub-test-app.exe.
set -eu
root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
usage() { sed -n '2,7p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
die() { echo "stage-test-app: $*" >&2; exit 1; }

[ $# -eq 3 ] || usage
version=$1 exe=$2 out=$3
app="$root/apps/hub-test-app"
# Only a plain version folder name, so a path like v1/.. can't stage something else.
case $version in v[1-9] | v[1-9][0-9]) ;; *) usage ;; esac
[ -d "$app/builds/$version" ] || die "no files for $version in apps/hub-test-app/builds/"
name=$(basename "$exe")
case $name in hub-test-app | hub-test-app.exe) ;; *) die "expected the built hub-test-app executable, got $exe" ;; esac
[ -f "$exe" ] || die "$exe doesn't exist; build it first"
if [ -e "$out" ]; then
    [ -d "$out" ] || die "$out isn't a folder"
    [ -z "$(ls -A "$out")" ] || die "$out isn't empty"
fi

mkdir -p "$out"
cp "$exe" "$out/$name"
cp -R "$app/builds/$version/." "$out/"
cp "$app/THIRD-PARTY-NOTICES.txt" "$out/"
echo "stage-test-app: staged $version in $out:"
(cd "$out" && find . -type f | sed 's|^\./|  |' | sort)
