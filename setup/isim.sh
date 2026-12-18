#!/usr/bin/env bash
# Install only the independent isim runtime and its SDK. An optional first
# argument names a local release archive for offline use.
set -euo pipefail
umask 077

fail() { printf 'isim setup failed: %s\n' "$*" >&2; exit 1; }
require() { command -v "$1" >/dev/null 2>&1 || fail "missing command $1"; }

(( $# <= 1 )) || fail 'usage: bash setup/isim.sh [release.tar.gz]'
[[ $(uname -sm) == 'Linux x86_64' ]] || fail 'requires x86-64 Linux or WSL2'
[[ -n "${HOME:-}" && "$HOME" == /* && "$HOME" != / ]] || fail 'an absolute user HOME is required'
for cmd in python3 sha256sum getconf ldd readlink realpath mkfifo; do require "$cmd"; done
python3 -I -c 'import sys; sys.exit(sys.version_info < (3, 8))' || fail 'Python 3.8+ is required'
glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null || true)
if [[ ! $glibc =~ ^glibc\ ([0-9]+)\.([0-9]+) ]] ||
   ! (( BASH_REMATCH[1] > 2 || (BASH_REMATCH[1] == 2 && BASH_REMATCH[2] >= 35) )); then
    fail 'requires glibc 2.35+ (for example Debian 12+ or Ubuntu 22.04+)'
fi
if ! command -v fc-match >/dev/null || [[ -z $(fc-match -f '%{file}' sans-serif) ]]; then
    fail 'install fontconfig and a sans-serif font in this Linux distribution'
fi

version=0.36.0
digest=d8c53a24daa9eddbad0bc8e51efe93d3854c9f2d868f3d7f452102aa34746520
base="$HOME/.local/lib/isim"
target="$base/$version"
url="https://github.com/kolabs-dev/isim/releases/download/v$version/isim-$version-linux-x86_64.tar.gz"

matches_sha256() {
    local sum
    sum=$(sha256sum < "$1") && [[ ${sum%% *} == "$2" ]]
}

check_release() {
    local dir=$1 deps
    # Check the two entry points before running a pre-existing installation.
    # Their hashes are from the pinned, archive-verified SDK below.
    [[ -x "$dir/bin/isim" && -x "$dir/bin/isim-runtime" && -f "$dir/sdk/SDKSettings.json" ]] &&
        matches_sha256 "$dir/bin/isim" 543489aeb98d4953c376db3acb2f1acac0d8cd8186f265b02f6e03b76ae22a6f &&
        matches_sha256 "$dir/bin/isim-runtime" bc315ec13d6e80697a28afd38bb2de61a8a31a518f87359f0dea2fc0eb3250e1 ||
        fail "incomplete or different release at $dir, refusing to replace it"
    deps=$(LC_ALL=C ldd "$dir/bin/isim-runtime" 2>&1) || fail "cannot inspect runtime libraries: $deps"
    if [[ $deps == *'not found'* ]]; then
        printf '%s\n' "$deps" | grep 'not found' >&2 || true
        fail 'install the missing Linux libraries listed above and retry'
    fi
}

if [[ -e "$target" || -L "$target" ]]; then
    check_release "$target"
    printf 'Using existing isim %s\n' "$version" >&2
else
    for cmd in mkdir mktemp tar gzip mv rm; do require "$cmd"; done
    mkdir -p -- "$base"
    stage=$(mktemp -d "$base/.install.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    archive="$stage/release.tar.gz"
    if (( $# )); then
        require cp
        [[ -f "$1" && -r "$1" ]] || fail "cannot read archive $1"
        cp -- "$1" "$archive"
    else
        require curl
        printf 'Downloading isim %s for Linux x86-64\n' "$version" >&2
        curl -q --proto '=https' --proto-redir '=https' --retry 3 --connect-timeout 20 \
            --max-time 600 -fsSL "$url" -o "$archive" || fail "download failed from $url"
    fi
    matches_sha256 "$archive" "$digest" || fail 'archive SHA-256 mismatch'
    mkdir "$stage/release"
    tar -xzf "$archive" --no-same-owner --strip-components=1 -C "$stage/release"
    check_release "$stage/release"
    # Publish on the same filesystem and never overwrite a concurrent install.
    mv -nT -- "$stage/release" "$target"
    [[ ! -e "$stage/release" ]] || fail "another installation appeared at $target, please retry"
fi

export MOBILE_ISIM_BIN="$target/bin/isim"
if [[ ${MOBILE_ISIM_PRINT_PATH:-} == 1 ]]; then
    printf '%s\n' "$MOBILE_ISIM_BIN"
else
    printf 'isim executable: %s\n' "$MOBILE_ISIM_BIN"
    printf 'export MOBILE_ISIM_BIN=%q\n' "$MOBILE_ISIM_BIN"
fi
