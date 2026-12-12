# Mobile Runner

Ultra-lightweight multi-instance mobile studio and MCP server in Rust for **Android** and **modern iOS (vphone)** on **Windows**, **Linux**, and **macOS**.

## Commands

- `mobile-runner studio` — opens the multi-instance dashboard (Grid, Dense Grid, Spotlight, device frames, hardware keys, drag-and-drop `.apk`/`.ipa`, Device Creator, vphone assistant).
- `mobile-runner mcp` — starts the stdio JSON-RPC MCP server (or `mcp --join` to share live Studio instances with your AI agent).
- `mobile-runner setup android` — installs the Android SDK and creates the `MobileRunner` AVD.
- `mobile-runner setup ios` — installs `vphone-linux` (Linux) or `vphone-windows` (Windows), checks host requirements, and prepares `vphone/vms/`.
- `mobile-runner doctor` — discovers Android AVDs, ADB devices, vphone launcher, local iOS VMs (`Disk.img`), and Appium.
- `mobile-runner run examples/android-settings.json` — executes a JSON scenario from the CLI.

## Run several phones on one PC

Start one `mobile-runner studio`, then use its **MCP** configuration in each agent. This connects the agents to the same fleet with `mcp --join`. Treat the local URL as a secret. The clients share access to all sessions, so give each agent a distinct target.

For two copies of a prepared Android AVD, call `start_android` with these arguments in separate requests.

```json
{"target":"phone-a","avd":"MobileRunner","read_only":true}
```

```json
{"target":"phone-b","avd":"MobileRunner","read_only":true}
```

Send each action with its target. A single MCP connection runs independent devices concurrently and preserves order on a target. Match responses by JSON-RPC ID. Use `run_matrix` for the same ordered scenario on up to eight active targets. Use `stop` to release each Android emulator started by the runner.

Start with two devices and measure before adding more. Three copies of a small Android 7 x86 AVD completed 60 screenshots in a software-emulation test, using 4.37 GiB of combined proportional memory at the end of the run. Newer Android versions, larger screens and app workloads need their own measurements. See [measurements, test commands and tuning](PERFORMANCE.md).

## Resource Optimization (Eco Defaults)

- **Studio** uses Adaptive previews by default. Each tab shares eight automatic captures per second across visible cards. Captures slow down when frames repeat. Idle local emulators pause after 20 seconds and resume on interaction. Select a fixed Live rate to keep a visible session awake, or set `MOBILE_IDLE_PAUSE_SECS=0` for long-running background tests.
- **Android** uses two cores and 1024 MiB of guest RAM (`-qemu -m 1024`), with snapshots, audio and virtual cameras disabled. Set `MOBILE_ANDROID_RAM_MB` and `MOBILE_ANDROID_CORES` to adjust. The GPU defaults to `auto`. Set `MOBILE_ANDROID_GPU=host` before startup to request hardware rendering. Set `MOBILE_ANDROID_CONSOLE=0` to use ADB shell input and capture on local emulators.
- **iOS (vphone)** uses 4 GiB of guest RAM, two vCPUs, a 512 MiB translation cache and a 30 Hz display. Override with `MOBILE_VPHONE_MEM`, `MOBILE_VPHONE_SMP`, `MOBILE_VPHONE_TB_SIZE` (MiB) and `MOBILE_VPHONE_FPS`. Shut down existing VMs and rerun `mobile-runner setup ios` on Linux or Windows to install the updated launchers and disk locks. Increasing the cache can reduce recompilation at the cost of host memory. The GPU handles graphics while QEMU translates ARM64 code on x64 CPUs.
- Guest RAM excludes the emulator, translation cache and graphics buffers. Pausing saves CPU and retains memory for a quick resume. Studio streams APK and IPA uploads up to 256 MiB to temporary storage.

## Local iOS Engine: Native Rust `vphone`

- **Screen & touch**: direct QMP control (`screendump`, `input-send-event`, `send-key`, `stop`/`cont`).
- **Native Rust `vphoned` client** (`src/vphoned.rs`): supports Linux `AF_VSOCK`, hybrid Unix sockets, and Windows TCP bridges.
- **Native iOS actions**: streaming `.ipa` upload/install (`install`), launch by Bundle ID (`launch`), app listing (`vphone_apps`), unlock (`vphone_unlock`), hardware buttons (`press_key`: `home`, `lock`, `volume_up`, `volume_down`), and instant Btrfs CoW VM cloning (`clone_vphone`).
- **Auto-discovery**: place iOS VM folders (containing `Disk.img`) in `<MOBILE_RUNNER_HOME>/vphone/vms/<name>/` or set `MOBILE_VPHONE_VMS`.

> **Hardware note**: iOS system images are not bundled. Prepare a VM with `vphone-linux` or `vphone-windows` (Vulkan GPU required). For a macOS Xcode Simulator or USB iPhone, use `connect_ios` via Appium (`MOBILE_APPIUM_URL`).

## Build

Use Rust 1.89 or newer. The Windows GNU target also needs a MinGW linker.

```bash
cargo build --release --locked
cargo build --release --locked --target x86_64-pc-windows-gnu
```
