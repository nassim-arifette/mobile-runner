#!/usr/bin/env bash
# Keep the release payload and the patched binary separate. AppRun sets up Darling
# and stable payload paths. Its dispatch and all child calls use this build.
set -euo pipefail
umask 077
(( $# == 3 )) || { echo "Usage: bash stage.sh SQUASHFS_ROOT BINARY NEW_DIRECTORY" >&2; exit 2; }
app=$(realpath -e -- "$1")
bin=$(realpath -e -- "$2")
dest=$(realpath -m -- "$3")
[[ -f $bin && -x $bin ]]
case $(<"$app/usr/share/x86sim/VERSION") in
    0.23.0|0.22.1|0.22.0|0.21.0|0.16.0) ;;
    *) echo "Expected x86Sim 0.23.0, 0.22.1, 0.22.0, 0.21.0 or 0.16.0" >&2; exit 1 ;;
esac
[[ $(grep -Fxc 'B=$APP/tools/launcher/target/release' "$app/AppRun") == 1 ]]
mkdir -- "$dest"
mkdir "$dest/bin"
install -m 700 "$bin" "$dest/bin/x86sim"
ln -s "$app/usr" "$dest/usr"
# The launcher looks for firmware helpers beside its own executable.
# Keep the release's files in place and preserve incomplete catalogs.
for name in ikernel fwprep guest guest-mac gpu; do
    helper="usr/share/x86sim/bin/$name"
    if [[ -e "$app/$helper" ]]; then
        ln -s "../$helper" "$dest/bin/$name"
    fi
done
sed 's|^B=\$APP/tools/launcher/target/release$|B="$HERE/bin"|' "$app/AppRun" > "$dest/x86sim"
grep -Fqx 'B="$HERE/bin"' "$dest/x86sim"
chmod 700 "$dest/x86sim"
printf 'Launcher staged at %s/x86sim\n' "$dest"
