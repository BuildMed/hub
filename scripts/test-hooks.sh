#!/usr/bin/env bash
# Tests the hooks and scripts/guard.sh in a scratch repository. Fake secrets are assembled at run time, so this
# file never holds one.
set -u
src=$(git -C "$(dirname "$0")" rev-parse --show-toplevel) || exit 2
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

passed=0
failed=0
ok() { passed=$((passed + 1)); printf 'ok    %s\n' "$1"; }
bad() { failed=$((failed + 1)); printf 'FAIL  %s\n' "$1"; }

repo=$work/repo
remote=$work/remote.git
git init -q -b main "$repo"
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config user.name test
git -C "$repo" config commit.gpgsign false
git -C "$repo" config core.autocrlf false
mkdir -p "$repo/scripts"
cp -R "$src/.githooks" "$repo/.githooks"
cp "$src/scripts/guard.sh" "$repo/scripts/guard.sh"
git -C "$repo" config core.hooksPath .githooks
printf '# test\n' > "$repo/README.md"
git -C "$repo" add -A
git -C "$repo" commit -q -m init || { echo "could not make the first commit" >&2; exit 2; }
git init -q --bare "$remote"
git -C "$repo" remote add origin "$remote"
git -C "$repo" push -q origin main 2>/dev/null || { echo "could not push the first commit" >&2; exit 2; }

expect_commit() { # pass|refuse, description, then the file to write and its content
    local want=$1 what=$2 file=$3 content=$4
    mkdir -p "$(dirname "$repo/$file")"
    printf '%s' "$content" > "$repo/$file"
    git -C "$repo" add -- "$file"
    if git -C "$repo" commit -q -m "$what" >/dev/null 2>&1; then
        if [ "$want" = pass ]; then ok "commit passes: $what"; else bad "commit should be refused: $what"; fi
    else
        if [ "$want" = refuse ]; then ok "commit refused: $what"; else bad "commit should pass: $what"; fi
        git -C "$repo" reset -q --hard HEAD
        git -C "$repo" clean -qfd
    fi
}

gh_token="ghp_$(printf 'A%.0s' {1..36})"
aws_key="AKIA$(printf 'B%.0s' {1..16})"
pem_head="-----BEGIN ""PRIVATE KEY-----"
minisign_secret="untrusted comment: minisign encrypted ""secret key"
tauri_secret="$(printf '%s%s' dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVu Y3J5cHRlZCBzZWNyZXQga2V5OiBhYmNk)"
tester_key="bmhub_tk_$(printf 'c%.0s' {1..24})"
cf_token="CLOUDFLARE_API_TOKEN=$(printf 'd%.0s' {1..40})"

