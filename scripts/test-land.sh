#!/usr/bin/env bash
# Scratch-repo tests for scripts/review-schema.sh, scripts/review-record.sh and scripts/land.sh
# (schema validation, auto-deleted remote branches, and local cleanup with symbolic refs, bisect/rebase
# in linked worktrees, checked-out worktrees, and prunable worktree entries).
set -u
src=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
if ! command -v jq >/dev/null 2>&1; then
    echo "test-land: jq is not installed; skipping land.sh tests." >&2
    exit 0
fi

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

passed=0
failed=0
ok() { passed=$((passed + 1)); printf 'ok    %s\n' "$1"; }
bad() { failed=$((failed + 1)); printf 'FAIL  %s\n' "$1"; }

# 1. Shared review schema tests --------------------------------------------------------------------------------------

# shellcheck source=scripts/review-schema.sh
source "$src/scripts/review-schema.sh"

sha_a=$(printf 'a%.0s' {1..40})
review_jq=$(hub_review_jq_filter)

schema_ok=1
for m in "${HUB_REVIEW_MODELS[@]}"; do
    acct=codex-hub
    [ "$m" = council ] && acct=council
    marker=$(hub_review_format_marker pass "$sha_a" "$m" "$acct" high 1)
    json=$(jq -n --arg body "$marker" '[{created_at:"2026-12-20T00:00:00Z", id:1, author_association:"OWNER", body:$body}]')
    got=$(jq -r "$review_jq" <<< "$json")
    if [ "$got" != "$(printf '2026-12-20T00:00:00Z\x1f1\x1fpass\x1f%s' "$sha_a")" ]; then
        schema_ok=0
        bad "review-schema jq filter should accept model $m (got: $got)"
    fi
done
[ "$schema_ok" -eq 1 ] && ok "review-schema jq filter accepts every model in HUB_REVIEW_MODELS"

trivial_marker=$(hub_review_format_marker trivial "$sha_a")
trivial_json=$(jq -n --arg body "$trivial_marker" '[{created_at:"2026-12-20T00:00:00Z", id:2, author_association:"MEMBER", body:$body}]')
got=$(jq -r "$review_jq" <<< "$trivial_json")
if [ "$got" = "$(printf '2026-12-20T00:00:00Z\x1f2\x1ftrivial\x1f%s' "$sha_a")" ]; then
    ok "review-schema jq filter accepts trivial marker"
else
    bad "review-schema jq filter should accept trivial marker (got: $got)"
fi

