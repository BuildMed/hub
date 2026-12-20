#!/usr/bin/env bash
# The public-repo guard: secrets, key files, large files and screenshots. The pre-commit hook runs it on the
# index; CI runs it on every commit a pull request or a push to main adds, so it holds even without the hooks.
#   bash scripts/guard.sh --staged          check what is staged (the pre-commit hook)
#   bash scripts/guard.sh --range A..B      check every commit from A to B, merges included (CI)
# Runs on bash 3.2 (stock macOS) and Git Bash. Any git error refuses rather than passes.
set -u
export LC_ALL=C

usage() { sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
die() { printf 'guard: %s; refused.\n' "$1" >&2; exit 2; }

mode=
range=
case ${1:-} in
    --staged) [ $# -eq 1 ] || usage; mode=staged ;;
    --range) [ $# -eq 2 ] || usage; mode=range; range=$2 ;;
    *) usage ;;
esac

root=$(git rev-parse --show-toplevel) || exit 2
cd "$root" || exit 2
tmp=$(mktemp -d) || exit 2
trap 'rm -rf "$tmp"' EXIT

max_bytes=$((5 * 1024 * 1024))
image_paths_file=.githooks/image-paths
fail=0
report() {
    printf 'guard: %s\n' "$1" >&2
    fail=1
}

: > "$tmp/raw"
: > "$tmp/patch"
if [ "$mode" = staged ]; then
    git diff --cached --raw --no-abbrev --no-renames --diff-filter=ACMR -z > "$tmp/raw" || die "git diff --cached failed"
    git diff --cached --no-renames -U0 --no-color --no-ext-diff --text --no-textconv --diff-filter=ACMR > "$tmp/patch" ||
        die "git diff --cached failed"
    if git cat-file -e ":$image_paths_file" 2>/dev/null; then
        git show ":$image_paths_file" > "$tmp/images" || die "can't read the staged $image_paths_file"
    else
        : > "$tmp/images"
    fi
else
    base=${range%%..*}
    head=${range##*..}
    { [ -n "$base" ] && [ -n "$head" ] && [ "$range" != "$base" ]; } || usage
    git cat-file -e "$base^{commit}" 2>/dev/null || die "$base is not a commit in this clone"
    git cat-file -e "$head^{commit}" 2>/dev/null || die "$head is not a commit in this clone"
    git rev-list "$base..$head" > "$tmp/commits" || die "git rev-list $range failed"
    while IFS= read -r commit; do
        parents=$(git rev-list --parents -n 1 "$commit") || die "can't read the parents of $commit"
        # shellcheck disable=SC2086
        set -- $parents
        if [ $# -ge 2 ]; then
            from=$2
        else
            from=$(git hash-object -t tree /dev/null) || die "can't make the empty tree"
        fi
        git diff-tree -r --no-commit-id --no-renames --raw --no-abbrev --diff-filter=ACMR -z "$from" "$commit" \
            >> "$tmp/raw" || die "git diff-tree $commit failed"
        git diff-tree -r --no-commit-id --no-renames -p -U0 --no-color --no-ext-diff --text --no-textconv --diff-filter=ACMR \
            "$from" "$commit" >> "$tmp/patch" || die "git diff-tree $commit failed"
    done < "$tmp/commits"
    if git cat-file -e "$head:$image_paths_file" 2>/dev/null; then
        git show "$head:$image_paths_file" > "$tmp/images" || die "can't read $image_paths_file at $head"
    else
        : > "$tmp/images"
    fi
fi

: > "$tmp/blobs"
seen_paths=$'\n'
paths=()
while IFS= read -r -d '' meta && IFS= read -r -d '' path; do
    blob=$(printf '%s' "$meta" | awk '{ print $4 }')
    printf '%s %s\n' "$blob" "$path" >> "$tmp/blobs"
    case $seen_paths in *$'\n'"$path"$'\n'*) continue ;; esac
    seen_paths+="$path"$'\n'
    paths+=("$path")
done < "$tmp/raw"

blocked_names='(^|/)(\.env(\.[^/]*)?|\.dev\.vars(\.[^/]*)?|[^/]*\.(pem|key|p12|pfx|keystore|jks|ovpn|kdbx|age)|id_(rsa|dsa|ecdsa|ed25519)(\.pub)?|credentials([._-][^/]*)?\.json|service[-_]account[^/]*\.json|secrets?\.(json|ya?ml|toml|txt)|\.aws/credentials|\.npmrc|\.pypirc|\.netrc|\.git-credentials|wrangler\.secrets?\.[^/]*)$'
allowed_names='(^|/)(\.env|\.dev\.vars)\.(example|sample|template)$'
image_exts='\.(png|jpe?g|gif|webp|bmp|tiff?|heic|avif|ico|svg|psd)$'
raster_exts='\.(png|jpe?g|gif|webp|bmp|tiff?|heic|avif)$'
screenshot_names='(screen[ _-]?shot|screen[ _-]?cap(ture)?|snip(ping)?[ _-]?(tool)?[ _-]?[0-9]|capture[ _-]?[0-9])'

image_dirs=()
while IFS= read -r rule || [ -n "$rule" ]; do
    case "$rule" in '' | \#*) continue ;; esac
    image_dirs+=("$rule")
done < "$tmp/images"

image_magic_kind() { # hex of first 16 bytes, byte size -> prints raster, other, or nothing
    local hex=$1 size=$2
    case $hex in
        89504e470d0a1a0a*) printf 'raster' ;;
        ffd8ff*) [ "$size" -ge 4 ] && printf 'raster' ;;
        474946383761* | 474946383961*) printf 'raster' ;;
        52494646????????57454250*) printf 'raster' ;;
        424d????????00000000*) [ "$size" -ge 26 ] && printf 'raster' ;;
        49492a00* | 4d4d002a*) [ "$size" -ge 8 ] && printf 'raster' ;;
        ????????6674797061766966* | ????????6674797061766973* | \
        ????????6674797068656963* | ????????6674797068656978* | \
        ????????6674797068657663* | ????????6674797068657678* | \
        ????????667479706d696631* | ????????667479706d736631*) printf 'raster' ;;
        00000100*)
            if [ "$size" -ge 22 ] && [ "${hex:8:4}" != 0000 ]; then printf 'other'; fi ;;
        384250530001* | 384250530002*) printf 'other' ;;
        69636e73*) [ "$size" -ge 8 ] && printf 'other' ;;
    esac
}

