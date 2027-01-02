#!/usr/bin/env bash
# Linux or Windows x86-64 GitHub runner. Verify the upstream release archives even on a cache hit.
set -eu
: "${RUNNER_TEMP:?run on a GitHub runner}"
: "${GITHUB_PATH:?run on a GitHub runner}"
source scripts/trunk-versions.sh

locked=$(python3 -I -c '
import tomllib
with open("Cargo.lock", "rb") as lock:
    version, = (p["version"] for p in tomllib.load(lock)["package"] if p["name"] == "wasm-bindgen")
    print(version)
')
if [ "$locked" != "$HUB_WASM_BINDGEN_VERSION" ]; then
    echo "update ci-install-trunk.sh to wasm-bindgen $locked and its SHA (pin in scripts/trunk-versions.sh)" >&2
    exit 1
fi

temp=$RUNNER_TEMP
if command -v cygpath > /dev/null; then temp=$(cygpath -u "$temp"); fi
cache="$HOME/.cache/hub-ui"
bin="$temp/hub-ui"
mkdir -p "$cache" "$bin"

install_tool() {
    local url=$1 sha=$2 member=$3
    local archive="$cache/$sha.${url##*.}" tool="$bin/${member##*/}"
    if [ ! -f "$archive" ]; then
        curl -fsSL --retry 3 -o "$archive" "$url"
    fi
    echo "$sha  $archive" | sha256sum -c -
    case $url in
    # Git Bash on GitHub's Windows machines has no unzip.
    *.zip) python3 -I -c 'import sys, zipfile; sys.stdout.buffer.write(zipfile.ZipFile(sys.argv[1]).read(sys.argv[2]))' \
        "$archive" "$member" > "$tool" ;;
    *) tar -xzOf "$archive" "$member" > "$tool" ;;
    esac
    chmod +x "$tool"
    "$tool" --version
}

trunk=https://github.com/trunk-rs/trunk/releases/download/v$HUB_TRUNK_VERSION
bindgen=https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$HUB_WASM_BINDGEN_VERSION
binaryen=https://github.com/WebAssembly/binaryen/releases/download/version_$HUB_WASM_OPT_VERSION
# wasm-bindgen matches Cargo.lock, and wasm-opt is the version this Trunk release uses.
case ${RUNNER_OS:?run on a GitHub runner} in
Linux)
    install_tool "$trunk/trunk-x86_64-unknown-linux-musl.tar.gz" \
        4a90216d93c553f3d8b7401fce0dee588e0fb1eb1c6a379ebac81fabe820f25b trunk
    name=wasm-bindgen-$HUB_WASM_BINDGEN_VERSION-x86_64-unknown-linux-musl
    install_tool "$bindgen/$name.tar.gz" \
        9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f "$name/wasm-bindgen"
    install_tool "$binaryen/binaryen-version_$HUB_WASM_OPT_VERSION-x86_64-linux.tar.gz" \
        b5bf1f0eaf17c63ee588ff7a5954dc8f6ce2c26989051c66f24dfe9ece3e46db "binaryen-version_$HUB_WASM_OPT_VERSION/bin/wasm-opt"
    echo "$bin" >> "$GITHUB_PATH"
    ;;
Windows)
    install_tool "$trunk/trunk-x86_64-pc-windows-msvc.zip" \
        d8bb35a396c6bc3df97ce108b945cb4b2f15f71b8be0972efd48b5e02664bcef trunk.exe
    name=wasm-bindgen-$HUB_WASM_BINDGEN_VERSION-x86_64-pc-windows-msvc
    install_tool "$bindgen/$name.tar.gz" \
        844d23f1b56097549b936dd2e0d561fadebc1e8c9e985d5068b6b919654104ad "$name/wasm-bindgen.exe"
    install_tool "$binaryen/binaryen-version_$HUB_WASM_OPT_VERSION-x86_64-windows.tar.gz" \
        2f4edac1703a2f695254d6ff52ede03481e67db1f094915763d863158c17d9bc "binaryen-version_$HUB_WASM_OPT_VERSION/bin/wasm-opt.exe"
    cygpath -w "$bin" >> "$GITHUB_PATH"
    ;;
*)
    echo "no pinned Trunk for $RUNNER_OS" >&2
    exit 1
    ;;
esac