bad_comments=$(jq -n --arg sha "$sha_a" --arg ok "$(hub_review_format_marker pass "$sha_a" gpt-6.3-astra codex-hub high 1)" '
[
  {created_at:"2026-12-20T00:00:01Z", id:10, author_association:"NONE", body:$ok},
  {created_at:"2026-12-20T00:00:02Z", id:11, author_association:"OWNER", body:("```\n" + $ok + "\n```")},
  {created_at:"2026-12-20T00:00:03Z", id:12, author_association:"OWNER", body:("~~~\n" + $ok + "\n~~~")},
  {created_at:"2026-12-20T00:00:04Z", id:13, author_association:"OWNER", body:("<!-- hub-review: pass sha=" + $sha + " model=gpt-6.2-sol account=codex-hub effort=high round=1 -->")}
]')
got=$(jq -r "$review_jq" <<< "$bad_comments")
if [ -z "$got" ]; then
    ok "review-schema jq filter ignores non-collaborators, fenced markers and banned model"
else
    bad "review-schema jq filter should ignore invalid comments (got: $got)"
fi

# 2. Mock gh + scratch repo harness ----------------------------------------------------------------------------------

mock_bin=$work/bin
state_dir=$work/state
mkdir -p "$mock_bin" "$state_dir"

cat > "$mock_bin/gh" <<'MOCK_GH'
#!/usr/bin/env bash
set -u
state_dir=${MOCK_GH_STATE:?}
remote_repo=${MOCK_GH_REMOTE:?}
branch=$(cat "$state_dir/branch")
sha=$(cat "$state_dir/sha")

case "$1 ${2:-}" in
    "pr view")
        if [ -f "$state_dir/merged" ]; then
            printf 'MERGED\x1f%s\n' "$sha"
        else
            printf 'OPEN\x1ffalse\x1fmain\x1f%s\x1f%s\x1ffalse\x1fMERGEABLE\x1fTest PR\n' "$sha" "$branch"
        fi
        exit 0 ;;
    "pr merge")
        : > "$state_dir/merged"
        if [ -f "$state_dir/auto_delete_on_merge" ]; then
            git -C "$remote_repo" update-ref -d "refs/heads/$branch" 2>/dev/null || true
        fi
        exit 0 ;;
    "pr comment")
        cat > "$state_dir/last_comment"
        exit 0 ;;
    "api "*)
        shift
        jq_expr=
        silent=0
        endpoint=
        while [ $# -gt 0 ]; do
            case $1 in
                --paginate) shift ;;
                --silent) silent=1; shift ;;
                --jq) jq_expr=$2; shift 2 ;;
                -*) shift ;;
                *) endpoint=$1; shift ;;
            esac
        done
        case $endpoint in
            *"/pulls/"*"/commits"*)
                printf '%s\n' "$sha"
                exit 0 ;;
            *"/commits/"*"/check-runs"*)
                printf 'CI result\x1fcompleted\x1fsuccess\n'
                exit 0 ;;
            *"/commits/"*"/status"*)
                exit 0 ;;
            *"/compare/main..."*)
                printf '0\n'
                exit 0 ;;
            *"/contents/.github/workflows/ci.yml"*)
                echo "gh: Not Found (HTTP 404)" >&2
                exit 1 ;;
            *"/issues/"*"/comments"*)
                body=$(cat "$state_dir/comment_json")
                jq -r "$jq_expr" <<< "$body"
                exit 0 ;;
            *"/git/ref/heads/"*)
                ref_name=${endpoint#*/git/ref/heads/}
                if [ -f "$state_dir/ref_stderr_warning" ]; then
                    echo "warning: gh notice on stderr" >&2
                fi
                if [ -f "$state_dir/race_delete_after_first_check" ]; then
                    rm -f "$state_dir/race_delete_after_first_check"
                    git -C "$remote_repo" update-ref -d "refs/heads/$branch" 2>/dev/null || true
                    jq -r "$jq_expr" <<< "{\"ref\":\"refs/heads/$ref_name\",\"object\":{\"sha\":\"$sha\"}}"
                    exit 0
                fi
                if [ -f "$state_dir/prefix_match_array" ]; then
                    jq -r "$jq_expr" <<< "[{\"ref\":\"refs/heads/${ref_name}-other\",\"object\":{\"sha\":\"$sha\"}}]"
                    exit 0
                fi
                if rsha=$(git -C "$remote_repo" rev-parse -q --verify "refs/heads/$ref_name" 2>/dev/null); then
                    jq -r "$jq_expr" <<< "{\"ref\":\"refs/heads/$ref_name\",\"object\":{\"sha\":\"$rsha\"}}"
                    exit 0
                fi
                [ "$silent" -eq 1 ] || echo "gh: Not Found (HTTP 404)" >&2
                exit 1 ;;
            *)
                echo "mock gh: unexpected endpoint $endpoint" >&2
                exit 1 ;;
        esac ;;
    *)
        echo "mock gh: unexpected args $*" >&2
        exit 1 ;;
esac
MOCK_GH
chmod +x "$mock_bin/gh"

repo=$work/repo
remote=$work/remote.git
git init -q -b main "$repo"
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config user.name test
git -C "$repo" config commit.gpgsign false
git -C "$repo" config core.autocrlf false
mkdir -p "$repo/scripts"
cp "$src/scripts/review-schema.sh" "$repo/scripts/review-schema.sh"
cp "$src/scripts/review-record.sh" "$repo/scripts/review-record.sh"
cp "$src/scripts/land.sh" "$repo/scripts/land.sh"
printf '# test\n' > "$repo/README.md"
git -C "$repo" add -A
git -C "$repo" commit -q -m init || { echo "could not init test-land repo" >&2; exit 2; }
git init -q --bare "$remote"
git -C "$repo" remote add origin "$remote"
git -C "$repo" push -q origin main || { echo "could not push main" >&2; exit 2; }