ext_image_reported=$'\n'
shopt -s nocasematch
for path in "${paths[@]+"${paths[@]}"}"; do
    if [[ $path =~ $blocked_names ]] && ! [[ $path =~ $allowed_names ]]; then
        report "blocked file name (secrets and keys never enter this public repo): $path"
    fi
    if [[ $path =~ $image_exts ]]; then
        base_name=${path##*/}
        if [[ $base_name =~ $raster_exts ]] && [[ $base_name =~ $screenshot_names ]]; then
            report "screenshot: $path. Post screenshots on the pull request, never in the repo."
            ext_image_reported+="$path"$'\n'
        else
            ok=0
            for dir in "${image_dirs[@]+"${image_dirs[@]}"}"; do
                case $path in "$dir"*) ok=1 ;; esac
            done
            if [ "$ok" -ne 1 ]; then
                report "image outside the first-party art folders in $image_paths_file: $path. Screenshots go on the pull request; first-party or CC0/CC-BY art goes in a listed folder."
                ext_image_reported+="$path"$'\n'
            fi
        fi
    fi
done
shopt -u nocasematch

sed -n -e '/^+++ /d' -e 's/^+//p' "$tmp/patch" > "$tmp/added" || die "can't read the diff"

seen_blobs=$'\n'
raster_blobs=$'\n'
other_image_blobs=$'\n'
while IFS= read -r entry; do
    blob=${entry%% *}
    path=${entry#* }
    case $seen_blobs in *$'\n'"$blob"$'\n'*) continue ;; esac
    seen_blobs+="$blob"$'\n'
    size=$(git cat-file -s "$blob") || die "can't read $path ($blob)"
    if [ "$size" -gt "$max_bytes" ]; then
        report "file over 5 MiB: $path ($size bytes). Generated or large binaries stay out of git."
        continue
    fi
    git cat-file blob "$blob" > "$tmp/blob" || die "can't read $path ($blob)"
    head16=$(head -c 16 "$tmp/blob" | od -An -tx1 | tr -d ' \n') || die "can't read $path ($blob)"
    magic=$(image_magic_kind "$head16" "$size")
    case $magic in
        raster) raster_blobs+="$blob"$'\n' ;;
        other) other_image_blobs+="$blob"$'\n' ;;
    esac
    bom=${head16:0:4}
    case $bom in
        fffe)
            if iconv -f UTF-16LE -t UTF-8 "$tmp/blob" > "$tmp/u16" 2>/dev/null; then
                { tr -d '\0' < "$tmp/u16" && printf '\n'; } >> "$tmp/added"
            else
                report "can't read $path as UTF-16; refused so it can't hide a secret"
            fi ;;
        feff)
            if iconv -f UTF-16BE -t UTF-8 "$tmp/blob" > "$tmp/u16" 2>/dev/null; then
                { tr -d '\0' < "$tmp/u16" && printf '\n'; } >> "$tmp/added"
            else
                report "can't read $path as UTF-16; refused so it can't hide a secret"
            fi ;;
        *)
            if [ "$size" -ge 2 ]; then
                tr -d '\0' < "$tmp/blob" > "$tmp/nonul" || die "can't scan $path ($blob)"
                stripped=$(wc -c < "$tmp/nonul" | tr -d ' ') || die "can't scan $path ($blob)"
                if [ "$stripped" -lt "$size" ]; then
                    le_ok=0
                    be_ok=0
                    if [ $((size % 2)) -eq 0 ]; then
                        if iconv -f UTF-16LE -t UTF-8 "$tmp/blob" > "$tmp/u16" 2>/dev/null; then
                            { tr -d '\0' < "$tmp/u16" && printf '\n'; } >> "$tmp/added"
                            le_ok=1
                        fi
                        if iconv -f UTF-16BE -t UTF-8 "$tmp/blob" > "$tmp/u16" 2>/dev/null; then
                            { tr -d '\0' < "$tmp/u16" && printf '\n'; } >> "$tmp/added"
                            be_ok=1
                        fi
                    fi
                    if [ "$le_ok" -eq 0 ] || [ "$be_ok" -eq 0 ]; then
                        { cat "$tmp/nonul" && printf '\n'; } >> "$tmp/added"
                    fi
                fi
            fi ;;
    esac
