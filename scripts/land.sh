#!/usr/bin/env bash
# Lands a pull request with a merge commit, then deletes its branch. Refuses unless the PR is open, targets main,
# doesn't conflict, every check on its head is green, and the newest review record passes at the head.
#   bash scripts/land.sh <pr>             merge if green, otherwise say why not
#   bash scripts/land.sh --dry-run <pr>   print the verdict and merge nothing
set -uo pipefail
export GH_REPO=${GH_REPO:-BuildMed/hub}

usage() { sed -n '2,5p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }
dry=0
pr=
while [ $# -gt 0 ]; do
    case $1 in
        --dry-run) dry=1 ;;
        -h | --help) usage ;;
        -*) usage ;;
        *) [ -z "$pr" ] || usage; pr=${1#\#} ;;
    esac
    shift
done
case $pr in '' | *[!0-9]*) usage ;; esac
command -v gh >/dev/null 2>&1 || { echo "land: gh is not installed" >&2; exit 2; }

reasons=()
refuse() { reasons+=("$1"); }
US=$'\x1f'

view=$(gh pr view "$pr" --json state,isDraft,baseRefName,headRefOid,headRefName,isCrossRepository,mergeable,title \
    --jq '[.state, (.isDraft | tostring), .baseRefName, .headRefOid, .headRefName, (.isCrossRepository | tostring), .mergeable, .title] | join("\u001f")') ||
    { echo "land: could not read #$pr" >&2; exit 2; }
IFS=$US read -r state draft base sha branch cross mergeable title <<< "$view"
[[ $sha =~ ^[0-9a-f]{40}$ ]] || { echo "land: could not read #$pr's head commit" >&2; exit 2; }
echo "#$pr \"$title\", head ${sha:0:7} on $branch"

[ "$state" = OPEN ] || refuse "the PR is $state, not open"
[ "$draft" = false ] || refuse "the PR is a draft"
[ "$base" = main ] || refuse "the PR targets $base, not main"
[ "$mergeable" != CONFLICTING ] || refuse "the PR conflicts with main; merge main into the branch first"
[ "$state" != OPEN ] || [ "$mergeable" != UNKNOWN ] || refuse "GitHub hasn't worked out yet whether the PR merges cleanly; try again in a minute"

checks=$(gh api --paginate "repos/$GH_REPO/commits/$sha/check-runs?per_page=100" \
    --jq '.check_runs[] | [.name, .status, (.conclusion // "none")] | join("\u001f")') ||
    { echo "land: could not read the checks on ${sha:0:7}" >&2; exit 2; }
ci_required=0
if gh api --silent "repos/$GH_REPO/contents/.github/workflows/ci.yml?ref=$sha" >/dev/null 2>&1; then ci_required=1; fi
ci_seen=0
echo "Checks on ${sha:0:7}:"
while IFS=$US read -r name status conclusion; do
    [ -n "$name" ] || continue
    if [ "$status" != completed ]; then
        mark=pending
        refuse "$name is $status; wait for it to finish"
    else
        case $conclusion in
            success | skipped | neutral) mark=ok ;;
            *) mark=failed; refuse "$name is $conclusion" ;;
        esac
    fi
    [ "$name" = "CI result" ] && [ "$mark" = ok ] && ci_seen=1
    printf '  %-8s %s (%s)\n' "$mark" "$name" "${conclusion/none/$status}"
done <<< "$checks"
[ -n "$checks" ] || echo "  (none)"
if [ "$ci_required" -eq 1 ] && [ "$ci_seen" -eq 0 ]; then
    refuse "CI hasn't passed on ${sha:0:7} (no green \"CI result\" check)"
fi

