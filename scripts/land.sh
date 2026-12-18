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

file_exists_at() { # path, ref: 0 present, 1 absent, 2 unreadable
    local err
    err=$(gh api --silent "repos/$GH_REPO/contents/$1?ref=$2" 2>&1 >/dev/null) && return 0
    grep -q 'HTTP 404' <<< "$err" && return 1
    echo "land: could not read $1 at $2 from GitHub: $err" >&2
    return 2
}

checks=$(gh api --paginate "repos/$GH_REPO/commits/$sha/check-runs?per_page=100&filter=latest" \
    --jq '.check_runs[] | [.name, .status, (.conclusion // "none")] | join("\u001f")') ||
    { echo "land: could not read the checks on ${sha:0:7}" >&2; exit 2; }
statuses=$(gh api --paginate "repos/$GH_REPO/commits/$sha/status?per_page=100" \
    --jq '.statuses[] | [.context, .state] | join("\u001f")') ||
    { echo "land: could not read the commit statuses on ${sha:0:7}" >&2; exit 2; }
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
    printf '  %-8s %s (%s)\n' "$mark" "$name" "${conclusion/none/$status}"
done <<< "$checks"
while IFS=$US read -r context cstate; do
    [ -n "$context" ] || continue
    case $cstate in
        success) mark=ok ;;
        pending) mark=pending; refuse "status $context is pending; wait for it" ;;
        *) mark=failed; refuse "status $context is $cstate" ;;
    esac
    printf '  %-8s %s (status: %s)\n' "$mark" "$context" "$cstate"
done <<< "$statuses"
[ -n "$checks$statuses" ] || echo "  (none)"

behind=$(gh api "repos/$GH_REPO/compare/main...$sha" --jq .behind_by) ||
    { echo "land: could not compare ${sha:0:7} with main" >&2; exit 2; }
[ "$behind" = 0 ] ||
    refuse "the branch is $behind commit(s) behind main, so its CI didn't run on what main has now; merge main into the branch, push, and let CI pass again"

ci_required=0
for ref in main "$sha"; do
    file_exists_at .github/workflows/ci.yml "$ref"; rc=$?
    [ "$rc" -ne 2 ] || exit 2
    [ "$rc" -ne 0 ] || ci_required=1
