#!/usr/bin/env bash
# Install only the release launcher. AppRun with no arguments opens the
# upstream wizard, so never invoke it during setup, even for validation.
set -euo pipefail
umask 077
export LC_ALL=C
unset CDPATH

fail() { printf 'x86Sim setup failed: %s\n' "$*" >&2; exit 1; }
require() { command -v "$1" >/dev/null 2>&1 || fail "missing command $1"; }

(( $# <= 1 )) || fail 'usage: bash setup/x86sim.sh [release.AppImage]'
[[ $(uname -sm) == 'Linux x86_64' ]] || fail 'requires x86-64 Linux or WSL2'
(( EUID != 0 )) || fail 'run setup as your regular Linux user'
[[ ${HOME:-} == /* && $HOME != / && $HOME != *[[:cntrl:]]* ]] || fail 'an absolute user HOME is required'
for cmd in getconf sha256sum find sort xargs ldd flock; do require "$cmd"; done
for cmd in unzip tar gzip; do
    command -v "$cmd" >/dev/null 2>&1 ||
        printf 'Install %s inside Linux to use x86Sim with compressed builds.\n' "$cmd" >&2
done
glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null || true)
if [[ ! $glibc =~ ^glibc\ ([0-9]+)\.([0-9]+) ]] ||
   ! (( BASH_REMATCH[1] > 2 || (BASH_REMATCH[1] == 2 && BASH_REMATCH[2] >= 39) )); then
    fail 'requires glibc 2.39+ (for example Debian 13+ or Ubuntu 24.04+)'
fi

version=0.18.0
url="https://github.com/x86sim/x86sim/releases/download/v$version/x86sim-$version-x86_64.AppImage"
digest=64bc07a8d1a887876b0814e8fee9350ed1f80aa4d06b5284c179dc64f74247bc
base="$HOME/.local/lib/x86sim"
target="$base/$version"

check_archive() {
    local sum
    [[ -f "$1" && -r "$1" ]] || fail "cannot read archive $1"
    sum=$(sha256sum < "$1")
    [[ ${sum%% *} == "$digest" ]] || fail 'AppImage SHA-256 mismatch'
}

# Include symlink destinations as well as file contents. AppRun later copies
# its payload into the user's data directory. Verify it even on offline reuse.
check_release() {
    local dir=$1 deps sum
    local cli="$1/usr/share/x86sim/payload/tools/launcher/target/release/x86sim"
    [[ -d "$dir" && ! -L "$dir" && -x "$dir/AppRun" && -x "$cli" ]] ||
        fail "incomplete release at $dir, refusing to replace it"
    sum=$(cd -- "$dir" && {
        find . -printf '%y %p %l\0' | sort -z &&
        find . -type f -print0 | sort -z | xargs -0 sha256sum --
    } | sha256sum)
    [[ ${sum%% *} == c3a36d9dc038f16e628e47c6731a939148d117db798ba9d7956ce25657a78100 ]] ||
        fail "different release at $dir, refusing to replace it"
    deps=$(ldd "$cli" 2>&1) || fail "cannot inspect launcher libraries: $deps"
    [[ $deps != *'not found'* ]] || fail "install the missing Linux libraries and retry: $deps"
}

if [[ -e "$target" || -L "$target" ]]; then
    if (( $# )); then check_archive "$1"; fi
    check_release "$target"
    printf 'Using existing x86Sim %s\n' "$version" >&2
else
    for cmd in mkdir mktemp chmod mv rm; do require "$cmd"; done
    mkdir -p -- "$base"
    stage=$(mktemp -d "$base/.install.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    image="$stage/release.AppImage"
    if (( $# )); then
        require cp
        [[ -f "$1" && -r "$1" ]] || fail "cannot read archive $1"
        cp -- "$1" "$image"
    else
        require curl
        printf 'Downloading x86Sim %s for Linux x86-64\n' "$version" >&2
        curl -q --proto '=https' --proto-redir '=https' --retry 3 --connect-timeout 20 \
            --max-time 600 -fsSL "$url" -o "$image" || fail "download failed from $url"
    fi
    check_archive "$image"
    chmod 700 "$image"
    # AppImage extraction works without FUSE, a mount or root privileges.
    (cd -- "$stage" && ./release.AppImage --appimage-extract >/dev/null)
    release="$stage/squashfs-root"
    find "$release" -type f -perm /6000 -exec chmod ug-s -- {} +
    check_release "$release"
    mv -nT -- "$release" "$target"
    [[ ! -e "$release" ]] || fail "another installation appeared at $target, please retry"
fi

if [[ ${MOBILE_X86SIM_PRINT_PATH:-} == 1 ]]; then
    printf '%s\n' "$target/AppRun"
else
    printf 'export MOBILE_X86SIM_BIN=%q\n' "$target/AppRun" >&2
fi
