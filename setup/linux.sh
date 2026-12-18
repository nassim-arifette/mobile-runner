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
  # Match the SDK root and command-line tool order used by the Rust runner.
  sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$root/sdk}}
  if [[ "$os" == "Darwin" && -d "$HOME/Library/Android/sdk" &&
        -z "${ANDROID_HOME:-}" && -z "${ANDROID_SDK_ROOT:-}" &&
        ! -x "$sdk/cmdline-tools/latest/bin/sdkmanager" && ! -x "$sdk/cmdline-tools/22.0/bin/sdkmanager" ]]; then
    sdk="$HOME/Library/Android/sdk"
  fi
  cmdline="$sdk/cmdline-tools"
  tools="$cmdline/latest/bin"
  if [[ -x "$cmdline/22.0/bin/sdkmanager" && -x "$cmdline/22.0/bin/avdmanager" ]]; then
    revision=$(sed -nE 's/^Pkg\.Revision[[:space:]]*=[[:space:]]*([0-9]+).*/\1/p' "$cmdline/latest/source.properties" 2>/dev/null || true)
    if [[ ! -x "$tools/sdkmanager" || ! -x "$tools/avdmanager" || ( -n "$revision" && "$revision" -lt 22 ) ]]; then
      tools="$cmdline/22.0/bin"
    fi
  fi
  image=${MOBILE_ANDROID_IMAGE:-"system-images;android-35;google_apis;$abi"}
  name=${MOBILE_AVD:-MobileRunner}
  if ! command -v java >/dev/null && [[ -z "${JAVA_HOME:-}" || ! -x "$JAVA_HOME/bin/java" ]]; then
    echo "Install JDK 17 or newer first and check JAVA_HOME." >&2
    exit 1
  fi
  if [[ ! -x "$tools/sdkmanager" || ! -x "$tools/avdmanager" ]]; then
    if [[ -e "$cmdline/latest" || -L "$cmdline/latest" ]]; then
      echo "Incomplete SDK in $cmdline/latest. Repair the command-line tools or install version 22.0 alongside it." >&2
      exit 1
    fi
    mkdir -p "$cmdline"
    work=$(mktemp -d "$cmdline/.setup.XXXXXXXX"); trap 'rm -rf "$work"' EXIT
    # Command-line Tools 22.0 understands decimal API levels.
    case "$os/$abi" in
      Darwin/arm64-v8a) platform=mac_arm64; sha=835b62a26162b229b441d1f6d4680383815a270809eb33522c0d480fa5002c4e ;;
      Darwin/*) platform=mac_x86_64; sha=c5a6378ab5cf7e0d5701921405115befff13e9ff7417fb588389338f8bd050f3 ;;
      *) platform=linux; sha=4e4c464f145a7512b57d088ac6c278c03c9eea610886b35a5e0804e74eedf583 ;;
    esac
    curl -fL "https://dl.google.com/android/repository/commandlinetools-${platform}-15859902_latest.zip" -o "$work/tools.zip"
    if [[ "$os" == "Darwin" ]]; then
      (cd "$work" && echo "$sha  tools.zip" | shasum -a 256 -c -)
    else
      (cd "$work" && echo "$sha  tools.zip" | sha256sum -c -)
    fi
    unzip -q "$work/tools.zip" -d "$work"
    mv "$work/cmdline-tools" "$cmdline/latest"
  fi
  export ANDROID_HOME="$sdk"
  # Let sdkmanager present only the terms needed for these packages.
  export ANDROID_USER_HOME="${ANDROID_USER_HOME:-$HOME/.android}"
  export ANDROID_AVD_HOME="${ANDROID_AVD_HOME:-$ANDROID_USER_HOME/avd}"
  mkdir -p "$ANDROID_AVD_HOME"
  "$tools/sdkmanager" --sdk_root="$sdk" "platform-tools" "emulator" "$image"
  if ! "$sdk/emulator/emulator" -list-avds | grep -Fx "$name" >/dev/null; then
    device=${MOBILE_AVD_DEVICE:-}
    if [[ -z "$device" ]]; then
      # The newest Pixel phone profile these command-line tools know.
      known=$("$tools/avdmanager" list device -c 2>/dev/null | tr -d '\r' || true)
      device=pixel
      for candidate in pixel_10 pixel_9 pixel_8 pixel_7; do
        if grep -Fxq "$candidate" <<<"$known"; then
          device=$candidate
          break
        fi
      done
    elif [[ "$device" == -* ]]; then
      echo "MOBILE_AVD_DEVICE must be a device profile ID, such as pixel_9." >&2
      exit 1
    fi
    echo no | "$tools/avdmanager" create avd --name "$name" --package "$image" --device "$device"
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
      # Drop every key set below, so that each appears once.
      awk -F= '$1 !~ /^(disk\.dataPartition\.size|hw\.ramSize|hw\.cpu\.ncore|vm\.heapSize|showDeviceFrame|hw\.camera\.(back|front)|hw\.audio(Input|Output))[[:space:]]*$/' "$cfg" > "$cfg.new"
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
  # Never clone into, update or build in a caller-supplied installation.
  # Keep all generated files under the runner's home, even for read-only engines.
  unset CDPATH
  dst="$(cd -- "$root" && pwd -P)/vphone"
  engine=$dst
  if [[ $# -gt 1 ]]; then
    [[ $# == 3 && $2 == --use && -n $3 ]] || { echo "Use setup ios --use ENGINE_DIR" >&2; exit 2; }
    engine=$(cd -- "$3" && pwd -P)
  elif [[ ! -f "$dst/run-vphone.sh" ]]; then
    if [[ -f "$dst/mobile-runner.sh" ]]; then
      echo "Provide the existing engine directory with setup ios --use ENGINE_DIR." >&2
      exit 1
    fi
    git clone --depth 1 https://github.com/YahiaAngelo/vphone-linux.git "$dst"
  fi
  [[ -f "$engine/run-vphone.sh" ]] || { echo "Missing run-vphone.sh in $engine" >&2; exit 1; }
  mkdir -p "$dst"
  # Match the working directory used for QEMU and the launcher at boot.
  cd -- "$dst"
  qemu=${QEMU:-"$engine/qemu/build/qemu-system-aarch64"}
  if ! command -v "$qemu" >/dev/null || ! "$qemu" -machine help 2>/dev/null | grep -E '^vresearch101[[:space:]]' >/dev/null; then
    echo "Missing or incompatible vphone QEMU at $qemu. For a prepared VM, install the engine dependencies and run ./build.sh from $engine. Rerun setup ios with the same options." >&2
    exit 1
  fi
  accel=tcg
  [[ ${ACCEL:-} != kvm ]] || accel=kvm
  if ! "$qemu" -accel help 2>/dev/null | grep -Fx "$accel" >/dev/null; then
    echo "This vphone QEMU does not support $accel. Check ACCEL and the QEMU build." >&2
    exit 1
  fi
  # The runner always enables graphics, even for a headless Studio session.
  # Some QEMU versions succeed on an unknown device help request.
  graphics=$("$qemu" -device apple-gfx-mmio,help 2>/dev/null || true)
  if ! grep -Eq '^[[:space:]]*resolution=' <<<"$graphics" ||
     ! grep -Eq '^[[:space:]]*process-isolation=' <<<"$graphics"; then
    echo "Missing apple-gfx-mmio resolution or process-isolation. Use the vphone QEMU built with reims-vgpu." >&2
    exit 1
  fi
  devices=$("$qemu" -device help 2>/dev/null || true)
  if [[ $devices != *'"virtio-vsock-uds-pci"'* && $devices != *'"vhost-vsock-pci"'* ]]; then
    echo "Missing guest control. QEMU needs virtio-vsock-uds-pci or vhost-vsock-pci." >&2
    exit 1
  fi
  # Keep the upstream launcher intact for its own setup and VM creation tools.
  prepare_vphone_launcher() {
    command -v flock >/dev/null || { echo "Install util-linux (flock) first." >&2; exit 1; }
    launcher="$engine/run-vphone.sh"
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
        -e 's/-machine vresearch101,/-machine vresearch101,mem-merge=on,/g' \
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
    # Advertise disposable boots only for the known overlay layout. If its
    # overlay disappears, never fall back to writing the symlinked template.
    python3 -I -B - "$staged" "$engine" "$dst" <<'PY'
from pathlib import Path
import shlex
import sys

file = Path(sys.argv[1])
source = file.read_text()
engine, dst = sys.argv[2:]
prefix = "# mobile-runner: linux-engine "
if prefix in source or any(c in engine for c in "\r\n"):
    raise SystemExit("Expected an original launcher and a single-line engine path")
if engine != dst:
    # Keep upstream-relative QEMU, firmware data (-L) and helper paths intact.
    # Run the managed copy from our writable directory for its diagnostic files.
    first, rest = source.split("\n", 1)
    original = shlex.quote(str(Path(engine) / "run-vphone.sh"))
    rest = rest.replace('${BASH_SOURCE[0]}', '${mobile_runner_source}')
    source = f"{first}\n{prefix}{engine}\nmobile_runner_source={original}\n{rest}"
signature = "# mobile-runner: disposable-linux-v1"
auto = "# mobile-runner: vsock-auto-linux-v1"
branch = '''if [ -f "$VM/Disk.qcow2" ]; then
  disk_pflash=(-drive "file=$VM/Disk.img,if=pflash,format=raw,readonly=on,file.locking=off")
  disk_root=(-drive "file=$VM/Disk.qcow2,if=none,id=root-pci,format=qcow2")
else
'''
if signature in source or auto in source:
    raise SystemExit("Expected the original upstream run-vphone.sh")
if (source.count(branch) == 1 and '"${disk_pflash[@]}"' in source
        and '"${disk_root[@]}"' in source and 'uds-path=$VSOCK_DIR/$CID.sock' in source):
    guard = '''  if [[ ${MOBILE_VPHONE_DISPOSABLE:-0} == 1 ]]; then
    echo "Temporary vphone has no writable overlay" >&2
    exit 1
  fi
'''
    # Only advertise the kernel fallback if this exact launcher supports
    # choosing either device. Older UDS-only launchers keep their old path.
    markers = signature
    if ('if [ "$VSOCK" = uds ]; then' in source
            and '"vhost-vsock-pci,guest-cid=$CID"' in source
            and '"virtio-vsock-uds-pci,guest-cid=$CID,uds-path=$VSOCK_DIR/$CID.sock"' in source):
        markers += "\n" + auto
    source = source.replace(branch, markers + "\n" + branch + guard)
else:
    print("Unrecognized overlay or vsock layout. Temporary copies disabled.", file=sys.stderr)
# Bound QEMU's QCOW2 L2 metadata cache and release unused host pages/blocks.
source = source.replace(
    'format=qcow2")',
    'format=qcow2,l2-cache-size=4M,cache-clean-interval=60,discard=unmap")',
)
file.write_text(source)
PY
    # Upstream defaults to vhost. A UDS-only build cannot use that default
    # for persistent boots. Disposable sessions select their own transport.
    if [[ $devices != *'"vhost-vsock-pci"'* ]]; then
      sed -i 's/^VSOCK=${VSOCK:-vhost}$/VSOCK=${VSOCK:-uds}/' "$staged"
    fi
    bash -n "$staged"
    chmod 700 "$staged"
    mv -T "$staged" "$dst/mobile-runner.sh"
    trap - EXIT
  }
  prepare_vphone_launcher
  mkdir -p "$dst/vms"
  if [[ $# == 1 && -x "$dst/tools/check-host.sh" ]]; then
    echo "Checking Vulkan, RAM and vsock with vphone-linux's host check."
    "$dst/tools/check-host.sh" || echo "Review the host warnings before building or booting." >&2
  fi
  echo "Configured $dst/mobile-runner.sh with $qemu ($accel, apple-gfx-mmio). No VM booted."
  if ! command -v qemu-img >/dev/null; then
    echo "For temporary Linux copies, install qemu-img (qemu-utils on Debian)." >&2
  fi
  if grep -Fqx '# mobile-runner: disposable-linux-v1' "$dst/mobile-runner.sh"; then
    if [[ $devices == *'"virtio-vsock-uds-pci"'* ]]; then
      echo "Temporary copy control uses a private Unix socket."
    elif [[ $devices == *'"vhost-vsock-pci"'* ]] &&
        grep -Fqx '# mobile-runner: vsock-auto-linux-v1' "$dst/mobile-runner.sh"; then
      echo "Temporary copy control uses kernel vsock and a process-bound guest CID."
      if [[ ! -r /dev/vhost-vsock || ! -w /dev/vhost-vsock ]]; then
        echo "This user needs read/write access to /dev/vhost-vsock or a QEMU build with virtio-vsock-uds-pci." >&2
      fi
    else
      echo "No supported temporary copy transport detected. Check the vphone QEMU build and launcher." >&2
    fi
  fi
  echo "iOS is not bundled. Use check-vphone to check an authorized, prepared VM before starting it."
  echo "Stop the VM before launching it in Studio. Studio discovers ${VSETUP_DEVICES:-$HOME/vphone-setup-work/devices} and $engine/vms. Set MOBILE_VPHONE_VMS to include another directory."
  ;;
*) exit 2 ;;
esac