done
if [ "$ci_required" -eq 1 ]; then
    ci_run=$(gh api "repos/$GH_REPO/actions/runs?head_sha=$sha&per_page=100" --jq '
        [.workflow_runs[] | select(.path == ".github/workflows/ci.yml" and .event == "pull_request")] | max_by(.run_number) // empty
        | [.status, (.conclusion // "none"), .html_url] | join("\u001f")') ||
        { echo "land: could not read the CI runs on ${sha:0:7}" >&2; exit 2; }
    IFS=$US read -r ci_status ci_conclusion ci_url <<< "$ci_run"
    if [ -z "$ci_run" ]; then
        refuse "CI (.github/workflows/ci.yml) hasn't run on ${sha:0:7}"
    elif [ "$ci_status" != completed ] || [ "$ci_conclusion" != success ]; then
        refuse "CI on ${sha:0:7} is ${ci_status}/${ci_conclusion}, not completed/success ($ci_url)"
    else
        echo "CI: passed on ${sha:0:7} ($ci_url)"
    fi
fi

# A pass or fail record names its reviewer in full; a trivial record names none. Markers inside code fences, and
# comments from anyone but the owner, members and collaborators, don't count.
# shellcheck disable=SC2016
records=$(gh api --paginate "repos/$GH_REPO/issues/$pr/comments?per_page=100" --jq '
    def models: "council|gpt-6\\.3-astra|opus-5\\.5|sonnet-5\\.5|fable-5\\.2|gemini-4-neon|gemini-4-hydrogen|gemini-4-argon";
    def full: "^<!-- hub-review: (pass|fail) sha=[0-9a-f]{40} model=(" + models + ") account=[a-z0-9][a-z0-9-]* effort=(low|medium|high|xhigh|max) round=[1-9][0-9]* -->$";
    def bare: "^<!-- hub-review: trivial sha=[0-9a-f]{40} -->$";
    .[]
    | select(.author_association == "OWNER" or .author_association == "MEMBER" or .author_association == "COLLABORATOR")
    | . as $c
    | reduce ((.body // "") | split("\n")[] | sub("\r$"; "")) as $line ({fence: false, found: []};
        if ($line | test("^ {0,3}(```|~~~)")) then .fence = (.fence | not)
        elif .fence then .
        elif ($line | test(full)) or ($line | test(bare)) then .found += [$line]
        else . end)
    | .found[]
    | [$c.created_at, ($c.id | tostring), (capture("hub-review: (?<v>[a-z]+) sha=(?<s>[0-9a-f]{40})") | .v, .s)]
    | join("\u001f")') ||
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
            --jq '.[] | [.filename, .status, (.additions + .deletions | tostring), (if .patch == null then "nopatch" else "patch" end)] | join("\u001f")') ||
            { echo "land: could not read #$pr's files" >&2; exit 2; }
        lines=0
        count=0
        while IFS=$US read -r file fstatus changed patch; do
            [ -n "$file" ] || continue
            count=$((count + 1))
            lines=$((lines + changed))
            [ "$fstatus" = modified ] || refuse "a trivial change only modifies existing files; $file is $fstatus"
            [ "$patch" = patch ] || refuse "a trivial change is text only; $file has no text diff"
            case $file in
                licenses/* | .claude/* | .github/* | .githooks/* | scripts/* | AGENTS.md | CLAUDE.md | LICENSE*)
                    refuse "a trivial change can't touch $file (CI, hooks, licences or agent rules)" ;;
                *.md | *.rs | *.css | *.html | *.txt) ;;
                *) refuse "a trivial change touches only .md, .rs, .css, .html or .txt files; $file is none of those" ;;
            esac
        done <<< "$files"
        [ "$count" -gt 0 ] || refuse "GitHub listed no changed files for #$pr"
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
merged=$(gh pr view "$pr" --json state,headRefOid --jq '[.state, .headRefOid] | join("\u001f")') ||
    { echo "land: could not confirm the merge of #$pr" >&2; exit 2; }
IFS=$US read -r merged_state merged_head <<< "$merged"
if [ "$merged_state" != MERGED ] || [ "$merged_head" != "$sha" ]; then
    echo "land: #$pr is $merged_state at ${merged_head:0:7} after the merge call; not deleting its branch" >&2
    exit 2
fi
echo "Landed #$pr."

root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel 2>/dev/null) || root=
if [ "$cross" = true ]; then
    echo "#$pr came from a fork; its branch isn't ours to delete, here or on GitHub."
    exit 0
fi
remote=$(gh api "repos/$GH_REPO/git/ref/heads/$branch" --jq .object.sha 2>/dev/null) || remote=
if [ -z "$remote" ]; then
    echo "$branch is already gone on GitHub."
elif [ "$remote" != "$sha" ]; then
    echo "Kept $branch on GitHub: it moved to ${remote:0:7} after the merged ${sha:0:7}."
elif [ -n "$root" ] && git -C "$root" push --quiet --no-verify --force-with-lease="refs/heads/$branch:$sha" origin \
        ":refs/heads/$branch"; then
    echo "Deleted $branch on GitHub (only because it was still at ${sha:0:7})."
else
    echo "land: could not delete $branch on GitHub at ${sha:0:7}; check it and delete it by hand" >&2
fi

[ -n "$root" ] || exit 0
[ "$branch" != main ] || exit 0
git -C "$root" fetch --quiet --prune origin 2>/dev/null || { echo "land: git fetch failed; clean up $branch locally later" >&2; exit 0; }
if git -C "$root" symbolic-ref -q "refs/heads/$branch" >/dev/null; then
    echo "Kept the local $branch: it is a symbolic ref, and deleting it could delete what it points at."
    exit 0
fi
local_sha=$(git -C "$root" rev-parse -q --verify "refs/heads/$branch") || exit 0
if [ "$local_sha" != "$sha" ]; then
    echo "Kept the local $branch: it is at ${local_sha:0:7}, not the merged ${sha:0:7}."
    exit 0
fi
# git branch -d refuses a branch that a bisect or rebase is using; update-ref doesn't check, so this does.
busy=
while IFS= read -r w; do
    for f in BISECT_LOG rebase-merge rebase-apply; do
        p=$(git -C "$w" rev-parse --git-path "$f" 2>/dev/null) || { busy=$w; break; }
        case $p in /*) ;; *) p=$w/$p ;; esac
        [ ! -e "$p" ] || { busy=$w; break; }
    done
    [ -z "$busy" ] || break
done < <(git -C "$root" worktree list --porcelain | sed -n 's/^worktree //p')
if [ -n "$busy" ]; then
    echo "Kept the local $branch: $busy has a bisect or rebase in progress (or couldn't be read). Afterwards, run:"
    echo "  git update-ref --no-deref -d refs/heads/$branch $sha"
    exit 0
fi
worktree=$(git -C "$root" worktree list --porcelain | awk -v ref="branch refs/heads/$branch" '/^worktree /{w=substr($0, 10)} $0 == ref {print w}')
if [ -n "$worktree" ]; then
    echo "The local $branch is merged but checked out in $worktree. When that worktree is clean, run:"
    echo "  git worktree remove \"$worktree\" && git update-ref --no-deref -d refs/heads/$branch $sha"
elif git -C "$root" update-ref --no-deref -d "refs/heads/$branch" "$sha"; then
    git -C "$root" config --remove-section "branch.$branch" 2>/dev/null || true
    echo "Deleted the local $branch (it was at the merged ${sha:0:7})."
else
    echo "land: #$pr landed, but the local $branch could not be deleted; delete it by hand" >&2
fi
exit 0
