#!/usr/bin/env bash
# The public-repo guard: secrets, key files, large files and screenshots. The pre-commit hook runs it on the
# index; CI runs it on every commit a pull request or a push to main adds, so it holds even without the hooks.
#   bash scripts/guard.sh --staged          check what is staged (the pre-commit hook)
#   bash scripts/guard.sh --range A..B      check every file the commits from A to B add or change (CI)
set -u
export LC_ALL=C

usage() { sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

mode=
range=
case ${1:-} in
    --staged) [ $# -eq 1 ] || usage; mode=staged ;;
    --range) [ $# -eq 2 ] || usage; mode=range; range=$2 ;;
    *) usage ;;
esac

root=$(git rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2

max_bytes=$((5 * 1024 * 1024))
image_paths_file=.githooks/image-paths

fail=0
report() {
    printf 'guard: %s\n' "$1" >&2
    fail=1
}

if [ "$mode" = staged ]; then
    raw() { git diff --cached --raw --no-abbrev --no-renames --diff-filter=ACMR -z; }
    added_lines() { git diff --cached --no-renames -U0 --no-color --diff-filter=ACMR; }
    image_rules() { [ -f "$image_paths_file" ] && cat "$image_paths_file"; }
else
    base=${range%%..*}
    head=${range##*..}
    [ -n "$base" ] && [ -n "$head" ] && [ "$range" != "$base" ] || usage
    git cat-file -e "$base^{commit}" 2>/dev/null || { echo "guard: $base is not a commit in this clone" >&2; exit 2; }
    git cat-file -e "$head^{commit}" 2>/dev/null || { echo "guard: $head is not a commit in this clone" >&2; exit 2; }
    commits=$(git rev-list --no-merges "$base..$head") || exit 2
    raw() {
        local c
        for c in $commits; do
            git diff-tree --root --no-commit-id --no-renames -r --raw --no-abbrev --diff-filter=ACMR -z "$c"
        done
    }
    added_lines() {
        local c
        for c in $commits; do
            git diff-tree --root --no-commit-id --no-renames -r -p -U0 --no-color --diff-filter=ACMR "$c"
        done
    }
    image_rules() { git show "$head:$image_paths_file" 2>/dev/null; }
fi

paths=()
blobs=()
declare -A seen_path=()
while IFS= read -r -d '' meta && IFS= read -r -d '' path; do
    read -r _ _ _ blob _ <<< "$meta"
    blobs+=("$blob $path")
    [ -n "${seen_path[$path]:-}" ] && continue
    seen_path[$path]=1
    paths+=("$path")
done < <(raw)

blocked_names='(^|/)(\.env(\.[^/]*)?|[^/]*\.(pem|key|p12|pfx|keystore|jks|ovpn|kdbx|age)|id_(rsa|dsa|ecdsa|ed25519)(\.pub)?|credentials([._-][^/]*)?\.json|service[-_]account[^/]*\.json|secrets?\.(json|ya?ml|toml|txt)|\.npmrc|\.pypirc|\.netrc|\.git-credentials|\.dev\.vars|wrangler\.secrets?\.[^/]*)$'
allowed_names='(^|/)(\.env|\.dev\.vars)\.(example|sample|template)$'
image_exts='\.(png|jpe?g|gif|webp|bmp|tiff?|heic|avif|ico|svg|psd)$'
screenshot_names='(screen[ _-]?shot|screen[ _-]?cap(ture)?|snip(ping)?[ _-]|clipboard|capture[ _-]?[0-9])'

image_dirs=()
while IFS= read -r rule || [ -n "$rule" ]; do
    case "$rule" in '' | \#*) continue ;; esac
    image_dirs+=("$rule")
done < <(image_rules)

shopt -s nocasematch
for path in "${paths[@]+"${paths[@]}"}"; do
    if [[ $path =~ $blocked_names ]] && ! [[ $path =~ $allowed_names ]]; then
        report "blocked file name (secrets and keys never enter this public repo): $path"
    fi
    if [[ $path =~ $image_exts ]]; then
        base_name=${path##*/}
        if [[ $base_name =~ $screenshot_names ]]; then
            report "screenshot: $path. Post screenshots on the pull request, never in the repo."
        else
            ok=0
            for dir in "${image_dirs[@]+"${image_dirs[@]}"}"; do
                [[ "$path" == "$dir"* ]] && ok=1
            done
            [ "$ok" -eq 1 ] ||
                report "image outside the first-party art folders in $image_paths_file: $path. Screenshots go on the pull request; first-party or CC0/CC-BY art goes in a listed folder."
        fi
    fi
done
shopt -u nocasematch

patterns=(
    '(^|[^[:alnum:]_])gh[pousr]_[A-Za-z0-9]{36,}'
    '(^|[^[:alnum:]_])github_pat_[A-Za-z0-9_]{40,}'
    '(^|[^[:alnum:]_])sk-ant-[A-Za-z0-9_-]{20,}'
    '(^|[^[:alnum:]_])sk-(proj-)?[A-Za-z0-9_-]{32,}'
    '(^|[^[:alnum:]_])AKIA[0-9A-Z]{16}'
    '(^|[^[:alnum:]_])ASIA[0-9A-Z]{16}'
    '(^|[^[:alnum:]_])AIza[0-9A-Za-z_-]{35}'
    '(^|[^[:alnum:]_])xox[abprs]-[A-Za-z0-9-]{10,}'
    '-----BEGIN [A-Z ]*PRIVATE KEY-----'
    '"private_key"[[:space:]]*:'
    'untrusted comment: (rsign|minisign) (encrypted )?secret key'
    'dW50cnVzdGVkIGNvbW1lbnQ6I(HJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5|G1pbmlzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5|G1pbmlzaWduIHNlY3JldCBrZXk)'
    '(TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)?|CLOUDFLARE_API_TOKEN|CF_API_TOKEN|R2_(ACCESS_KEY_ID|SECRET_ACCESS_KEY)|AWS_SECRET_ACCESS_KEY)[[:space:]]*[:=][[:space:]]*["'"'"']?[A-Za-z0-9_/+=-]{16,}'
    '(^|[^[:alnum:]_])bmhub_tk_[A-Za-z0-9_-]{16,}'
    '(api[_-]?key|secret|password|passwd|token)[[:space:]]*[:=][[:space:]]*["'"'"'][^"'"'"'[:space:]]{12,}["'"'"']'
)
added=""
current=
while IFS= read -r diff_line; do
    case $diff_line in
        "diff --git "*) current= ;;
        "+++ b/"*) current=${diff_line#+++ b/}; continue ;;
        "+++ "*) current=; continue ;;
    esac
    [ "$current" = scripts/guard.sh ] && continue
    [[ $diff_line == +* ]] && added+="${diff_line:1}"$'\n'
done < <(added_lines)
for pattern in "${patterns[@]}"; do
    while IFS= read -r line; do
        if [[ $line =~ $pattern ]]; then
            report "possible secret matching /$pattern/"
            break
        fi
    done <<< "$added"
done

declare -A seen_blob=()
for entry in "${blobs[@]+"${blobs[@]}"}"; do
    blob=${entry%% *}
    path=${entry#* }
    [ -n "${seen_blob[$blob]:-}" ] && continue
    seen_blob[$blob]=1
    size=$(git cat-file -s "$blob" 2>/dev/null) || continue
    if [ "$size" -gt "$max_bytes" ]; then
        report "file over 5 MiB: $path ($size bytes). Generated or large binaries stay out of git."
    fi
done

if [ "$fail" -ne 0 ]; then
    printf 'guard: refused. Remove the file or the secret (and rotate a leaked secret at once), then try again.\n' >&2
    exit 1
fi
exit 0