setup_pr_branch() { # branch_name
    local b=$1
    rm -f "$state_dir/merged" "$state_dir/auto_delete_on_merge" \
        "$state_dir/race_delete_after_first_check" "$state_dir/prefix_match_array" \
        "$state_dir/ref_stderr_warning"
    git -C "$repo" checkout -q -B "$b" main
    printf '%s\n' "$b" > "$repo/work-$b.txt"
    git -C "$repo" add "work-$b.txt"
    git -C "$repo" commit -q -m "work on $b"
    local sha
    sha=$(git -C "$repo" rev-parse HEAD)
    git -C "$repo" push -q -u origin "$b"
    git -C "$repo" checkout -q main
    printf '%s' "$b" > "$state_dir/branch"
    printf '%s' "$sha" > "$state_dir/sha"
    # Post the review comment using the real review-record.sh!
    if ! PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
            bash "$repo/scripts/review-record.sh" 42 pass "$sha" --model gpt-6.3-astra --account codex-hub --effort high --round 1; then
        echo "review-record.sh failed in setup" >&2
        exit 2
    fi
    jq -n --arg body "$(cat "$state_dir/last_comment")" \
        '[{created_at:"2026-12-20T01:00:00Z", id:100, author_association:"OWNER", body:$body}]' > "$state_dir/comment_json"
}

run_land() {
    PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
        bash "$repo/scripts/land.sh" 42
}

# 3. review-record.sh validation tests -------------------------------------------------------------------------------

setup_pr_branch "check-record"
if PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
        bash "$repo/scripts/review-record.sh" 42 pass "$(cat "$state_dir/sha")" --model gpt-6.2-sol --account codex-hub --effort high --round 1 >/dev/null 2>&1; then
    bad "review-record.sh should refuse gpt-6.2-sol"
else
    ok "review-record.sh refuses gpt-6.2-sol"
fi
if PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
        bash "$repo/scripts/review-record.sh" 42 pass "$(cat "$state_dir/sha")" --model council --account codex-hub --effort high --round 1 >/dev/null 2>&1; then
    bad "review-record.sh should refuse council with non-council account"
else
    ok "review-record.sh refuses council with non-council account"
fi
git -C "$repo" branch -q -D check-record
git -C "$remote" update-ref -d refs/heads/check-record

# 4. Normal land: deletes remote and local branch --------------------------------------------------------------------

setup_pr_branch "normal-branch"
err_file=$work/err
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/normal-branch >/dev/null \
    && ! git -C "$remote" rev-parse -q --verify refs/heads/normal-branch >/dev/null \
    && [[ $out == *"Deleted the local normal-branch"* ]]; then
    ok "land.sh normal cleanup deletes remote and local branch"
else
    bad "land.sh normal cleanup failed (rc=$rc err=$err out=$out)"
fi

# 5. GitHub auto-deleted branch before check -------------------------------------------------------------------------

setup_pr_branch "auto-deleted"
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && [[ $out == *"auto-deleted is already gone on GitHub."* ]] \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/auto-deleted >/dev/null; then
    ok "land.sh treats GitHub auto-deleted branch as success"
else
    bad "land.sh failed on auto-deleted branch (rc=$rc err=$err out=$out)"
fi

# 6. GitHub auto-deleted branch in TOCTOU race (after first check, before git push) ----------------------------------

setup_pr_branch "race-deleted"
: > "$state_dir/race_delete_after_first_check"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && [[ $out == *"race-deleted is already gone on GitHub."* ]] \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/race-deleted >/dev/null; then
    ok "land.sh treats race-condition auto-deleted branch as success"
else
    bad "land.sh failed on race auto-deleted branch (rc=$rc err=$err out=$out)"
fi

# 7. GitHub prefix-match array (branch deleted, longer branch with same prefix exists) -------------------------------

setup_pr_branch "prefix-gone"
: > "$state_dir/prefix_match_array"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && [[ $out == *"prefix-gone is already gone on GitHub."* ]]; then
    ok "land.sh treats prefix-match array from GitHub refs API as branch gone"
else
    bad "land.sh failed on prefix-match array (rc=$rc err=$err out=$out)"
fi
git -C "$remote" update-ref -d refs/heads/prefix-gone 2>/dev/null || true

# 7b. gh stderr warning on ref lookup does not corrupt the SHA -------------------------------------------------------

setup_pr_branch "stderr-warning"
: > "$state_dir/ref_stderr_warning"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && ! git -C "$remote" rev-parse -q --verify refs/heads/stderr-warning >/dev/null \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/stderr-warning >/dev/null \
    && [[ $out == *"Deleted stderr-warning on GitHub"* ]]; then
    ok "land.sh ignores gh stderr warnings when reading the remote branch SHA"