expect_commit pass "plain source file" src/main.rs $'fn main() {}\n'
expect_commit refuse "GitHub token" notes.txt "token $gh_token"$'\n'
expect_commit refuse "AWS key id" notes.txt "$aws_key"$'\n'
expect_commit refuse "PEM private key" notes.txt "$pem_head"$'\n'
expect_commit refuse "minisign secret key file" sign.txt "$minisign_secret"$'\n'
expect_commit refuse "Tauri updater private key (base64)" conf.json "{\"key\": \"$tauri_secret\"}"$'\n'
expect_commit refuse "tester key" config.toml "key = \"$tester_key\""$'\n'
expect_commit refuse "Cloudflare token" ci.env "$cf_token"$'\n'
expect_commit pass "Tauri updater public key" conf2.json $'{"pubkey": "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEFCQ0Q="}\n'
expect_commit refuse ".env file" .env $'A=1\n'
expect_commit pass ".env.example file" .env.example $'A=\n'
expect_commit refuse "key file" signing/updater.key $'x\n'
expect_commit refuse "Wrangler dev vars" worker/.dev.vars $'A=1\n'
expect_commit refuse "screenshot in an art folder" "apps/hub/assets/Screenshot 2026-12-18.png" $'\x89PNG\n'
expect_commit refuse "image outside the art folders" docs/riot-launcher.png $'\x89PNG\n'
expect_commit pass "image in an art folder" apps/hub/assets/hero.png $'\x89PNG\n'
expect_commit refuse "Wrangler env-specific dev vars" worker/.dev.vars.staging $'A=1\n'
expect_commit pass "Wrangler dev vars template" worker/.dev.vars.example $'A=\n'
expect_commit refuse "Cloudflare token as a quoted JSON key" worker/config.json "{\"CLOUDFLARE_""API_TOKEN\": \"$(printf 'e%.0s' {1..40})\"}"$'\n'
expect_commit refuse "password with a real-looking value" app.toml "password = \"$(printf 'f%.0s' {1..10})42ab\""$'\n'
expect_commit pass "null private_key field" schema.json $'{"private_key": null}\n'
expect_commit pass "token constant that is a word" src/http.rs $'const token = "authorization";\n'
expect_commit refuse "lowercase R2 credentials in an AWS profile" config/r2.ini "aws_secret_access_key = $(printf 'b2%.0s' {1..32})"$'\n'
expect_commit refuse "AWS credentials file" .aws/credentials $'[default]\n'
expect_commit refuse "unencrypted Tauri updater key (base64)" keys.json "{\"k\": \"$(printf '%s%s' dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWdu IHNlY3JldCBrZXk6IGFiY2Q)\"}"$'\n'
mkdir -p "$repo/apps/hub/assets"
printf '\x89PNG\0\0\0\rIHDR\0\n' > "$repo/apps/hub/assets/logo.png"
git -C "$repo" add apps/hub/assets/logo.png
expect_commit refuse "password next to a binary image" app2.toml "password = \"$(printf 'g%.0s' {1..10})42cd\""$'\n'
{ printf '\377\376'; printf 'password = "%s42ef"\n' "$(printf 'h%.0s' {1..10})" | iconv -f UTF-8 -t UTF-16LE; } > "$repo/pw16.ps1"
git -C "$repo" add pw16.ps1
if git -C "$repo" commit -q -m pw16 >/dev/null 2>&1; then bad "commit should be refused: password in a UTF-16 file"; else
    ok "commit refused: password in a UTF-16 file"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi
{ printf '\376\377'; printf 'password = "%s42ef"\n' "$(printf 'h%.0s' {1..10})" | iconv -f UTF-8 -t UTF-16BE; } > "$repo/pw16be.ps1"
git -C "$repo" add pw16be.ps1
if git -C "$repo" commit -q -m pw16be >/dev/null 2>&1; then bad "commit should be refused: password in a UTF-16BE BOM file"; else
    ok "commit refused: password in a UTF-16BE BOM file"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi
expect_commit pass "clipboard icon in an art folder" apps/hub/assets/icons/clipboard-copy.svg $'<svg/>\n'
expect_commit pass "token read from an environment variable" ci.yml $'token: "${{ secrets.GITHUB_TOKEN }}"\n'
expect_commit pass "Common Controls public key token in a Windows manifest" app.manifest $'  publicKeyToken="6595b64144ccf1df"\n'
expect_commit refuse "another value named publicKeyToken" other.manifest "  publicKeyToken=\"$(printf 'c%.0s' {1..12})42ab\""$'\n'
expect_commit refuse "a secret beside the Common Controls token" both.manifest "  publicKeyToken=\"6595b64144ccf1df\" token=\"$(printf 'd%.0s' {1..12})42ab\""$'\n'
utf16_file=$work/utf16.txt
{ printf '\377\376'; printf 'key %s\n' "$gh_token" | iconv -f UTF-8 -t UTF-16LE; } > "$utf16_file"
cp "$utf16_file" "$repo/settings.ps1"
git -C "$repo" add settings.ps1
if git -C "$repo" commit -q -m utf16 >/dev/null 2>&1; then bad "commit should be refused: token in a UTF-16 file"; else
    ok "commit refused: token in a UTF-16 file"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi
# shellcheck disable=SC2016
{ printf '\377\376'; printf 'x\n$t = "%s"' "$gh_token" | iconv -f UTF-8 -t UTF-16LE; } > "$repo/last-line.ps1"
git -C "$repo" add last-line.ps1
if git -C "$repo" commit -q -m utf16-last >/dev/null 2>&1; then bad "commit should be refused: token on a UTF-16 file's unterminated last line"; else
    ok "commit refused: token on a UTF-16 file's unterminated last line"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

