#!/usr/bin/env bash
set -euo pipefail
root=${MOBILE_RUNNER_HOME:?}
mkdir -p "$root"
os="$(uname -s)"
arch="$(uname -m)"
abi="x86_64"
if [[ "$arch" == "arm64" || "$arch" == "aarch64" ]]; then
  abi="arm64-v8a"
fi

case "$1" in
android)
  if [[ "$os" == "Darwin" && -d "$HOME/Library/Android/sdk" && -z "${ANDROID_HOME:-}" ]]; then
    sdk="$HOME/Library/Android/sdk"
  else
    sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$root/sdk}}
  fi
  tools="$sdk/cmdline-tools/latest/bin"
  image=${MOBILE_ANDROID_IMAGE:-"system-images;android-35;google_apis;$abi"}
  name=${MOBILE_AVD:-MobileRunner}
  command -v java >/dev/null || { echo "Install JDK 17 or newer first." >&2; exit 1; }
  if [[ ! -x "$tools/sdkmanager" ]]; then
    work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
    if [[ "$os" == "Darwin" ]]; then
      curl -fL https://dl.google.com/android/repository/commandlinetools-mac-11076708_latest.zip -o "$work/tools.zip"
    else
      curl -fL https://dl.google.com/android/repository/commandlinetools-linux-11076708_latest.zip -o "$work/tools.zip"
      (cd "$work" && echo '2d2d50857e4eb553af5a6dc3ad507a17adf43d115264b1afc116f95c92e5e258  tools.zip' | sha256sum -c -)
    fi
    unzip -q "$work/tools.zip" -d "$work"; mkdir -p "$sdk/cmdline-tools"
    rm -rf "$sdk/cmdline-tools/latest"
    mv "$work/cmdline-tools" "$sdk/cmdline-tools/latest"
  fi
  export ANDROID_HOME="$sdk"
  # Let sdkmanager present only the terms needed for these packages.
  export ANDROID_USER_HOME="${ANDROID_USER_HOME:-$HOME/.android}"
  export ANDROID_AVD_HOME="${ANDROID_AVD_HOME:-$ANDROID_USER_HOME/avd}"
  mkdir -p "$ANDROID_AVD_HOME"
  "$tools/sdkmanager" --sdk_root="$sdk" "platform-tools" "emulator" "$image"
  if ! "$sdk/emulator/emulator" -list-avds | grep -Fx "$name" >/dev/null; then
    echo no | "$tools/avdmanager" create avd --name "$name" --package "$image" --device pixel
    target="${image#system-images;}"
    target="${target%%;*}"
    meta="$ANDROID_AVD_HOME/$name.ini"
    if [[ "$target" =~ ^android-[0-9]+\.[0-9]+(-beta[0-9]+)?$ && -f "$meta" ]] && grep -qx 'target=android-0' "$meta"; then
      # Command-line Tools 12.0 can misidentify decimal API levels.
      sed "s/^target=android-0$/target=$target/" "$meta" > "$meta.new"
      mv "$meta.new" "$meta"
    fi
    cfg="$ANDROID_AVD_HOME/$name.avd/config.ini"
    if [[ -f "$cfg" ]]; then
      # Some Pixel profiles still default to only 800 MiB of app data.
      awk -F= '$1 !~ /^(disk\.dataPartition\.size|hw\.ramSize)[[:space:]]*$/' "$cfg" > "$cfg.new"
      mv "$cfg.new" "$cfg"
      {
        echo "disk.dataPartition.size = 6442450944"
        if [[ "$target" =~ ^android-3[78]\. ]]; then
          echo "hw.ramSize = 4096M"
        else
          echo "hw.ramSize = 1024M"
        fi
        echo "hw.cpu.ncore = 2"
        echo "vm.heapSize = 256M"
        echo "showDeviceFrame = no"
        echo "hw.camera.back = none"
        echo "hw.camera.front = none"
        echo "hw.audioInput = no"
        echo "hw.audioOutput = no"
      } >> "$cfg"
    fi
  fi
  ;;