else
    bad "land.sh failed when gh emitted a stderr warning (rc=$rc err=$err out=$out)"
fi

# 7c. Failed remote delete keeps git push stderr for the 'delete by hand' message ------------------------------------

setup_pr_branch "delete-refused"
cat > "$remote/hooks/pre-receive" <<'HOOK'
#!/usr/bin/env bash
echo "protected branch: delete refused" >&2
exit 1
HOOK
chmod +x "$remote/hooks/pre-receive"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
rm -f "$remote/hooks/pre-receive"
if [ "$rc" -eq 0 ] \
    && git -C "$remote" rev-parse -q --verify refs/heads/delete-refused >/dev/null \
    && [[ $err == *"could not delete delete-refused on GitHub"* ]] \
    && [[ $err == *"protected branch: delete refused"* ]]; then
    ok "land.sh preserves git push stderr when remote branch deletion fails"
else
    bad "land.sh should preserve git push stderr on failed remote delete (rc=$rc err=$err out=$out)"
fi
git -C "$remote" update-ref -d refs/heads/delete-refused 2>/dev/null || true

# 8. Local symbolic ref is kept --------------------------------------------------------------------------------------

setup_pr_branch "sym-target"
git -C "$repo" symbolic-ref refs/heads/sym-alias refs/heads/sym-target
printf 'sym-alias' > "$state_dir/branch"
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
if [ "$rc" -eq 0 ] \
    && git -C "$repo" symbolic-ref -q refs/heads/sym-alias >/dev/null \
    && git -C "$repo" rev-parse -q --verify refs/heads/sym-target >/dev/null \
    && [[ $out == *"symbolic ref"* ]]; then
    ok "land.sh keeps local symbolic ref and its target"
else
    bad "land.sh should keep symbolic ref (rc=$rc out=$out)"
fi
git -C "$repo" update-ref --no-deref -d refs/heads/sym-alias
git -C "$repo" branch -q -D sym-target
git -C "$remote" update-ref -d refs/heads/sym-target 2>/dev/null || true

# 9. Bisect in a linked worktree keeps the branch and prints git update-ref ------------------------------------------

wt_bisect=$work/wt-bisect
git -C "$repo" worktree add -q -b wt-bisect-branch "$wt_bisect" main
printf 'b1\n' > "$wt_bisect/b1.txt"
git -C "$wt_bisect" add b1.txt
git -C "$wt_bisect" commit -q -m b1
git -C "$wt_bisect" bisect start HEAD main >/dev/null 2>&1 || true
setup_pr_branch "bisect-victim"
sha_bisect=$(cat "$state_dir/sha")
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
if [ "$rc" -eq 0 ] \
    && git -C "$repo" rev-parse -q --verify refs/heads/bisect-victim >/dev/null \
    && [[ $out == *"bisect or rebase in progress"* ]] \
    && [[ $out == *"git update-ref --no-deref -d \"refs/heads/bisect-victim\" $sha_bisect"* ]] \
    && [[ $out != *"git branch -d"* ]]; then
    ok "land.sh detects bisect in linked worktree and suggests git update-ref"
else
    bad "land.sh bisect check failed (rc=$rc out=$out)"
fi
git -C "$wt_bisect" bisect reset >/dev/null 2>&1 || true
git -C "$repo" worktree remove --force "$wt_bisect"
if ! git -C "$repo" branch -d bisect-victim >/dev/null 2>&1 \
    && git -C "$repo" update-ref --no-deref -d "refs/heads/bisect-victim" "$sha_bisect" \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/bisect-victim >/dev/null; then
    ok "update-ref hint deletes the branch even when local main has not fetched the merge"
else
    bad "update-ref hint should delete bisect-victim while git branch -d refuses"
fi
git -C "$repo" branch -q -D wt-bisect-branch

# 10. Branch checked out in a linked worktree prints git worktree remove && git update-ref ---------------------------

setup_pr_branch "checked-out-wt"
sha_wt=$(cat "$state_dir/sha")
wt_live=$work/wt-live
git -C "$repo" worktree add -q "$wt_live" checked-out-wt
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
if [ "$rc" -eq 0 ] \
    && git -C "$repo" rev-parse -q --verify refs/heads/checked-out-wt >/dev/null \
    && [[ $out == *"git worktree remove"* ]] \
    && [[ $out == *"git update-ref --no-deref -d \"refs/heads/checked-out-wt\" $sha_wt"* ]] \
    && [[ $out != *"git branch -d"* ]]; then
    ok "land.sh keeps branch checked out in linked worktree and suggests git update-ref"