printf 'token %s\n' "$gh_token" | iconv -f UTF-8 -t UTF-16LE > "$repo/nobom-le.ps1"
git -C "$repo" add nobom-le.ps1
if git -C "$repo" commit -q -m nobom-le >/dev/null 2>&1; then bad "commit should be refused: token in a BOM-less UTF-16LE file"; else
    ok "commit refused: token in a BOM-less UTF-16LE file"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

printf 'token %s\n' "$gh_token" | iconv -f UTF-8 -t UTF-16BE > "$repo/nobom-be.ps1"
git -C "$repo" add nobom-be.ps1
if git -C "$repo" commit -q -m nobom-be >/dev/null 2>&1; then bad "commit should be refused: token in a BOM-less UTF-16BE file"; else
    ok "commit refused: token in a BOM-less UTF-16BE file"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

{ printf 'password = "%s42ab"\n' "$(printf 'm%.0s' {1..10})" | iconv -f UTF-8 -t UTF-16LE; printf 'x'; } > "$repo/nobom-odd.dat"
git -C "$repo" add nobom-odd.dat
if git -C "$repo" commit -q -m nobom-odd >/dev/null 2>&1; then bad "commit should be refused: password in odd-length BOM-less UTF-16LE"; else
    ok "commit refused: password in odd-length BOM-less UTF-16LE"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

printf 'plain utf16 text\n' | iconv -f UTF-8 -t UTF-16LE > "$repo/nobom-ok.txt"
git -C "$repo" add nobom-ok.txt
if git -C "$repo" commit -q -m nobom-ok >/dev/null 2>&1; then ok "commit passes: benign BOM-less UTF-16LE text"; else
    bad "commit should pass: benign BOM-less UTF-16LE text"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

# Image signature checks (disguised extensions and screenshot names).
mkdir -p "$repo/docs"
printf '\x89PNG\r\n\x1a\n\0\0\0\rIHDR' > "$repo/docs/diagram.bin"
git -C "$repo" add docs/diagram.bin
if git -C "$repo" commit -q -m png-magic >/dev/null 2>&1; then bad "commit should be refused: disguised PNG outside art folders"; else
    ok "commit refused: disguised PNG outside art folders"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/docs"
printf '\xff\xd8\xff\xe0\0\x10JFIF' > "$repo/docs/photo.dat"
git -C "$repo" add docs/photo.dat
if git -C "$repo" commit -q -m jpg-magic >/dev/null 2>&1; then bad "commit should be refused: disguised JPEG outside art folders"; else
    ok "commit refused: disguised JPEG outside art folders"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/docs"
printf 'GIF89a\x01\0\x01\0' > "$repo/docs/anim.dat"
git -C "$repo" add docs/anim.dat
if git -C "$repo" commit -q -m gif-magic >/dev/null 2>&1; then bad "commit should be refused: disguised GIF outside art folders"; else
    ok "commit refused: disguised GIF outside art folders"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/docs"
printf 'RIFF\x10\0\0\0WEBP' > "$repo/docs/pic.dat"
git -C "$repo" add docs/pic.dat
if git -C "$repo" commit -q -m webp-magic >/dev/null 2>&1; then bad "commit should be refused: disguised WebP outside art folders"; else
    ok "commit refused: disguised WebP outside art folders"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/docs"
printf 'BM\x1a\0\0\0\0\0\0\0\x1a\0\0\0\x0c\0\0\0\x01\0\x01\0\x01\0\x18\0' > "$repo/docs/banner.dat"
git -C "$repo" add docs/banner.dat
if git -C "$repo" commit -q -m bmp-magic >/dev/null 2>&1; then bad "commit should be refused: disguised BMP outside art folders"; else
    ok "commit refused: disguised BMP outside art folders"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/apps/hub/assets"
printf '\x89PNG\r\n\x1a\n\0\0\0\rIHDR' > "$repo/apps/hub/assets/Screenshot 2026-12-20.bin"
git -C "$repo" add "apps/hub/assets/Screenshot 2026-12-20.bin"
if git -C "$repo" commit -q -m png-shot-bin >/dev/null 2>&1; then bad "commit should be refused: disguised PNG screenshot in art folder"; else
    ok "commit refused: disguised PNG screenshot in art folder"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/apps/hub/assets"
