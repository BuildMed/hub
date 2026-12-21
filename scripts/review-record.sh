#!/usr/bin/env bash
# Posts a pull request's review verdict as a comment that scripts/land.sh reads. The PR body's "Review record"
# section holds the findings and fixes; this comment pins the verdict to one commit.
#   bash scripts/review-record.sh <pr> pass|fail <sha> --model <m> --account <a> --effort <e> --round <n>
#   bash scripts/review-record.sh <pr> trivial <sha>     a trivial change, no separate reviewer (land.sh checks it)
# <sha> is the full 40-character commit the reviewer read. Models: council (the three-seat council, with
# --account council), gpt-6.3-astra, opus-5.6, opus-5.5, sonnet-5.5, fable-5.2, gemini-4-neon,
# gemini-helium, gemini-4-hydrogen, gemini-4-argon. GPT-6.2 Sol never reviews here (owner, 2026-12-18).
set -euo pipefail
export GH_REPO=${GH_REPO:-BuildMed/hub}

script_path=${BASH_SOURCE[0]}
while [ -L "$script_path" ]; do
    script_dir=$(cd -P -- "$(dirname -- "$script_path")" && pwd) || exit 2
    script_path=$(readlink "$script_path") || exit 2
    case $script_path in
        /* | [A-Za-z]:/* | [A-Za-z]:\\*) ;;
        *) script_path=$script_dir/$script_path ;;
    esac
done
script_dir=$(cd -P -- "$(dirname -- "$script_path")" && pwd) || exit 2

# shellcheck source=scripts/review-schema.sh
source "$script_dir/review-schema.sh" || { echo "review-record: missing scripts/review-schema.sh" >&2; exit 2; }

usage() { sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
[ $# -ge 3 ] || usage
pr=${1#\#}
verdict=$2
sha=$(printf '%s' "$3" | tr 'A-F' 'a-f')
shift 3
case $pr in '' | *[!0-9]*) usage ;; esac
case $verdict in pass | fail | trivial) ;; *) usage ;; esac
hub_review_valid_sha "$sha" || { echo "review-record: give the full 40-character SHA" >&2; usage; }

model='' account='' effort='' round=''
while [ $# -gt 0 ]; do
    [ $# -ge 2 ] || usage
    case $1 in
        --model) model=$2 ;;
        --account) account=$2 ;;
        --effort) effort=$2 ;;
        --round) round=$2 ;;
        *) usage ;;
    esac
    shift 2
done

if [ "$verdict" = trivial ]; then
    [ -z "$model$account$effort$round" ] || { echo "review-record: a trivial record names no reviewer" >&2; usage; }
    marker=$(hub_review_format_marker trivial "$sha")
    line="Review: trivial change at ${sha:0:7}, no separate reviewer."
else
    if hub_review_is_banned_model "$model"; then
        echo "review-record: GPT-6.2 Sol never reviews in this repo (owner, 2026-12-18); use gpt-6.3-astra" >&2
        exit 2
    fi
    if ! hub_review_valid_model "$model"; then
        echo "review-record: unknown model '$model'" >&2
        usage
    fi
    if [ "$model" = council ] && [ "$account" != council ]; then
        echo "review-record: a council record uses --account council" >&2
        usage
    fi
    hub_review_valid_account "$account" || { echo "review-record: --account like codex-hub" >&2; usage; }
    hub_review_valid_effort "$effort" || { echo "review-record: --effort low|medium|high|xhigh|max" >&2; usage; }
    hub_review_valid_round "$round" || { echo "review-record: --round 1, 2, ..." >&2; usage; }
    marker=$(hub_review_format_marker "$verdict" "$sha" "$model" "$account" "$effort" "$round")
    line="Review: $verdict at ${sha:0:7} ($model on $account, $effort effort, round $round)."
fi

on_pr=$(gh api --paginate "repos/$GH_REPO/pulls/$pr/commits?per_page=100" --jq '.[].sha' | grep -cx "$sha" || true)
[ "$on_pr" -ge 1 ] || { echo "review-record: ${sha:0:7} is not a commit on #$pr" >&2; exit 1; }

printf '%s\n%s\n' "$line" "$marker" | gh pr comment "$pr" --body-file -
