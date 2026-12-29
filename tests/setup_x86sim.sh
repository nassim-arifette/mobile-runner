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