printf '\x89PNG\r\n\x1a\n\0\0\0\rIHDR' > "$repo/apps/hub/assets/Screenshot 2026-12-20.svg"
git -C "$repo" add "apps/hub/assets/Screenshot 2026-12-20.svg"
if git -C "$repo" commit -q -m png-shot-svg >/dev/null 2>&1; then bad "commit should be refused: PNG disguised as SVG screenshot"; else
    ok "commit refused: PNG disguised as SVG screenshot"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

mkdir -p "$repo/apps/hub/assets" "$repo/docs"
printf '\x89PNG\r\n\x1a\n\0\0\0\rIHDR' > "$repo/apps/hub/assets/ok-art.png"
cp "$repo/apps/hub/assets/ok-art.png" "$repo/docs/copied-art.bin"
git -C "$repo" add apps/hub/assets/ok-art.png docs/copied-art.bin
if git -C "$repo" commit -q -m shared-png-blob >/dev/null 2>&1; then bad "commit should be refused: image blob copied outside art folder"; else
    ok "commit refused: image blob copied outside art folder"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

expect_commit pass "text starting with BM is not a BMP" notes-bm.txt $'BM notes for BuildMed\n'

# Pre-commit formatting checks an index snapshot, not the working tree.
if command -v cargo >/dev/null 2>&1 && cargo fmt --version >/dev/null 2>&1; then
    fmt_repo=$work/fmt-repo
    git init -q -b main "$fmt_repo"
    git -C "$fmt_repo" config user.email test@example.invalid
    git -C "$fmt_repo" config user.name test
    git -C "$fmt_repo" config commit.gpgsign false
    git -C "$fmt_repo" config core.autocrlf false
    mkdir -p "$fmt_repo/scripts" "$fmt_repo/src" "$fmt_repo/worker/src"
    cp -R "$src/.githooks" "$fmt_repo/.githooks"
    cp "$src/scripts/guard.sh" "$fmt_repo/scripts/guard.sh"
    git -C "$fmt_repo" config core.hooksPath .githooks
    printf '[package]\nname = "fmt-test"\nversion = "0.1.0"\nedition = "2024"\n' > "$fmt_repo/Cargo.toml"
    printf 'pub fn a() -> u8 {\n    1\n}\n' > "$fmt_repo/src/lib.rs"
    printf '[package]\nname = "fmt-worker"\nversion = "0.1.0"\nedition = "2024"\n\n[workspace]\n' > "$fmt_repo/worker/Cargo.toml"
    printf 'pub fn w() -> u8 {\n    1\n}\n' > "$fmt_repo/worker/src/lib.rs"
    git -C "$fmt_repo" add -A
    git -C "$fmt_repo" commit -q -m init || { echo "could not init fmt scratch repo" >&2; exit 2; }

    # Staged is formatted; working tree has unstaged unformatted edits -> must pass.
    printf 'pub fn a() -> u8 {\n    2\n}\n' > "$fmt_repo/src/lib.rs"
    git -C "$fmt_repo" add src/lib.rs
    printf 'pub fn a()->u8{   99   }\n' > "$fmt_repo/src/lib.rs"
    if git -C "$fmt_repo" commit -q -m "formatted staged, dirty worktree" >/dev/null 2>&1; then
        ok "pre-commit fmt passes when staged index is formatted despite unformatted worktree"
    else
        bad "pre-commit fmt should pass when staged index is formatted"
    fi
    git -C "$fmt_repo" checkout -- src/lib.rs

    # Staged is unformatted; working tree is formatted -> must refuse.
    printf 'pub fn a()->u8{   3   }\n' > "$fmt_repo/src/lib.rs"
    git -C "$fmt_repo" add src/lib.rs
    printf 'pub fn a() -> u8 {\n    3\n}\n' > "$fmt_repo/src/lib.rs"
    if git -C "$fmt_repo" commit -q -m "unformatted staged, clean worktree" >/dev/null 2>&1; then
        bad "pre-commit fmt should refuse unformatted staged index even when worktree is formatted"
    else
        ok "pre-commit fmt refuses unformatted staged index even when worktree is formatted"
    fi
    git -C "$fmt_repo" reset -q --hard HEAD

    # Same for worker/: staged formatted with dirty worktree passes; staged unformatted with clean worktree fails.
    printf 'pub fn w() -> u8 {\n    2\n}\n' > "$fmt_repo/worker/src/lib.rs"
    git -C "$fmt_repo" add worker/src/lib.rs
    printf 'pub fn w()->u8{   99   }\n' > "$fmt_repo/worker/src/lib.rs"
    if git -C "$fmt_repo" commit -q -m "worker formatted staged, dirty worktree" >/dev/null 2>&1; then
        ok "pre-commit fmt passes worker/ when staged index is formatted despite unformatted worktree"
    else
        bad "pre-commit fmt should pass worker/ when staged index is formatted"
    fi
    git -C "$fmt_repo" checkout -- worker/src/lib.rs

    printf 'pub fn w()->u8{   3   }\n' > "$fmt_repo/worker/src/lib.rs"
    git -C "$fmt_repo" add worker/src/lib.rs
    printf 'pub fn w() -> u8 {\n    3\n}\n' > "$fmt_repo/worker/src/lib.rs"
    if git -C "$fmt_repo" commit -q -m "worker unformatted staged, clean worktree" >/dev/null 2>&1; then
        bad "pre-commit fmt should refuse unformatted worker/ staged index"
    else
        ok "pre-commit fmt refuses unformatted worker/ staged index"
    fi
    git -C "$fmt_repo" reset -q --hard HEAD

    # Index snapshot checks out only Rust/Cargo/rustfmt files, not unrelated tracked files.
    mkdir -p "$fmt_repo/docs"
    printf 'unrelated doc\n' > "$fmt_repo/docs/unrelated.txt"
    git -C "$fmt_repo" add docs/unrelated.txt
    git -C "$fmt_repo" commit -q -m "add unrelated doc"
    snap_bin=$work/snap-bin
    snap_report=$work/snap-report
    real_cargo=$(command -v cargo)
    mkdir -p "$snap_bin"
    cat > "$snap_bin/cargo" <<SNAP_CARGO