ios)
  if [[ "$os" == "Darwin" ]]; then
    xcrun --find simctl >/dev/null || { echo "Install Xcode and select it with xcode-select." >&2; exit 1; }
    xcrun simctl list devices available
    appium=${MOBILE_APPIUM_BIN:-appium}
    if ! command -v "$appium" >/dev/null; then
      echo "Install Appium with npm install -g appium, then rerun setup ios." >&2
      exit 1
    fi
    if ! "$appium" driver list --installed --json | grep -q '"xcuitest"'; then
      "$appium" driver install xcuitest
    fi
    echo "Select an available iOS Simulator in Studio, or pass its UDID to start_ios. Install a runtime in Xcode if needed."
    exit 0
  fi
  dst="$root/vphone"
  if [[ ! -d "$dst/.git" ]]; then
    git clone --depth 1 https://github.com/YahiaAngelo/vphone-linux.git "$dst"
  fi
  # Keep the upstream launcher intact for its own setup and VM creation tools.
  if [[ -f "$dst/run-vphone.sh" ]]; then
    command -v flock >/dev/null || { echo "Install util-linux (flock) first." >&2; exit 1; }
    launcher="$dst/run-vphone.sh"
    staged=$(mktemp "$dst/.launcher.XXXXXX")
    trap 'rm -f "$staged"' EXIT
    edits=()
    if ! grep -Fqx '# Mobile Runner: VM disk locks' "$launcher"; then
      # Only patch the known argument parser, never guess where VM is set.
      [[ $(grep -c '^VM=\${1:?' "$launcher") == 1 ]] || { echo "Unsupported vphone-linux launcher." >&2; exit 1; }
      edits+=(-e '/^VM=\${1:?/r /dev/stdin')
    fi
    sed -e 's/SMP=${SMP:-8}/SMP=${SMP:-2}/g' \
        -e 's/MEM=${MEM:-8G}/MEM=${MEM:-4G}/g' \
        -e 's/\$GFX_RES@60/\$GFX_RES@${GFX_FPS:-30}/g' \
        "${edits[@]}" "$launcher" >"$staged" <<'LOCK'
# Mobile Runner: VM disk locks
# Firmware and storage both open Disk.img in one QEMU with file.locking=off.
# Keep these descriptors across exec, including after a runner detaches.
exec {base_fd}<"$VM/Disk.img"
if [[ -f "$VM/Disk.qcow2" ]]; then
  flock -sn "$base_fd" || { echo "VM base image being written: $VM" >&2; exit 1; }
  exec {disk_fd}<"$VM/Disk.qcow2"
else
  disk_fd=$base_fd
fi
flock -xn "$disk_fd" || { echo "VM disk already in use: $VM" >&2; exit 1; }
LOCK
    grep -Fqx '# Mobile Runner: VM disk locks' "$staged"
    bash -n "$staged"
    chmod --reference="$launcher" "$staged"
    mv "$staged" "$dst/mobile-runner.sh"
  else
    echo "Missing vphone-linux launcher in $dst." >&2
    exit 1
  fi
  mkdir -p "$dst/vms"
  if [[ -x "$dst/tools/check-host.sh" ]]; then
    echo "Checking Vulkan, RAM and vsock with vphone-linux's host check."
    "$dst/tools/check-host.sh" || echo "Review the host warnings before building or booting." >&2
  fi
  qemu=${QEMU:-"$dst/qemu/build/qemu-system-aarch64"}
  echo "See $dst/docs/SETUP.md for memory, Vulkan and vsock requirements."
  if ! command -v "$qemu" >/dev/null || ! "$qemu" -machine help 2>/dev/null | grep -w vresearch101 >/dev/null; then
    echo "Missing or incompatible vphone QEMU at $qemu. From $dst run ./setup/setup.sh to build it, then rerun setup ios. You can also set QEMU to a compatible binary." >&2
    exit 1
  fi
  echo "Configured $dst/mobile-runner.sh with $qemu"
  echo "iOS is not bundled. Follow docs/SETUP.md and use ./setup/create-vm.sh from $dst to prepare your VM with Disk.img, nvram.bin, ecid, config.plist and the boot ROMs."
  echo "Stop the VM before launching it in Studio. Put the VM directory under $dst/vms or set MOBILE_VPHONE_VMS to its path."
  ;;
*) exit 2 ;;
esac