# shellcheck disable=SC2016
records=$(gh api --paginate "repos/$GH_REPO/issues/$pr/comments?per_page=100" --jq '.[]
    | select(.author_association == "OWNER" or .author_association == "MEMBER" or .author_association == "COLLABORATOR")
    | . as $c | (.body // "") | split("\n")[] | sub("\r$"; "")
    | select(test("^<!-- hub-review: (pass|fail|trivial) sha=[0-9a-f]{40}( [a-z]+=[A-Za-z0-9.-]+)* -->$"))
    | [$c.created_at, ($c.id | tostring), (capture("hub-review: (?<v>[a-z]+) sha=(?<s>[0-9a-f]{40})") | .v, .s)] | join("\u001f")') ||
    { echo "land: could not read #$pr's comments" >&2; exit 2; }
record=$(sort <<< "$records" | tail -n 1)
if [ -z "$record" ]; then
    refuse "no review record; after the cross-family review, post one with: bash scripts/review-record.sh $pr pass $sha --model gpt-6.3-astra --account codex-hub --effort high --round 1"
else
    IFS=$US read -r _ _ verdict reviewed <<< "$record"
    if [ "$verdict" = fail ]; then
        refuse "the newest review record fails at ${reviewed:0:7}"
    elif [ "$reviewed" != "$sha" ]; then
        refuse "the newest review record is for ${reviewed:0:7}, not the head ${sha:0:7}; review the new commits and record the verdict at the head"
    elif [ "$verdict" = trivial ]; then
        files=$(gh api --paginate "repos/$GH_REPO/pulls/$pr/files?per_page=100" \
            --jq '.[] | [.filename, .status, (.additions + .deletions | tostring)] | join("\u001f")') ||
            { echo "land: could not read #$pr's files" >&2; exit 2; }
        lines=0
        while IFS=$US read -r file fstatus changed; do
            [ -n "$file" ] || continue
            lines=$((lines + changed))
            [ "$fstatus" = modified ] || refuse "a trivial change only modifies existing files; $file is $fstatus"
            case $file in
                .github/* | .githooks/* | scripts/* | deny.toml | about.toml | Cargo.toml | */Cargo.toml | Cargo.lock | \
                    AGENTS.md | CLAUDE.md | .claude/* | licenses/* | */tauri.conf.json | */capabilities/*)
                    refuse "a trivial change can't touch $file (CI, hooks, dependencies, licences, security or agent rules)" ;;
            esac
        done <<< "$files"
        [ "$lines" -le 10 ] || refuse "a trivial change is at most 10 changed lines; this one has $lines"
        echo "Review: trivial at ${sha:0:7} ($lines changed lines)."
    else
        echo "Review: pass at ${sha:0:7}."
    fi
fi

if [ ${#reasons[@]} -gt 0 ]; then
    echo "Refused. #$pr does not land because:"
    printf '  - %s\n' "${reasons[@]}"
    exit 1
fi
if [ "$dry" -eq 1 ]; then
    echo "Green: #$pr would land at ${sha:0:7} (dry run, nothing merged)."
    exit 0
fi

echo "Green: merging #$pr at ${sha:0:7} with a merge commit."
gh pr merge "$pr" --merge --match-head-commit "$sha" || { echo "land: the merge failed" >&2; exit 2; }
echo "Landed #$pr."

if [ "$cross" != true ]; then
    if gh api --silent "repos/$GH_REPO/git/ref/heads/$branch" >/dev/null 2>&1; then
        if gh api --silent -X DELETE "repos/$GH_REPO/git/refs/heads/$branch"; then echo "Deleted $branch on GitHub."; else
            echo "land: could not delete $branch on GitHub; delete it by hand" >&2; fi
    else
        echo "$branch is already gone on GitHub."
    fi
fi

root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel 2>/dev/null) || exit 0
git -C "$root" fetch --quiet --prune origin 2>/dev/null || { echo "land: git fetch failed; clean up $branch locally later" >&2; exit 0; }
git -C "$root" rev-parse -q --verify "refs/heads/$branch" >/dev/null || exit 0
if ! git -C "$root" merge-base --is-ancestor "refs/heads/$branch" origin/main; then
    echo "Kept the local $branch: it has commits that aren't in origin/main."
    exit 0
fi
worktree=$(git -C "$root" worktree list --porcelain | awk -v ref="branch refs/heads/$branch" '/^worktree /{w=substr($0, 10)} $0 == ref {print w}')
if [ -n "$worktree" ]; then
    echo "The local $branch is merged but checked out in $worktree. When that worktree is clean, run:"
    echo "  git worktree remove \"$worktree\" && git branch -d $branch"
else
    git -C "$root" branch -d "$branch" && echo "Deleted the local $branch."
fi