done < "$tmp/blobs"

shopt -s nocasematch
while IFS= read -r entry; do
    blob=${entry%% *}
    path=${entry#* }
    case $ext_image_reported in *$'\n'"$path"$'\n'*) continue ;; esac
    magic=
    case $raster_blobs in *$'\n'"$blob"$'\n'*) magic=raster ;; esac
    if [ -z "$magic" ]; then
        case $other_image_blobs in *$'\n'"$blob"$'\n'*) magic=other ;; esac
    fi
    [ -n "$magic" ] || continue
    base_name=${path##*/}
    if [ "$magic" = raster ] && [[ $base_name =~ $screenshot_names ]]; then
        report "screenshot (image signature): $path. Post screenshots on the pull request, never in the repo."
        ext_image_reported+="$path"$'\n'
    else
        ok=0
        for dir in "${image_dirs[@]+"${image_dirs[@]}"}"; do
            case $path in "$dir"*) ok=1 ;; esac
        done
        if [ "$ok" -ne 1 ]; then
            report "image outside the first-party art folders in $image_paths_file (image signature): $path. Screenshots go on the pull request; first-party or CC0/CC-BY art goes in a listed folder."
            ext_image_reported+="$path"$'\n'
        fi
    fi
done < "$tmp/blobs"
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
    '"private_key"[[:space:]]*:[[:space:]]*"[^"]{16,}'
    'untrusted comment: (rsign|minisign) (encrypted )?secret key'
    'dW50cnVzdGVkIGNvbW1lbnQ6I(HJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5|G1pbmlzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5|G1pbmlzaWduIHNlY3JldCBrZXk|HJzaWduIHNlY3JldCBrZXk)'
    '(^|[^[:alnum:]_])bmhub_tk_[A-Za-z0-9_-]{16,}'
)
# shellcheck disable=SC2016
placeholder_value='^[${<]'
generic='(api[_-]?key|secret|password|passwd|token)["'"'"']?[[:space:]]*[:=][[:space:]]*["'"'"']([^"'"'"'[:space:]]{12,})["'"'"']'
credential_names='(TAURI_SIGNING_PRIVATE_KEY(_PASSWORD)?|CLOUDFLARE_API_TOKEN|CF_API_TOKEN|R2_(ACCESS_KEY_ID|SECRET_ACCESS_KEY)|AWS_(ACCESS_KEY_ID|SECRET_ACCESS_KEY|SESSION_TOKEN))["'"'"']?[[:space:]]*[:=][[:space:]]*["'"'"']?[A-Za-z0-9_/+=-]{16,}'
for pattern in "${patterns[@]}"; do
    if grep -aEq -e "$pattern" "$tmp/added"; then
        report "possible secret matching /$pattern/"
    else
        [ $? -eq 1 ] || die "grep failed"
    fi
done
if grep -aEiq -e "$credential_names" "$tmp/added"; then
    report "possible secret assigned to a signing, Cloudflare, R2 or AWS credential name"
else
    [ $? -eq 1 ] || die "grep failed"
fi
grep -aEi -e "$generic" "$tmp/added" > "$tmp/generic"
[ $? -le 1 ] || die "grep failed"
shopt -s nocasematch
# Microsoft's public Common Controls v6 assembly token, which every Windows app manifest that uses them names
# (apps/hub/src-tauri/windows-app-manifest.xml). Only this exact attribute is exempt; the rest of the line is checked.
common_controls_token='publicKeyToken="6595b64144ccf1df"'
while IFS= read -r line || [ -n "$line" ]; do
    line=${line//"$common_controls_token"/}
    if [[ $line =~ $generic ]]; then
        value=${BASH_REMATCH[2]}
        if [[ $value =~ [0-9] ]] && [[ $value =~ [A-Za-z] ]] && ! [[ $value =~ $placeholder_value ]]; then
            report "possible secret assigned to a key, password or token name"
            break
        fi
    fi
done < "$tmp/generic"
shopt -u nocasematch

if [ "$fail" -ne 0 ]; then
    printf 'guard: refused. Remove the file or the secret (and rotate a leaked secret at once), then try again.\n' >&2
    exit 1
fi
exit 0