#!/usr/bin/env bash
{
    printf 'pwd=%s\n' "\$PWD"
    [ -f Cargo.toml ] && echo 'has_cargo_toml=1' || echo 'has_cargo_toml=0'
    [ -f src/lib.rs ] && echo 'has_lib_rs=1' || echo 'has_lib_rs=0'
    [ -e docs/unrelated.txt ] && echo 'has_unrelated=1' || echo 'has_unrelated=0'
} > "$snap_report"
exec "$real_cargo" "\$@"
SNAP_CARGO
    chmod +x "$snap_bin/cargo"
    printf 'pub fn a() -> u8 {\n    4\n}\n' > "$fmt_repo/src/lib.rs"
    git -C "$fmt_repo" add src/lib.rs
    if PATH="$snap_bin:$PATH" git -C "$fmt_repo" commit -q -m "selective snapshot check" >/dev/null 2>&1 \
        && grep -qx 'has_cargo_toml=1' "$snap_report" \
        && grep -qx 'has_lib_rs=1' "$snap_report" \
        && grep -qx 'has_unrelated=0' "$snap_report"; then
        ok "pre-commit fmt snapshot copies Rust and Cargo files without unrelated tracked files"
    else
        bad "pre-commit fmt snapshot should include Rust/Cargo files and skip unrelated files"
    fi

    # Staged rustfmt.toml is included in the snapshot and governs formatting.
    printf 'max_width = 20\n' > "$fmt_repo/rustfmt.toml"
    printf 'pub fn long_name(a: u8, b: u8) -> u8 {\n    a + b\n}\n' > "$fmt_repo/src/lib.rs"
    git -C "$fmt_repo" add rustfmt.toml src/lib.rs
    printf 'max_width = 100\n' > "$fmt_repo/rustfmt.toml"
    if git -C "$fmt_repo" commit -q -m "staged rustfmt.toml refuses long signature" >/dev/null 2>&1; then
        bad "pre-commit fmt should include staged rustfmt.toml in the index snapshot"
    else
        ok "pre-commit fmt includes staged rustfmt.toml in the index snapshot"
    fi
    git -C "$fmt_repo" reset -q --hard HEAD
