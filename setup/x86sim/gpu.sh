#!/usr/bin/env bash
# Let x86Sim draw on this computer's GPU, including one built into the
# processor. Linux needs only the distribution's Vulkan driver. In WSL 2 the
# single way to the GPU is Mesa's Dozen (Vulkan on Direct3D 12). x86Sim keeps
# the version it needs as source code, so build that one here.
set -euo pipefail
umask 077
export LC_ALL=C
unset CDPATH

say() { printf '%s\n' "$*" >&2; }
fail() { say "GPU setup failed: $*"; exit 1; }

(( $# == 1 || $# == 2 )) || fail 'usage: bash setup/x86sim/gpu.sh LAUNCHER [FOLDER_WITH_ARCHIVES]'
[[ $(uname -sm) == 'Linux x86_64' ]] || fail 'requires x86-64 Linux or WSL 2'
(( EUID != 0 )) || fail 'run setup as your regular Linux user'
[[ ${HOME:-} == /* && $HOME != / && $HOME != *[[:cntrl:]:]* ]] || fail 'an absolute user HOME without colons is required'
command -v python3 >/dev/null || fail 'missing command python3'
launcher=$1
archives=${2:+$(realpath -e -- "$2")}
# The tests replace these four paths.
device=${MOBILE_X86SIM_WSL_GPU:-/dev/dxg}
linux=${MOBILE_X86SIM_LINUX_GPUS:-/dev/dri}
windows=${MOBILE_X86SIM_WSL_LIBRARIES:-/usr/lib/wsl/lib}
tools=${MOBILE_X86SIM_BUILD_TOOLS:-/usr/bin:/bin}
base="$HOME/.local/lib/x86sim"
# A driver from an earlier run, exported in this shell only, proves nothing.
if [[ :${VK_ADD_DRIVER_FILES:-} == *":$base/dozen-"* ]]; then unset VK_ADD_DRIVER_FILES; fi

# mtlvk draws for every phone. Look for it as in a release and in a checkout.
# For a wrapper or an AppImage file, ask the release where it runs from. This
# command opens neither the setup wizard nor a phone.
helper_path=linux/mtlvk/target/release/mtlvk
launcher=$(command -v -- "$launcher") || fail "no executable x86Sim at $1"
folder=$(dirname -- "$(realpath -e -- "$launcher")")
helper="$folder/usr/share/x86sim/payload/$helper_path"
if [[ ! -x $helper ]]; then helper="$folder/../../../../$helper_path"; fi
if [[ ! -x $helper ]]; then
    answer=$(SHELL=/bin/sh "$launcher" shell -c 'printf "\napp=%s\n" "$X86SIM_APP"' </dev/null 2>&1) || true
    app=$(sed -n 's/^app=//p' <<<"$answer")
    helper="$app/$helper_path"
    if [[ $app != /* || ! -x $helper ]]; then
        # An AppImage explains here why it does not start.
        head -n 5 <<<"$answer" >&2
        fail "cannot find the graphics helper of $launcher"
    fi
fi

# Prints the name of the GPU a phone gets by default. Fails when that is the
# CPU. The arguments are variables for the helper.
default_gpu() {
    env "$@" timeout 60 "$helper" --list-gpus 2>/dev/null | python3 -I -c '
import json, sys
for gpu in json.load(sys.stdin):
    if gpu.get("auto") and gpu.get("type") != "cpu":
        print(gpu["name"])
        break
else:
    sys.exit(1)' 2>/dev/null
}

# Draws like a phone, which tries each GPU and then the CPU. The helper names
# each one it tries, so its last name is where the test ran. Sets gpu to that
# name. If a phone cannot use the GPU, shows what the helper said and sets why.
draw() {
    local result passed=1 tried='^mtlvk: GPU (.*) \((discrete|integrated|virtual|other|cpu), '
    result=$(env "$@" MTLVK_DEVICE_ID=auto timeout 120 "$helper" selftest 2>&1) || passed=
    if [[ $(grep -E "$tried" <<<"$result" | tail -n 1) =~ $tried ]]; then
        if [[ ${BASH_REMATCH[2]} == cpu ]]; then
            # The CPU passes the test, so the end of the output looks fine.
            grep -E '^mtlvk: (GPU |.*: device: |no usable )' <<<"$result" >&2
            why='x86Sim could not open the GPU, as shown above, and drew on the CPU'
            return 1
        fi
        gpu=${BASH_REMATCH[1]}
    fi
    [[ -z $passed ]] || return 0
    tail -n 20 <<<"$result" >&2
    why="x86Sim's drawing test did not pass on $gpu"
    return 1
}

update='Update the graphics driver in Windows, run wsl --shutdown and retry'
if gpu=$(default_gpu); then
    if draw; then
        say "x86Sim already draws on $gpu. This computer needs no other driver."
        exit 0
    fi
    [[ -e $device ]] || fail "$why. A newer distribution or graphics driver can solve this"
    say "$why. Trying the driver for WSL 2"
    # The test below can end at the same driver again.
    update='Update the graphics driver in Windows and run wsl --shutdown, or remove the Vulkan driver that Linux already has for this GPU, because x86Sim tries that one first. Then retry'
fi

if [[ ! -e $device ]]; then
    if [[ -n ${WSL_DISTRO_NAME:-} ]] || grep -qi microsoft /proc/sys/kernel/osrelease; then
        fail 'this WSL distribution sees no GPU. It has to run on WSL 2, which wsl --list --verbose shows, without gpuSupport=false in .wslconfig'
    fi
    nodes=("$linux"/renderD*)
    [[ -e ${nodes[0]} ]] || fail 'Linux shows no GPU on this computer. Phones keep drawing on the CPU'
    usable=
    for node in "${nodes[@]}"; do
        if [[ -r $node && -w $node ]]; then usable=1; fi
    done
    [[ -n $usable ]] || fail "your user cannot open ${nodes[0]}. Run sudo usermod -aG render $(id -un), then sign out and in again"
    lacks=$("$helper" --floor 2>/dev/null) || lacks=
    if [[ $lacks == *'below the floor'* ]]; then
        say "$lacks"
        fail 'x86Sim needs the items above from your GPU and its driver. A newer distribution or graphics driver can add them, but not for an old GPU, such as Intel graphics before the 6th Core generation. Phones keep drawing on the CPU'
    fi
    fail 'Linux has no Vulkan driver for your GPU. For Intel and AMD, sudo apt-get install mesa-vulkan-drivers installs it on Debian and Ubuntu. If you already have that package, a newer distribution can support a newer GPU. For NVIDIA, install its own driver, including the part for Vulkan. Then retry. The GPU of a virtual machine often has no such driver'
fi
[[ -e $windows/libd3d12.so ]] || fail "Direct3D 12 is missing in $windows. Run wsl --update in Windows, then wsl --shutdown"

commit=1c6c3af01baa46feb9d3c093368987d955f1d88a
target="$base/dozen-${commit:0:12}"
library="$target/lib/libvulkan_dzn.so"
manifest="$target/share/vulkan/icd.d/dzn_icd.x86_64.json"

# Unpack each archive into its own new folder, after checking its digest.
fetch() {
    local name=$1 digest=$2 url=$3 archive="$stage/$1.tar.gz" sum
    if [[ -n $archives ]]; then
        cp -- "$archives/$name.tar.gz" "$archive"
    else
        curl -q --proto '=https' --proto-redir '=https' --retry 3 --connect-timeout 20 \
            --max-time 600 -fsSL "$url" -o "$archive" || fail "download failed from $url"
    fi
    sum=$(sha256sum < "$archive")
    [[ ${sum%% *} == "$digest" ]] || fail "unexpected SHA-256 for $name.tar.gz"
    mkdir -- "$stage/$name"
    tar -xzf "$archive" --strip-components=1 -C "$stage/$name"
}

build_driver() {
    # Use the distribution's tools and none of this shell's build settings. The
    # Python of a virtual environment does not see the modules apt installs.
    local packages=() jobs memory system
    system=(env -i HOME="$HOME" PATH="$tools:$PATH" LC_ALL=C)
    need() {
        local package=$1
        shift
        "${system[@]}" "$@" >/dev/null 2>&1 || packages+=("$package")
    }
    need g++ g++ --version
    need pkg-config pkg-config --version
    need ninja-build ninja --version
    need bison bison --version
    # Without flex, Mesa leaves the driver out and still reports success.
    need flex flex --version
    need python3-mako python3 -I -c 'import mako'
    need python3-yaml python3 -I -c 'import yaml'
    need python3-packaging python3 -I -c 'import packaging'
    need libdrm-dev pkg-config --atleast-version=2.4.109 libdrm
    need zlib1g-dev pkg-config --exists zlib
    if [[ -z $archives ]]; then need 'curl ca-certificates' curl --version; fi
    if (( ${#packages[@]} )); then
        fail "the driver needs build tools. In a Debian or Ubuntu terminal, run
  sudo apt-get update && sudo apt-get install --no-install-recommends ${packages[*]}
then retry"
    fi

    mkdir -p -- "$base"
    stage=$(mktemp -d "$base/.dozen.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    [[ -n $archives ]] || say 'Downloading the source of the driver (60 MB)'
    fetch mesa 31586379b97eaad154725dc9b07d55d305276e17f3b0678138a3240b1cb989f9 \
        "https://codeload.github.com/x86sim/mesa/tar.gz/$commit"
    fetch directx-headers 2b916ef1be5db35313f56d60499274fed39db37b54a1f0befa8aa49041c14855 \
        https://codeload.github.com/microsoft/DirectX-Headers/tar.gz/refs/tags/v1.620.2
    # Ubuntu 24.04 has an older Meson than this Mesa needs.
    fetch meson 4e076606f2afff7881d195574bddcd8d89286f35a17b4977a216f535dc0c74ac \
        https://github.com/mesonbuild/meson/releases/download/1.9.1/meson-1.9.1.tar.gz
    mv -- "$stage/directx-headers" "$stage/mesa/subprojects/DirectX-Headers-1.0"

    # One compiler can take 400 MiB. Leave the memory of running phones alone.
    jobs=$(getconf _NPROCESSORS_ONLN)
    memory=$(awk '/^MemAvailable:/ {print int($2 / 1024 / 512)}' /proc/meminfo)
    if (( memory < jobs )); then jobs=$(( memory > 1 ? memory : 1 )); fi
    say "Building the driver with $jobs parallel jobs. This takes one to three minutes"
    if ! (
        cd -- "$stage" &&
        "${system[@]}" python3 meson/meson.py setup build mesa --prefix="$target" --libdir=lib --buildtype=release \
            --wrap-mode=nodownload --auto-features=disabled -Dshader-cache=enabled \
            -Dvulkan-drivers=microsoft-experimental -Dgallium-drivers= -Dplatforms= -Dopengl=false \
            -Dgles1=disabled -Dgles2=disabled -Dglx=disabled -Degl=disabled -Dgbm=disabled \
            -Dllvm=disabled -Dmicrosoft-clc=disabled -Dvalgrind=disabled -Dlibunwind=disabled \
            -Dvulkan-layers= -Dtools= -Dbuild-tests=false &&
        "${system[@]}" nice ninja -C build -j "$jobs" src/microsoft/vulkan/libvulkan_dzn.so \
            src/microsoft/vulkan/dzn_icd.x86_64.json
    ) >"$stage/build.log" 2>&1; then
        tail -n 30 -- "$stage/build.log" >&2
        fail 'the driver did not build. The lines above are the end of the build log'
    fi
    install -D -m 600 -- "$stage/build/src/microsoft/vulkan/libvulkan_dzn.so" "$stage/out/lib/libvulkan_dzn.so"
    install -D -m 600 -- "$stage/build/src/microsoft/vulkan/dzn_icd.x86_64.json" \
        "$stage/out/share/vulkan/icd.d/dzn_icd.x86_64.json"
    mv -nT -- "$stage/out" "$target" || true
    [[ ! -e $stage/out ]] || fail "another setup created $target, please retry"
}

if [[ -e $target || -L $target ]]; then
    [[ ! -L $target && -f $library && -f $manifest ]] ||
        fail "incomplete driver at $target. Remove that folder, then retry"
    say "Using the driver at $target"
else
    build_driver
fi

# Enable nothing that cannot draw on this computer. Mobile Runner extends the
# same variables of the user in the same order.
files="${VK_ADD_DRIVER_FILES:+$VK_ADD_DRIVER_FILES:}$manifest"
libraries=${LD_LIBRARY_PATH:-}
if [[ :$libraries: != *":$windows:"* ]]; then libraries="${libraries:+$libraries:}$windows"; fi
driver=(VK_ADD_DRIVER_FILES="$files" LD_LIBRARY_PATH="$libraries" dzn_enable_8bit_loads_stores=true)
if ! gpu=$(default_gpu "${driver[@]}"); then
    env "${driver[@]}" timeout 60 "$helper" --floor >&2 || true
    fail "x86Sim cannot use this GPU through Windows. It needs Direct3D 12 Shader Model 6.6, 64-bit integers and native 16-bit types in shaders. $update. A newer driver can add them, but not for an old GPU. Phones keep drawing on the CPU"
fi
draw "${driver[@]}" || fail "$why. $update"
say "x86Sim's drawing test passed on $gpu"

if [[ ${MOBILE_X86SIM_PRINT_PATH:-} == 1 ]]; then
    printf '%s\n' "$manifest"
else
    printf 'export VK_ADD_DRIVER_FILES=%q LD_LIBRARY_PATH=%q dzn_enable_8bit_loads_stores=true\n' \
        "$files" "$libraries" >&2
fi
