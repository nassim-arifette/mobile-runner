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
  yes | "$tools/sdkmanager" --sdk_root="$sdk" --licenses >/dev/null 2>&1 || "$tools/sdkmanager" --sdk_root="$sdk" --licenses
  "$tools/sdkmanager" --sdk_root="$sdk" "platform-tools" "emulator" "$image"
  if ! "$sdk/emulator/emulator" -list-avds | grep -Fx "$name" >/dev/null; then
    echo no | "$tools/avdmanager" create avd --name "$name" --package "$image" --device pixel
    cfg="$HOME/.android/avd/$name.avd/config.ini"
    if [[ -f "$cfg" ]]; then
      {
        echo "hw.ramSize = 1024M"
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
    echo "On macOS, use Apple's native iOS Simulator (Xcode + xcrun simctl / Appium XCUITest) for lowest RAM/CPU/GPU usage."
    exit 0
  fi
  dst="$root/vphone"
  if [[ ! -d "$dst/.git" ]]; then
    git clone --depth 1 https://github.com/YahiaAngelo/vphone-linux.git "$dst"
  fi
  # Apply Eco defaults directly to run-vphone.sh (4G RAM, 2 vCPUs, 512 MiB TCG cache, 30 Hz)
  if [[ -f "$dst/run-vphone.sh" ]]; then
    sed -i -e 's/SMP=${SMP:-8}/SMP=${SMP:-2}/g' \
           -e 's/MEM=${MEM:-8G}/MEM=${MEM:-4G}/g' \
           -e 's/TB_SIZE:-2048/TB_SIZE:-512/g' \
           -e 's/\$GFX_RES@60/\$GFX_RES@${GFX_FPS:-30}/g' "$dst/run-vphone.sh"
  fi
  mkdir -p "$dst/vms"
  echo "vphone-linux installed & Eco-tuned in: $dst"
  if [[ -x "$dst/tools/check-host.sh" ]]; then
    echo "--- Checking host requirements (Vulkan, RAM, vsock) ---"
    "$dst/tools/check-host.sh" || true
  fi
  echo ""
  echo "Next steps to create your local iPhone VM:"
  echo "  1. Follow $dst/SETUP.md to build qemu-vphone + reims-vgpu and create your iOS VM (Disk.img)."
  echo "  2. Place your VM folder in: $dst/vms/<iphone-name>/ (containing Disk.img)."
  echo "  3. Run 'mobile-runner studio': the VM will be auto-detected in the sidebar."
  ;;
*) exit 2 ;;
esac