fi

printf 'apps/hub/assets/\ndocs/\n' > "$repo/.githooks/image-paths"
mkdir -p "$repo/docs"
printf '\x89PNG\n' > "$repo/docs/diagram.png"
git -C "$repo" add docs/diagram.png
if git -C "$repo" commit -q -m "image allowed only by an unstaged list" >/dev/null 2>&1; then
    bad "an unstaged image-paths change should not allow a staged image"
else ok "image-paths is read from the index, not the working tree"; git -C "$repo" reset -q --hard HEAD; git -C "$repo" clean -qfd; fi

printf 'x\n' > "$repo/index-check.txt"
git -C "$repo" add index-check.txt
printf 'not an index' > "$work/bad-index"
if (cd "$repo" && GIT_INDEX_FILE="$work/bad-index" bash scripts/guard.sh --staged) >/dev/null 2>&1; then
    bad "guard should refuse when git can't read the index"
else ok "guard refuses when git fails"; fi
git -C "$repo" reset -q --hard HEAD

head -c $((5 * 1024 * 1024 + 1)) /dev/zero > "$repo/big.bin"
git -C "$repo" add big.bin
if git -C "$repo" commit -q -m big >/dev/null 2>&1; then bad "commit should be refused: file over 5 MiB"; else
    ok "commit refused: file over 5 MiB"; git -C "$repo" reset -q --hard HEAD; fi

start=$(git -C "$repo" rev-parse HEAD)
printf 'token %s\n' "$gh_token" > "$repo/leak.txt"
git -C "$repo" add leak.txt
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "leak, hooks skipped"
git -C "$repo" rm -q leak.txt
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "remove the leak"
if (cd "$repo" && bash scripts/guard.sh --range "$start..HEAD") >/dev/null 2>&1; then
    bad "range guard should catch a secret added and then removed"
else ok "range guard catches a secret added and then removed"; fi
if (cd "$repo" && bash scripts/guard.sh --range "$start..$start") >/dev/null 2>&1; then
    ok "range guard passes an empty range"; else bad "range guard should pass an empty range"; fi
git -C "$repo" reset -q --hard "$start"
git -C "$repo" checkout -q -b topic
printf 'topic\n' > "$repo/topic.txt"
git -C "$repo" add topic.txt
git -C "$repo" commit -q -m topic
git -C "$repo" checkout -q main
printf 'main\n' > "$repo/main.txt"
git -C "$repo" add main.txt
git -C "$repo" commit -q -m main-side
git -C "$repo" checkout -q topic
git -C "$repo" -c core.hooksPath=/dev/null merge -q --no-commit main >/dev/null 2>&1
printf 'token %s\n' "$gh_token" > "$repo/merge-leak.txt"
git -C "$repo" add merge-leak.txt
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "merge main, with a leak in the resolution"
if (cd "$repo" && bash scripts/guard.sh --range "$start..topic") >/dev/null 2>&1; then
    bad "range guard should catch a secret added in a merge commit"
else ok "range guard catches a secret added in a merge commit"; fi
git -C "$repo" checkout -q main
git -C "$repo" reset -q --hard "$start"
git -C "$repo" push -q --no-verify origin main || { echo "could not sync the scratch remote" >&2; exit 2; }

printf 'more\n' >> "$repo/docs.md"
git -C "$repo" add docs.md
git -C "$repo" commit -q -m docs
if git -C "$repo" push -q origin main >/dev/null 2>&1; then ok "push to main: docs only"; else
    bad "push to main should pass for docs only"; fi
printf 'fn x() {}\n' > "$repo/src/lib.rs"
git -C "$repo" add src/lib.rs
git -C "$repo" commit -q -m code
if git -C "$repo" push -q origin main >/dev/null 2>&1; then bad "push to main should be refused for code"; else
    ok "push to main refused: code"; fi
if git -C "$repo" push -q origin main:feature >/dev/null 2>&1; then ok "push to a branch: code"; else
    bad "push to a branch should pass"; fi
