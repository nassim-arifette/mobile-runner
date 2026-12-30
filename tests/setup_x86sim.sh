#!/usr/bin/env bash
# Offline by default. Supply an AppImage path (or --download) to also test
# extraction and a real MCP inventory in an isolated, empty user profile.
# Add --runner BINARY to include the embedded installer and Studio diagnostics.
set -euo pipefail
usage() {
    echo 'usage: bash tests/setup_x86sim.sh [--runner BINARY] [release.AppImage|--download]' >&2
    exit 1
}
runner=
if [[ ${1:-} == --runner ]]; then
    (( $# == 3 )) && [[ -f $2 && -x $2 ]] || usage
    runner=$(realpath "$2")
    shift 2
fi
(( $# <= 1 )) || usage
installer="$(dirname "$0")/../setup/x86sim.sh"
release=$(sed -n 's/^version=//p' "$installer")
[[ $release =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo 'Missing or ambiguous x86Sim release pin' >&2; exit 1; }
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp/home with spaces" MOBILE_X86SIM_PRINT_PATH=1
export X86SIM_DATA="$tmp/data" X86SIM_CACHE="$tmp/cache"
export XDG_DATA_HOME="$tmp/xdg" XDG_CACHE_HOME="$tmp/xdg-cache" XDG_CONFIG_HOME="$tmp/config"
base="$HOME/.local/lib/x86sim"
target="$base/$release"

reject() {
    local reason=$1
    shift
    if bash "$installer" "$@" >"$tmp/out" 2>"$tmp/error"; then
        echo "setup unexpectedly passed ($reason)" >&2
        exit 1
    fi
    grep -Fq "$reason" "$tmp/error" || { cat "$tmp/error" >&2; exit 1; }
    test ! -s "$tmp/out"
}

bad="$tmp/untrusted.AppImage"
printf '#!/bin/sh\ntouch "%s"\n' "$tmp/executed" > "$bad"
reject 'usage:' a b
reject 'cannot read archive' "$tmp/no.AppImage"
reject 'SHA-256 mismatch' "$bad"
test ! -e "$tmp/executed"
test -z "$(ls -A "$base")"
ln -s "$tmp/nonexistent" "$target"
reject 'refusing to replace'
test -L "$target"
unlink "$target"
mkdir "$target"
echo keep > "$target/marker"
reject 'refusing to replace'
grep -qx keep "$target/marker"
mv "$target" "$tmp/incomplete"

# Stage the optional compatibility launcher beside a read-only release.
compat="$(dirname "$0")/../setup/x86sim"
app="$tmp/extracted release"
mkdir -p "$app/usr/share/x86sim" "$app/tools/launcher/target/release"
cat > "$app/AppRun" <<'SCRIPT'
#!/usr/bin/env bash
HERE=$(dirname "$0")
APP=$HERE
B=$APP/tools/launcher/target/release
exec "$B/x86sim" "$@"
SCRIPT
printf '#!/bin/sh\necho stock\n' > "$app/tools/launcher/target/release/x86sim"
printf '#!/bin/sh\necho "staged $1"\n' > "$tmp/custom"
chmod 700 "$app/AppRun" "$app/tools/launcher/target/release/x86sim" "$tmp/custom"
for version in 0.16.0 0.21.0 0.22.0 0.22.1 0.23.0; do
    profile=$version
    if [[ $version == 0.22.1 ]]; then profile=0.22.0; fi
    test -s "$compat/mobile-runner-$profile.patch"
    echo "$version" > "$app/usr/share/x86sim/VERSION"
    dest="$tmp/alternative $version"
    helpers="$app/usr/share/x86sim/bin"
    if [[ $profile == 0.2[23].0 ]]; then
        mkdir -p "$helpers/guest" "$helpers/guest-mac" "$helpers/gpu"
        for name in ikernel fwprep; do
            printf '#!/bin/sh\nexit 0\n' > "$helpers/$name"
            chmod 700 "$helpers/$name"
        done
        touch "$helpers/unrelated"
    fi
    if bash "$compat/build.sh" "$bad" "$app" "$dest" >"$tmp/out" 2>"$tmp/error"; then exit 1; fi
    grep -q 'Unexpected SHA-256' "$tmp/error"
    test ! -e "$dest"
    bash "$compat/stage.sh" "$app" "$tmp/custom" "$dest"
    test "$("$dest/x86sim" 'two words')" = 'staged two words'
    test "$(readlink "$dest/usr")" = "$(realpath "$app/usr")"
    test "$("$app/AppRun")" = stock
    if [[ $profile == 0.2[23].0 ]]; then
        # The launcher checks its own directory before offering firmware.
        for name in ikernel fwprep guest guest-mac gpu; do
            [[ -L "$dest/bin/$name" && "$dest/bin/$name" -ef "$helpers/$name" ]]
        done
        [[ ! -e "$dest/bin/unrelated" ]]
    else
        [[ ! -e "$dest/bin/ikernel" && ! -L "$dest/bin/ikernel" ]]
    fi
    if bash "$compat/stage.sh" "$app" "$tmp/custom" "$dest" 2>"$tmp/error"; then exit 1; fi
done
echo 0.20.0 > "$app/usr/share/x86sim/VERSION"
if bash "$compat/stage.sh" "$app" "$tmp/custom" "$tmp/unsupported" 2>"$tmp/error"; then exit 1; fi
test ! -e "$tmp/unsupported"
# Only the low-memory launcher interprets this opt-in. Use an empty
# environment so the user's launcher settings cannot affect the checks.
low="$(dirname "$0")/../src/linux_engine/low_ram.sh"
session_env() {
    env -i PATH=/usr/bin:/bin X86SIM_KSM=0 "$@" /bin/sh "$low" /usr/bin/env
}
for flag in '' MOBILE_X86SIM_DENSITY=0; do
    session_env ${flag:+"$flag"} >"$tmp/session"
    if grep -Eq '^(X86SIM_JETSAM_|A64_DROP=|X86SIM_OS_LOG=|SIMFB_HZ=)' "$tmp/session"; then exit 1; fi
done
session_env MOBILE_X86SIM_DENSITY=1 >"$tmp/session"
for item in X86SIM_JETSAM_IDLE=15 X86SIM_JETSAM_IDLE_HOT=90 X86SIM_JETSAM_DIRTY_IDLE=45 \
    X86SIM_JETSAM_UISVC=20 X86SIM_JETSAM_APP=20 X86SIM_JETSAM_LAST=30 \
    X86SIM_OS_LOG=off SIMFB_HZ=24 X86SIM_A64_FILETRIM=12 X86SIM_A64_FILETRIM_SETTLE=64 \
    X86SIM_A64_AOT_HUGE=0 X86SIM_A64_AOT_LIVE=0 X86SIM_A64_AOT_SHARE=1 \
    A64_GLIBC_TUNABLES_EXTRA=glibc.malloc.mmap_threshold=262144 \
    X86SIM_ASSISTANTD=dictation 'A64_DROP=com.apple.corespeechd com.apple.campo'; do
    grep -Fxq "$item" "$tmp/session"
done
if grep -Eq '^(X86SIM_MOBILE_RUNNER_DEFER_UPKEEP|X86SIM_AOT_AUTOUPDATE|X86SIM_APP_AOT|X86SIM_MEM_MAX)=' "$tmp/session"; then exit 1; fi
session_env MOBILE_X86SIM_DENSITY=1 A64_DROP= X86SIM_OS_LOG=on SIMFB_HZ=60 \
    X86SIM_JETSAM_IDLE_HOT=600 'A64_GLIBC_TUNABLES_EXTRA=literal λ $HOME' >"$tmp/session"
for item in A64_DROP= X86SIM_OS_LOG=on SIMFB_HZ=60 X86SIM_JETSAM_IDLE_HOT=600 'A64_GLIBC_TUNABLES_EXTRA=literal λ $HOME'; do
    grep -Fxq "$item" "$tmp/session"
done

# Exercise the systemd boundary without requiring systemd in CI.
mkdir "$tmp/commands"
cat > "$tmp/commands/systemd-run" <<'SCRIPT'
#!/bin/bash
set -eu
printf '%s\n' "$@" > "$HOME/parameters"
while [[ $1 != -- ]]; do shift; done
shift
exec "$@"
SCRIPT
cat > "$tmp/commands/session backend" <<'SCRIPT'
#!/bin/bash
set -eu
printf '%s\n' "$@"
SCRIPT
chmod 700 "$tmp/commands/"*
(
    export PATH="$tmp/commands:$PATH"
    session=(bash "$compat/pool.sh")
    backend="$tmp/commands/session backend"
    unset X86SIM_MEM_HIGH
    test "$("${session[@]}" 2048 2304 0 "$backend" mcp)" = mcp
    export X86SIM_MEM_HIGH=3072M MOBILE_X86SIM_POOL_CORES=4
    test "$("${session[@]}" 2048 2304 0 "$backend" version)" = version
    test ! -e "$HOME/parameters"
    for bad in 0 2305 -1 08 1G '2+2'; do
        if "${session[@]}" "$bad" 2304 0 "$backend" mcp 2>"$tmp/error"; then exit 1; fi
    done
    test ! -e "$HOME/parameters"
    test "$("${session[@]}" 2048 2304 0 "$backend" mcp)" = mcp
    for value in --user --scope --collect MemoryHigh=2048M MemoryMax=2304M MemorySwapMax=0M CPUQuota=400% "$backend"; do
        grep -Fxq -- "$value" "$HOME/parameters"
    done
    # Only reviewed, patched builds can route sibling guest scopes
    # without changing caps on the upstream user slice.
    unset X86SIM_MEM_HIGH
    if "${session[@]}" --scopes 1792 2064 4608 "$backend" mcp 2>"$tmp/error"; then exit 1; fi
    grep -q 'staged Mobile Runner' "$tmp/error"
    for version in 0.22.0 0.22.1 0.23.0; do
        echo "$version" > "$app/usr/share/x86sim/VERSION"
        managed="$tmp/alternative $version/x86sim"
        if "${session[@]}" --scopes 1792 2064 4608 "$managed" mcp 2>"$tmp/error"; then exit 1; fi
        printf '# mobilerunner022.slice\n' >> "$tmp/alternative $version/bin/x86sim"
        test "$("${session[@]}" --scopes 1792 2064 4608 "$managed" version)" = 'staged version'
        if X86SIM_IO_MAX=0 "${session[@]}" --scopes 1792 2064 4608 "$managed" mcp 2>"$tmp/error"; then exit 1; fi
        grep -q 'nonzero X86SIM_IO_MAX' "$tmp/error"
        # A fake systemd-run leaves the process outside its declared scope.
        # It must refuse to apply any limits or start a guest.
        if "${session[@]}" --scopes 1792 2064 4608 "$managed" mcp 2>"$tmp/error"; then exit 1; fi
        grep -q 'dedicated Mobile Runner cgroup' "$tmp/error"
        for value in --slice=mobilerunner022.slice 1792 2064 4608 4 "$managed"; do
            grep -Fxq -- "$value" "$HOME/parameters"
        done
        for other in 0.22.2 0.23.1 10.22.0; do
            echo "$other" > "$app/usr/share/x86sim/VERSION"
            if "${session[@]}" --scopes 1792 2064 4608 "$managed" version 2>"$tmp/error"; then exit 1; fi
            grep -q 'staged Mobile Runner' "$tmp/error"
        done
    done
)

# A stand-in for x86Sim's graphics helper. It sees a GPU when the test says
# so, or only through the three variables of the driver that setup selects.
gpu_setup="$(dirname "$0")/../setup/x86sim/gpu.sh"
commit=$(sed -n 's/^commit=//p' "$gpu_setup")
[[ $commit =~ ^[0-9a-f]{40}$ ]] || { echo 'Missing or ambiguous driver pin' >&2; exit 1; }
driver="$base/dozen-${commit:0:12}"
manifest="$driver/share/vulkan/icd.d/dzn_icd.x86_64.json"
graphics="$app/usr/share/x86sim/payload/linux/mtlvk/target/release"
checkout="$tmp/checkout λ/tools/launcher/target/release"
mkdir -p "$graphics" "$tmp/wsl" "$tmp/archives" "$tmp/no tools" "$tmp/tools" "$checkout" \
    "$tmp/checkout λ/linux/mtlvk/target/release"
cat > "$graphics/mtlvk" <<'SCRIPT'
#!/bin/bash
sees=$(cat "$HOME/gpu")
tried=$HOME/tried
if [[ $VK_ADD_DRIVER_FILES == */dzn_icd.x86_64.json && -n $LD_LIBRARY_PATH && $dzn_enable_8bit_loads_stores == true ]]; then
    if [[ $sees == driver ]]; then sees=yes; fi
    if [[ -e $HOME/tried-driver ]]; then tried=$HOME/tried-driver; fi
fi
case $1 in
    --list-gpus)
        if [[ $sees == yes ]]; then auto=false; else auto=true; fi
        printf '[{"id":"soft","name":"VROOOM","type":"cpu","auto":%s}' "$auto"
        if [[ $sees == yes ]]; then printf ',{"id":"ab-12,8086:fd80","name":"Built-in λ","type":"integrated","auto":true}'; fi
        echo ']' ;;
    --floor) cat "$HOME/floor" ;;
    selftest)
        # Like x86Sim, try each GPU and then the CPU, which passes the test.
        echo "$MTLVK_DEVICE_ID" > "$HOME/selftest"
        opened=$(tail -n 1 "$tried")
        while read -r gpu; do
            echo "mtlvk: GPU $gpu id ab-12 [asked: auto]"
            if [[ $gpu != "$opened" ]]; then echo "mtlvk: ${gpu%% (*}: device: not enough λ"; fi
        done < "$tried"
        seq -f 'mtlvk selftest: step %g' 30
        [[ ! -e $HOME/broken ]] || { echo 'mtlvk selftest: FAIL'; exit 1; }
        echo 'mtlvk selftest: PASS' ;;
    *) exit 2 ;;
esac
SCRIPT
# A launcher outside the release, such as a wrapper or an AppImage.
cat > "$tmp/wrapper" <<SCRIPT
#!/bin/sh
if [ "\$1" = shell ]; then
    X86SIM_APP="$app/usr/share/x86sim/payload" exec "\$SHELL" "\$2" "\$3"
fi
printf '%s\n' "\$VK_ADD_DRIVER_FILES" "\$LD_LIBRARY_PATH" "\$dzn_enable_8bit_loads_stores" "\$*"
SCRIPT
# The launcher of a checkout has no such command.
printf '#!/bin/sh\necho "x86sim: unknown command $1" >&2\nseq 400 >&2\nexit 2\n' > "$checkout/x86sim"
cp "$checkout/x86sim" "$tmp/lost"
cp "$graphics/mtlvk" "$tmp/checkout λ/linux/mtlvk/target/release/"
printf '#!/bin/sh\nexit 1\n' > "$tmp/no tools/pkg-config"
printf '#!/bin/sh\ncase "$*" in *"import "[mpy]*) exit 0;; esac\nexec "%s" "$@"\n' "$(command -v python3)" > "$tmp/tools/python3"
for name in g++ pkg-config ninja bison flex; do printf '#!/bin/sh\nexit 0\n' > "$tmp/tools/$name"; done
chmod 700 "$graphics/mtlvk" "$tmp/checkout λ/linux/mtlvk/target/release/mtlvk" "$checkout/x86sim" \
    "$tmp/lost" "$tmp/wrapper" "$tmp/no tools/"* "$tmp/tools/"*
(
    installer=$gpu_setup
    unset VK_ADD_DRIVER_FILES LD_LIBRARY_PATH dzn_enable_8bit_loads_stores
    export MOBILE_X86SIM_WSL_GPU="$tmp/wsl/dxg" MOBILE_X86SIM_WSL_LIBRARIES="$tmp/wsl"
    export MOBILE_X86SIM_LINUX_GPUS="$tmp/dri"
    select_driver() { test "$(bash "$gpu_setup" "$@" 2>"$tmp/error")" = "$manifest"; }
    # The CPU passes the drawing test as well. That proves nothing about the GPU.
    drew_on_cpu() {
        grep -Fq 'could not open the GPU, as shown above, and drew on the CPU' "$tmp/error"
        grep -Fqx 'mtlvk: Built-in λ: device: not enough λ' "$tmp/error"
        ! grep -q 'selftest: ' "$tmp/error"
    }
    echo yes > "$HOME/gpu"
    echo 'the floor λ' > "$HOME/floor"
    intel='Built-in λ (integrated, Dozen (git-1c6c3af01b), 8086:fd80)'
    cpu='VROOOM (cpu, vrooom, 1ae0:c0de)'
    echo "$intel" > "$HOME/tried"
    reject 'usage:'
    reject 'no executable x86Sim' "$tmp/no launcher"
    reject 'cannot find the graphics helper' "$tmp/lost"
    grep -q 'unknown command shell' "$tmp/error"
    test "$(wc -l < "$tmp/error")" -lt 10
    test -z "$(bash "$gpu_setup" "$app/AppRun" 2>"$tmp/error")"
    grep -Fq 'already draws on Built-in λ' "$tmp/error"
    grep -qx auto "$HOME/selftest"
    # The list can name a GPU that x86Sim cannot open.
    printf '%s\n' "$intel" "$cpu" > "$HOME/tried"
    reject 'A newer distribution or graphics driver can solve this' "$app/AppRun"
    drew_on_cpu
    echo "$intel" > "$HOME/tried"

    echo driver > "$HOME/gpu"
    WSL_DISTRO_NAME=Test reject 'sees no GPU' "$app/AppRun"
    if ! grep -qi microsoft /proc/sys/kernel/osrelease; then
        unset WSL_DISTRO_NAME
        mkdir "$tmp/dri"
        reject 'Linux shows no GPU' "$app/AppRun"
        touch "$tmp/dri/renderD128"
        chmod 000 "$tmp/dri/renderD128"
        reject "cannot open $tmp/dri/renderD128. Run sudo usermod -aG render" "$app/AppRun"
        # One that the user can open is enough.
        touch "$tmp/dri/renderD129"
        reject 'mesa-vulkan-drivers installs it' "$app/AppRun"
        grep -q 'For NVIDIA, install its own driver' "$tmp/error"
        echo 'below the floor: lacks λ' > "$HOME/floor"
        reject 'needs the items above from your GPU and its driver' "$app/AppRun"
        grep -qx 'below the floor: lacks λ' "$tmp/error"
    fi
    touch "$tmp/wsl/dxg"
    reject 'Direct3D 12 is missing' "$app/AppRun"
    touch "$tmp/wsl/libd3d12.so"
    MOBILE_X86SIM_BUILD_TOOLS="$tmp/no tools" reject 'libdrm-dev zlib1g-dev' "$app/AppRun" "$tmp/archives"
    for name in mesa directx-headers meson; do echo untrusted > "$tmp/archives/$name.tar.gz"; done
    # The Python of a virtual environment, first in this shell, lacks modules.
    PATH="$tmp/no tools:$PATH" MOBILE_X86SIM_BUILD_TOOLS="$tmp/tools" \
        reject 'unexpected SHA-256 for mesa.tar.gz' "$app/AppRun" "$tmp/archives"
    test -z "$(find "$base" -name '.dozen.*' -print -quit)"
    test ! -e "$driver"

    mkdir -p "$driver/lib" "${manifest%/*}"
    touch "$manifest"
    reject 'incomplete driver' "$app/AppRun"
    touch "$driver/lib/libvulkan_dzn.so"
    select_driver "$app/AppRun"
    grep -qx auto "$HOME/selftest"
    grep -Fqx "x86Sim's drawing test passed on Built-in λ" "$tmp/error"
    select_driver "$tmp/wrapper"
    select_driver "$checkout/x86sim"
    # A shell that exports the driver does not make the check pass early.
    VK_ADD_DRIVER_FILES=$manifest LD_LIBRARY_PATH=/own dzn_enable_8bit_loads_stores=true select_driver "$app/AppRun"
    # Phones use the second GPU when the first one does not open.
    printf '%s\n' "$intel" 'Second λ (discrete, Dozen, 1002:73df)' > "$HOME/tried"
    select_driver "$app/AppRun"
    grep -Fqx "x86Sim's drawing test passed on Second λ" "$tmp/error"
    printf '%s\n' "$intel" "$cpu" > "$HOME/tried"
    reject 'Update the graphics driver in Windows' "$app/AppRun"
    drew_on_cpu
    # A driver of the distribution that lists the GPU but cannot open it does
    # not stand in the way of this one.
    echo yes > "$HOME/gpu"
    echo "$intel" > "$HOME/tried-driver"
    select_driver "$app/AppRun"
    drew_on_cpu
    grep -Fqx "x86Sim's drawing test passed on Built-in λ" "$tmp/error"
    rm "$HOME/tried-driver"
    # One that opens the GPU but cannot draw comes first in both tests.
    echo "$intel" > "$HOME/tried"
    touch "$HOME/broken"
    reject 'x86Sim tries that one first' "$app/AppRun"
    grep -q 'Trying the driver for WSL 2' "$tmp/error"
    echo driver > "$HOME/gpu"
    reject "drawing test did not pass on Built-in λ. Update the graphics driver in Windows, run" "$app/AppRun"
    grep -qx 'mtlvk selftest: FAIL' "$tmp/error"
    test "$(wc -l < "$tmp/error")" -lt 25
    rm "$HOME/broken"
    echo no > "$HOME/gpu"
    echo 'the floor λ' > "$HOME/floor"
    reject 'needs Direct3D 12 Shader Model 6.6' "$app/AppRun"
    grep -qx 'the floor λ' "$tmp/error"

    if [[ -n $runner ]]; then
        export MOBILE_RUNNER_HOME="$tmp/gpu runner home"
        unset MOBILE_X86SIM_BIN MOBILE_X86SIM_DISTRO
        variables() { "$runner" x86sim one 'λ two' | paste -sd '|'; }
        "$runner" setup x86sim --use "$tmp/wrapper"
        if "$runner" setup x86sim --gpu 2>"$tmp/error"; then exit 1; fi
        test "$(variables)" = '|||one λ two'
        echo driver > "$HOME/gpu"
        "$runner" setup x86sim --gpu
        test "$(variables)" = "$manifest|/usr/lib/wsl/lib|true|one λ two"
        # A driver that the user exports comes first. Without it, or when it
        # does not work, x86Sim still finds this one.
        test "$(VK_ADD_DRIVER_FILES=/own/driver.json LD_LIBRARY_PATH=/own/lib variables)" = \
            "/own/driver.json:$manifest|/own/lib:/usr/lib/wsl/lib|true|one λ two"
        test "$(VK_ADD_DRIVER_FILES=$manifest LD_LIBRARY_PATH=/usr/lib/wsl/lib variables)" = \
            "$manifest|/usr/lib/wsl/lib|true|one λ two"
        # The driver of the earlier setup can be the one that fails now.
        touch "$HOME/broken"
        if "$runner" setup x86sim --gpu 2>"$tmp/error"; then exit 1; fi
        grep -q 'setup x86sim --no-gpu' "$tmp/error"
        test "$(variables)" = "$manifest|/usr/lib/wsl/lib|true|one λ two"
        rm "$HOME/broken"
        # The choice of a launcher does not undo the choice of a driver.
        "$runner" setup x86sim --use "$tmp/wrapper"
        test "$(variables)" = "$manifest|/usr/lib/wsl/lib|true|one λ two"
        "$runner" setup x86sim --no-gpu
        test "$(variables)" = '|||one λ two'
        "$runner" setup x86sim --gpu
        # Nothing to add once the Linux driver does the job.
        echo yes > "$HOME/gpu"
        "$runner" setup x86sim --gpu
        test "$(variables)" = '|||one λ two'
    fi
)
rm -r "$driver"

echo 'x86Sim offline rejection and cleanup tests passed'

if (( ! $# )); then exit 0; fi
if [[ $1 == --download ]]; then set --; fi
if [[ -n $runner ]]; then
    # Exercise the embedded installer before the standalone script can populate
    # the cache. Both entry points must select the same reviewed release.
    export MOBILE_RUNNER_HOME="$tmp/runner home"
    unset MOBILE_X86SIM_BIN MOBILE_X86SIM_DISTRO X86SIM_CONFIG
    "$runner" setup x86sim "$@"
    "$runner" setup x86sim
    test -x "$target/AppRun"
    test ! -e "$X86SIM_DATA"
fi
exe=$(bash "$installer" "$@")
test "$exe" = "$target/AppRun"
test ! -e "$X86SIM_DATA"
test -z "$(find "$target" -type f -perm /6000 -print -quit)"
test -z "$(find "$base" -name '.install.*' -print -quit)"
test "$(bash "$installer")" = "$exe"
reject 'SHA-256 mismatch' "$bad"

if [[ -n $runner ]]; then
    "$runner" list-x86sim --live --firmware > "$tmp/phones.json"
    "$runner" check-x86sim > "$tmp/host.json"
    python3 -I -B - "$tmp" "$release" <<'PY'
import json
from pathlib import Path
import sys

root = Path(sys.argv[1])
data = json.loads((root / "phones.json").read_bytes())
assert data["version"] == sys.argv[2] and data["supports_firmware"] and data["supports_clone"]
assert len(data["models"]) == 85 and len(data["firmwares"]) == 6
assert not any(row.get("installed") for row in data["phones"] + data["firmwares"])
assert all("url" not in row and "devices" not in row for row in data["firmwares"])
host = json.loads((root / "host.json").read_bytes())
assert host["schema"] == 1 and host["ready"] is False and host["checks"] and not host["phones"]
PY
    python3 -I -B "$(dirname "$0")/inspect_x86sim.py" --runner "$runner"
fi

timeout 60 "$exe" mcp > "$tmp/mcp.jsonl" <<'EOF'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"mobile-runner","version":"0.2.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"sim_devices","arguments":{}}}
{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"sim_pairs","arguments":{}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"phones_list","arguments":{}}}
EOF
python3 -I - "$tmp/mcp.jsonl" "$release" <<'PY'
import json, sys
with open(sys.argv[1]) as log:
    replies = {r["id"]: r["result"] for r in map(json.loads, log) if "id" in r}
assert replies[1]["serverInfo"] == {"name": "x86sim", "version": sys.argv[2]}
assert {"prompts", "resources", "tools"} <= replies[1]["capabilities"].keys()
tools = {t["name"]: t["inputSchema"]["properties"] for t in replies[3]["tools"]}
assert {"sim_devices", "sim_pairs", "phones_list", "sim_pause", "sim_resume", "sim_clone", "screenshot", "app_install", "aot_status"} <= tools.keys()
assert "settle" in tools["screenshot"]
assert replies[4]["structuredContent"]["pairs"] == []
assert replies[5]["structuredContent"]["phones"] == []
inventory = replies[2]["structuredContent"]
assert inventory["devices"] == inventory["runtimes"] == []
assert all(any(m.startswith(family) for m in inventory["models"])
           for family in ["iPhone", "iPad", "Apple TV", "Apple Watch", "Apple Vision Pro"])
PY
test -z "$(ls -A "$X86SIM_DATA/runtimes")"
printf 'changed' >> "$exe"
reject 'different release'
test "$(tail -c 7 "$exe")" = changed
echo 'x86Sim release verification, offline reuse and empty MCP inventory passed'