else
    bad "land.sh checked-out worktree check failed (rc=$rc out=$out)"
fi
git -C "$repo" worktree remove --force "$wt_live"
git -C "$repo" branch -q -D checked-out-wt

# 11. Stale (prunable) linked worktree does not block local branch deletion ------------------------------------------

wt_stale=$work/wt-stale
git -C "$repo" worktree add -q -b stale-wt-branch "$wt_stale" main
rm -rf "$wt_stale"
setup_pr_branch "after-stale-wt"
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/after-stale-wt >/dev/null \
    && [[ $out == *"git worktree prune"* ]] \
    && [[ $out == *"Deleted the local after-stale-wt"* ]]; then
    ok "land.sh skips prunable worktree, suggests git worktree prune, and deletes merged branch"
else
    bad "land.sh prunable worktree check failed (rc=$rc err=$err out=$out)"
fi
git -C "$repo" worktree prune
git -C "$repo" branch -q -D stale-wt-branch

# 12. Local branch moved past merged SHA is kept ---------------------------------------------------------------------

setup_pr_branch "local-moved"
git -C "$repo" checkout -q local-moved
printf 'extra\n' > "$repo/extra.txt"
git -C "$repo" add extra.txt
git -C "$repo" commit -q -m "extra local commit"
git -C "$repo" checkout -q main
: > "$state_dir/auto_delete_on_merge"
out=$(run_land 2>"$err_file")
rc=$?
if [ "$rc" -eq 0 ] \
    && git -C "$repo" rev-parse -q --verify refs/heads/local-moved >/dev/null \
    && [[ $out == *"Kept the local local-moved"* ]]; then
    ok "land.sh keeps local branch that moved past merged SHA"
else
    bad "land.sh moved local branch check failed (rc=$rc out=$out)"
fi
git -C "$repo" branch -q -D local-moved

# 13. Symlinked invocation of review-record.sh and land.sh resolves review-schema.sh and repo root -------------------

make_symlink() { # target link
    ln -s "$1" "$2" 2>/dev/null || true
    if [ ! -L "$2" ]; then
        rm -f "$2"
        MSYS=winsymlinks:lnk ln -s "$1" "$2"
    fi
}

link_dir=$work/symlinks
mkdir -p "$link_dir"
make_symlink "../repo/scripts/review-record.sh" "$link_dir/rr-link"
make_symlink "rr-link" "$link_dir/rr-chain"
make_symlink "../repo/scripts/land.sh" "$link_dir/land-link"

setup_pr_branch "symlink-branch"
sha_sym=$(cat "$state_dir/sha")
rm -f "$state_dir/last_comment"
if PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
        bash "$link_dir/rr-chain" 42 pass "$sha_sym" --model gpt-6.3-astra --account codex-hub --effort high --round 1 >/dev/null 2>&1 \
    && [ -s "$state_dir/last_comment" ]; then
    ok "review-record.sh works when invoked through chained relative symlinks"
else
    bad "review-record.sh failed when invoked through symlinks"
fi

jq -n --arg body "$(cat "$state_dir/last_comment")" \
    '[{created_at:"2026-12-20T01:00:00Z", id:101, author_association:"OWNER", body:$body}]' > "$state_dir/comment_json"
out=$(PATH="$mock_bin:$PATH" MOCK_GH_STATE="$state_dir" MOCK_GH_REMOTE="$remote" \
    bash "$link_dir/land-link" 42 2>"$err_file")
rc=$?
err=$(cat "$err_file")
if [ "$rc" -eq 0 ] && [ -z "$err" ] \
    && ! git -C "$remote" rev-parse -q --verify refs/heads/symlink-branch >/dev/null \
    && ! git -C "$repo" rev-parse -q --verify refs/heads/symlink-branch >/dev/null \
    && [[ $out == *"Deleted the local symlink-branch"* ]]; then
    ok "land.sh works when invoked through a relative symlink"
else
    bad "land.sh failed when invoked through a symlink (rc=$rc err=$err out=$out)"
fi

printf '\n%d passed, %d failed\n' "$passed" "$failed"
[ "$failed" -eq 0 ]