git -C "$repo" fetch -q origin
git -C "$repo" reset -q --hard origin/main
printf 'fn y() {}\n' > "$repo/src/y.rs"
git -C "$repo" add src/y.rs
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "code"
git -C "$repo" -c core.hooksPath=/dev/null revert --no-edit HEAD >/dev/null
out=$(git -C "$repo" push origin main 2>&1)
if [[ $out == *"may change only docs"* ]]; then ok "push to main refused by the hook: code then its revert"; else
    bad "push to main should be refused by the hook for code then its revert: $out"; fi
git -C "$repo" reset -q --hard origin/main

git clone -q -b main "$remote" "$work/other"
git -C "$work/other" config user.email test@example.invalid
git -C "$work/other" config user.name test
git -C "$work/other" config core.autocrlf false
printf 'fn landed() {}\n' > "$work/other/landed.rs"
git -C "$work/other" add landed.rs
git -C "$work/other" commit -q -m "a PR lands code on main"
git -C "$work/other" push -q --no-verify origin main || { echo "could not push from the second clone" >&2; exit 2; }
mkdir -p "$repo/docs"
printf 'local docs\n' > "$repo/docs/notes.md"
git -C "$repo" add docs/notes.md
git -C "$repo" commit -q -m "docs on local main"
git -C "$repo" -c core.hooksPath=/dev/null pull -q --no-rebase --no-edit origin main >/dev/null 2>&1
git -C "$repo" rev-parse -q --verify HEAD^2 >/dev/null || bad "the pull should have made a merge commit"
if git -C "$repo" push -q origin main >/dev/null 2>&1; then ok "push to main: docs after pulling code that main already has"; else
    bad "push to main should pass for docs after a pull that merged main's code"; fi

git -C "$repo" fetch -q origin
git -C "$repo" reset -q --hard origin/main
printf 'fn v() -> u8 { 1 }\n' > "$repo/src/v.rs"
git -C "$repo" add src/v.rs
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "code v1"
git -C "$repo" branch old-docs
printf 'fn v() -> u8 { 2 }\n' > "$repo/src/v.rs"
git -C "$repo" add src/v.rs
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "code v2"
git -C "$repo" push -q --no-verify origin main || { echo "could not sync the scratch remote" >&2; exit 2; }
git -C "$repo" checkout -q old-docs
printf 'old docs\n' > "$repo/docs/old.md"
git -C "$repo" add docs/old.md
git -C "$repo" commit -q -m "old docs"
git -C "$repo" checkout -q main
git -C "$repo" -c core.hooksPath=/dev/null merge -q --no-ff --no-commit old-docs >/dev/null 2>&1
git -C "$repo" checkout old-docs -- src/v.rs
git -C "$repo" -c core.hooksPath=/dev/null commit -q -m "merge old docs, putting code v1 back"
out=$(git -C "$repo" push origin main 2>&1)
if [[ $out == *"may change only docs"* ]]; then ok "push to main refused by the hook: a merge that puts old code back"; else
    bad "push to main should be refused for a merge that puts old code back: $out"; fi
git -C "$repo" branch -q -D old-docs

git -C "$repo" fetch -q origin
git -C "$repo" reset -q --hard origin/main
printf 'rewrite\n' > "$repo/other.md"
git -C "$repo" add other.md
git -C "$repo" commit -q -m rewrite
git -C "$repo" push -q origin main || bad "push to main should pass for docs only (before the rewrite test)"
git -C "$repo" reset -q --hard HEAD~1
printf 'rewrite2\n' > "$repo/other2.md"
git -C "$repo" add other2.md
git -C "$repo" commit -q -m rewrite2
out=$(git -C "$repo" push --force origin main 2>&1)
if [[ $out == *"rewrites main's history"* ]]; then ok "force-push to main refused by the hook"; else
    bad "force-push to main should be refused by the hook: $out"; fi
out=$(git -C "$repo" push origin :main 2>&1)
if [[ $out == *"deleting main is not allowed"* ]]; then ok "deleting main refused by the hook"; else
    bad "deleting main should be refused by the hook: $out"; fi

printf '\n%d passed, %d failed\n' "$passed" "$failed"
[ "$failed" -eq 0 ]
