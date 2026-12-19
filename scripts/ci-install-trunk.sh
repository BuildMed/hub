#!/usr/bin/env bash
# Linux x86-64 GitHub runner. Verify the upstream release archives even on a cache hit.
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

cache="$HOME/.cache/hub-ui"
bin="$RUNNER_TEMP/hub-ui"
mkdir -p "$cache" "$bin"

install_tool() {
    local url=$1 sha=$2 member=$3
    local archive="$cache/$sha.tar.gz" tool="$bin/${member##*/}"
    if [ ! -f "$archive" ]; then
        curl -fsSL --retry 3 -o "$archive" "$url"
    fi
    echo "$sha  $archive" | sha256sum -c -
    tar -xOzf "$archive" "$member" > "$tool"
    chmod +x "$tool"
    "$tool" --version
}

install_tool "https://github.com/trunk-rs/trunk/releases/download/v${HUB_TRUNK_VERSION}/trunk-x86_64-unknown-linux-musl.tar.gz" \
    4a90216d93c553f3d8b7401fce0dee588e0fb1eb1c6a379ebac81fabe820f25b trunk
# Match wasm-bindgen in Cargo.lock and the wasm-opt version used by this Trunk release.
install_tool "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${HUB_WASM_BINDGEN_VERSION}/wasm-bindgen-${HUB_WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl.tar.gz" \
    9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f "wasm-bindgen-${HUB_WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl/wasm-bindgen"
install_tool "https://github.com/WebAssembly/binaryen/releases/download/version_${HUB_WASM_OPT_VERSION}/binaryen-version_${HUB_WASM_OPT_VERSION}-x86_64-linux.tar.gz" \
    b5bf1f0eaf17c63ee588ff7a5954dc8f6ce2c26989051c66f24dfe9ece3e46db "binaryen-version_${HUB_WASM_OPT_VERSION}/bin/wasm-opt"

echo "$bin" >> "$GITHUB_PATH"
