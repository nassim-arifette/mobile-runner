#!/usr/bin/env bash
# Build the experimental Linux launcher beside an extracted, unmodified AppImage.
set -euo pipefail
umask 077
unset CDPATH
here=$(cd -- "$(dirname -- "$0")" && pwd -P)
(( $# == 3 )) || { echo "Usage: bash build.sh SOURCE.tar.gz SQUASHFS_ROOT NEW_DIRECTORY" >&2; exit 2; }
archive=$(realpath -e -- "$1")
app=$(realpath -e -- "$2")
work=$(realpath -m -- "$3")
check() {
    local digest
    digest=$(sha256sum < "$1")
    [[ ${digest%% *} == "$2" ]] || { echo "Unexpected SHA-256 for $1" >&2; exit 1; }
}
version=$(<"$app/usr/share/x86sim/VERSION")
profile=$version
case "$version" in
    0.23.0) check "$archive" ba99cc5447777bf19d38aa18775e194b4294a03ece958c34d1a3bd3af8807731 ;;
    0.22.1)
        check "$archive" fbe4ff092cd34fcfe7e59e834d9a9e06a19dcaf39f35d07f0de516366dd5d0ec
        # Both reviewed 0.22 releases have identical boot and cache code.
        profile=0.22.0
        ;;
    0.22.0) check "$archive" 43de302d8f690016a8a17eca2b7b1b8f1f01f76fe986da3693a54222ab3ffd36 ;;
    0.21.0) check "$archive" 35da9760e3cfd33becb581ada1b99d62110b41232d9e8a8d2785a52c64b00fc9 ;;
    0.16.0) check "$archive" a7cf484602d323658ef75ffaa30fb00a16fca68c9e683c191dfc6d1aeb37ca58 ;;
    *) echo "Expected x86Sim 0.23.0, 0.22.1, 0.22.0, 0.21.0 or 0.16.0" >&2; exit 1 ;;
esac
check "$app/AppRun" 97ab48f5387d05e7d002f053427a4d0a7e921d9ab46a07efaf87639008cd1937
mkdir -- "$work"
mkdir "$work/source"
tar -xzf "$archive" --strip-components=1 -C "$work/source"
patch --batch --fuzz=0 -p1 -d "$work/source" < "$here/mobile-runner-$profile.patch"
if [[ $profile == 0.23.0 || $profile == 0.22.0 ]]; then
    install -m 600 "$here/prepared.rs" "$work/source/tools/launcher/core/src/boot/prepared.rs"
fi
(
    cd "$work/source/tools/launcher"
    export CARGO_PROFILE_RELEASE_OPT_LEVEL=2 CARGO_PROFILE_RELEASE_CODEGEN_UNITS=32
    CARGO_TARGET_DIR="$work/target" cargo build --locked --release --bin x86sim
)
bash "$here/stage.sh" "$app" "$work/target/release/x86sim" "$work/launcher"
